use std::{
    borrow::Borrow,
    error::Error as StdError,
    fmt::Write as _,
    hash::Hash,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use ahash::AHashMap;
use http::HeaderValue;
use parking_lot::RwLock;
use rustls_pki_types::CertificateDer;
use smol_str::SmolStr;
use url::Url;

use crate::{
    error::TransportError,
    hub::TransportPolicy,
    proxy::router::{
        ProxyRouter, ResolvedProxy, ResolvedRoute, RouteKey, RoutePoolStatus, RouterState,
    },
};

pub(crate) fn validate_user_agent(user_agent: &str) -> Result<(), TransportError> {
    HeaderValue::from_str(user_agent).map_err(|_| TransportError::ClientBuild {
        reason: SmolStr::new_static("invalid user agent header"),
    })?;
    Ok(())
}

pub(crate) fn build_tls_config(
    policy: &TransportPolicy,
    alpn: &[&[u8]],
) -> Result<Arc<rustls::ClientConfig>, TransportError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = if policy.extra_root_certificates.is_empty() {
        rustls_platform_verifier::Verifier::new(Arc::clone(&provider))
    } else {
        let roots = policy
            .extra_root_certificates
            .iter()
            .map(|der| CertificateDer::from(der.to_vec()));
        rustls_platform_verifier::Verifier::new_with_extra_roots(roots, Arc::clone(&provider))
    }
    .map_err(|err| TransportError::ClientBuild {
        reason: SmolStr::new(err.to_string()),
    })?;

    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| TransportError::ClientBuild {
            reason: SmolStr::new(err.to_string()),
        })?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    cfg.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Ok(Arc::new(cfg))
}

pub(crate) fn sanitize_url_for_error(url: &Url) -> String {
    let mut out = String::with_capacity(64);
    out.push_str(url.scheme());
    out.push_str("://");
    if let Some(host) = url.host_str() {
        out.push_str(host);
    }
    if let Some(port) = url.port() {
        let _ = write!(out, ":{port}");
    }
    out.push_str(url.path());
    out
}

pub(crate) fn format_reqwest_error(err: reqwest::Error) -> SmolStr {
    let sanitized = err.url().map(sanitize_url_for_error);
    let stripped = err.without_url();
    let mut msg = stripped.to_string();
    if let Some(target) = sanitized {
        msg.push_str(" (");
        msg.push_str(&target);
        msg.push(')');
    }
    let mut current = stripped.source();
    let mut deepest: Option<&(dyn StdError + 'static)> = None;
    while let Some(src) = current {
        deepest = Some(src);
        current = src.source();
    }
    if let Some(root) = deepest {
        let root_str = root.to_string();
        if !root_str.is_empty() && !msg.contains(&root_str) {
            msg.push_str(": ");
            msg.push_str(&root_str);
        }
    }
    SmolStr::new(msg)
}

pub(crate) fn format_proxy_build_error(err: reqwest::Error) -> SmolStr {
    let stripped = err.without_url();
    let mut msg = stripped.to_string();
    if let Some(src) = stripped.source() {
        let src_str = src.to_string();
        if !src_str.is_empty() && !msg.contains(&src_str) {
            msg.push_str(": ");
            msg.push_str(&src_str);
        }
    }
    SmolStr::new(msg)
}

pub(crate) trait RoutePoolKey: Clone + Eq + Hash {
    fn route_key(&self) -> &RouteKey;
    fn proxy(&self) -> &ResolvedProxy;
}

struct PoolEntry<V> {
    value: V,
    route_generation: u64,
    rule_is_system: bool,
    system_generation: u64,
    last_used: AtomicU64,
}

struct PoolInner<K, V> {
    entries: AHashMap<K, PoolEntry<V>>,
    capacity: usize,
    watermark: Option<Arc<RouterState>>,
}

pub(crate) struct RouteClientPool<K, V> {
    inner: RwLock<PoolInner<K, V>>,
    clock: AtomicU64,
    last_table_gen: AtomicU64,
    last_sys_gen: AtomicU64,
}

impl<K, V> RouteClientPool<K, V>
where
    K: RoutePoolKey,
    V: Clone,
{
    pub(crate) fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            inner: RwLock::new(PoolInner {
                entries: AHashMap::with_capacity(cap),
                capacity: cap,
                watermark: None,
            }),
            clock: AtomicU64::new(1),
            last_table_gen: AtomicU64::new(0),
            last_sys_gen: AtomicU64::new(0),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.read().entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.inner.read().entries.is_empty()
    }

    pub(crate) fn get<Q>(&self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let guard = self.inner.read();
        let entry = guard.entries.get(key)?;
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        entry.last_used.store(tick, Ordering::Relaxed);
        Some(entry.value.clone())
    }

    pub(crate) fn insert_or_get(&self, key: K, value: V, route: &ResolvedRoute) -> V {
        let mut guard = self.inner.write();
        if let Some(wm) = &guard.watermark {
            let min_gen = wm.route_generation_for(key.route_key());
            if route.route_generation < min_gen
                || (route.rule_is_system && route.system_generation < wm.system_generation())
            {
                return value;
            }
        }
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        if let Some(existing) = guard.entries.get(&key) {
            existing.last_used.store(tick, Ordering::Relaxed);
            return existing.value.clone();
        }
        if guard.entries.len() >= guard.capacity
            && let Some(lru_key) = guard
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
        {
            guard.entries.remove(&lru_key);
        }
        guard.entries.insert(
            key,
            PoolEntry {
                value: value.clone(),
                route_generation: route.route_generation,
                rule_is_system: route.rule_is_system,
                system_generation: route.system_generation,
                last_used: AtomicU64::new(tick),
            },
        );
        value
    }

    pub(crate) fn evict_stale(&self, router: &ProxyRouter) {
        let current = router.snapshot();
        self.evict_stale_with_state(&current);
    }

    pub(crate) fn evict_stale_with_state(&self, current: &Arc<RouterState>) {
        let cur_table = current.table_generation();
        let cur_sys = current.system_generation();
        if self.last_table_gen.load(Ordering::Acquire) >= cur_table
            && self.last_sys_gen.load(Ordering::Acquire) >= cur_sys
        {
            return;
        }

        let mut guard = self.inner.write();
        if guard.watermark.as_ref().is_some_and(|prev| {
            (prev.table_generation(), prev.system_generation()) >= (cur_table, cur_sys)
        }) {
            return;
        }
        guard.watermark = Some(Arc::clone(current));

        if !guard.entries.is_empty() {
            guard.entries.retain(|key, entry| {
                match current.check_pool_entry(
                    key.route_key(),
                    key.proxy(),
                    entry.route_generation,
                    entry.rule_is_system,
                    entry.system_generation,
                ) {
                    RoutePoolStatus::Keep => true,
                    RoutePoolStatus::UpdateMetadata {
                        route_generation,
                        rule_is_system,
                        system_generation,
                    } => {
                        entry.route_generation = route_generation;
                        entry.rule_is_system = rule_is_system;
                        entry.system_generation = system_generation;
                        true
                    }
                    RoutePoolStatus::Evict => false,
                }
            });
        }

        self.last_table_gen.fetch_max(cur_table, Ordering::Release);
        self.last_sys_gen.fetch_max(cur_sys, Ordering::Release);
    }
}
