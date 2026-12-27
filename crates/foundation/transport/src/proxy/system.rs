use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use arc_swap::ArcSwapOption;
use parking_lot::Mutex;
use platform_proxy::{api::SystemProxySource, native::NativeProxySource};
use url::Url;

use crate::{
    error::TransportError,
    proxy::{
        parse::{CompiledBypassTable, parse_proxy_url, split_winhttp_proxy_list},
        router::{ResolvedProxy, SystemProxyProvider},
    },
};

const SYSTEM_SNAPSHOT_TTL: Duration = Duration::from_secs(2);

enum CompiledSystemStrategy {
    Direct,
    WinHttp {
        bypass: CompiledBypassTable,
        http: Option<Result<ResolvedProxy, TransportError>>,
        https: Option<Result<ResolvedProxy, TransportError>>,
        bare: Option<Result<ResolvedProxy, TransportError>>,
        socks: Option<Result<ResolvedProxy, TransportError>>,
    },
    Env {
        bypass: CompiledBypassTable,
        http: Option<Result<ResolvedProxy, TransportError>>,
        https: Option<Result<ResolvedProxy, TransportError>>,
        all: Option<Result<ResolvedProxy, TransportError>>,
        socks: Option<Result<ResolvedProxy, TransportError>>,
    },
}

impl CompiledSystemStrategy {
    fn resolve(&self, target: &Url) -> Result<ResolvedProxy, TransportError> {
        let is_secure = matches!(target.scheme(), "https" | "wss");
        match self {
            Self::Direct => Ok(ResolvedProxy::Direct),
            Self::WinHttp {
                bypass,
                http,
                https,
                bare,
                socks,
            } => {
                if bypass.matches(target) {
                    return Ok(ResolvedProxy::Direct);
                }
                let exact = if is_secure { https } else { http };
                if let Some(res) = exact.as_ref().or(http.as_ref()).or(bare.as_ref()) {
                    return res.clone();
                }
                if let Some(res) = socks.as_ref() {
                    return res.clone();
                }
                Ok(ResolvedProxy::Direct)
            }
            Self::Env {
                bypass,
                http,
                https,
                all,
                socks,
            } => {
                if bypass.matches(target) {
                    return Ok(ResolvedProxy::Direct);
                }
                let scheme_specific = if is_secure { https } else { http };
                if let Some(res) = scheme_specific.as_ref().or(all.as_ref()).or(socks.as_ref()) {
                    return res.clone();
                }
                Ok(ResolvedProxy::Direct)
            }
        }
    }
}

struct SystemProxySnapshot {
    fingerprint: u64,
    updated_at: Instant,
    strategy: CompiledSystemStrategy,
}

pub struct OsSystemProxy {
    source: Arc<dyn SystemProxySource>,
    snapshot: ArcSwapOption<SystemProxySnapshot>,
    refresh_lock: Mutex<()>,
}

impl Default for OsSystemProxy {
    fn default() -> Self {
        Self::from_source(Arc::new(NativeProxySource::default()))
    }
}

impl OsSystemProxy {
    pub fn from_source(source: Arc<dyn SystemProxySource>) -> Self {
        Self {
            source,
            snapshot: ArcSwapOption::empty(),
            refresh_lock: Mutex::new(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_source(source: impl SystemProxySource + 'static) -> Self {
        Self::from_source(Arc::new(source))
    }

    fn build_snapshot(&self) -> Arc<SystemProxySnapshot> {
        let mut hasher = DefaultHasher::new();
        let winhttp = self.source.query_winhttp_ie_config();
        if let Some(cfg) = &winhttp {
            true.hash(&mut hasher);
            cfg.proxy.hash(&mut hasher);
            cfg.proxy_bypass.hash(&mut hasher);
        } else {
            false.hash(&mut hasher);
        }
        for key in self.source.fingerprint_env_keys() {
            self.source.env_var(key).hash(&mut hasher);
        }
        let fingerprint = hasher.finish();

        let strategy = if let Some(cfg) = &winhttp
            && let Some(proxy_list) = cfg.proxy.as_deref()
            && !proxy_list.trim().is_empty()
        {
            let bypass = cfg
                .proxy_bypass
                .as_deref()
                .map(CompiledBypassTable::compile)
                .unwrap_or_default();
            let parts = split_winhttp_proxy_list(proxy_list);
            CompiledSystemStrategy::WinHttp {
                bypass,
                http: parts.http.map(|a| parse_proxy_url(a, "http")),
                https: parts.https.map(|a| parse_proxy_url(a, "http")),
                bare: parts.bare.map(|a| parse_proxy_url(a, "http")),
                socks: parts.socks.map(|a| parse_proxy_url(a, "socks5h")),
            }
        } else {
            let no_proxy = self
                .source
                .env_var("no_proxy")
                .filter(|v| !v.trim().is_empty())
                .or_else(|| {
                    self.source
                        .env_var("NO_PROXY")
                        .filter(|v| !v.trim().is_empty())
                });
            let http_raw = self.first_non_empty_env(&["http_proxy", "HTTP_PROXY"]);
            let https_raw = self.first_non_empty_env(&["https_proxy", "HTTPS_PROXY"]);
            let all_raw = self.first_non_empty_env(&["all_proxy", "ALL_PROXY"]);
            let socks_raw = self.first_non_empty_env(&["SOCKS_SERVER"]);
            if http_raw.is_none() && https_raw.is_none() && all_raw.is_none() && socks_raw.is_none()
            {
                CompiledSystemStrategy::Direct
            } else {
                let bypass = no_proxy
                    .as_deref()
                    .map(CompiledBypassTable::compile)
                    .unwrap_or_default();
                CompiledSystemStrategy::Env {
                    bypass,
                    http: http_raw.as_deref().map(|v| parse_proxy_url(v, "http")),
                    https: https_raw.as_deref().map(|v| parse_proxy_url(v, "http")),
                    all: all_raw.as_deref().map(|v| parse_proxy_url(v, "http")),
                    socks: socks_raw.as_deref().map(|v| parse_proxy_url(v, "socks5h")),
                }
            }
        };

        Arc::new(SystemProxySnapshot {
            fingerprint,
            updated_at: Instant::now(),
            strategy,
        })
    }

    fn first_non_empty_env(&self, keys: &[&str]) -> Option<String> {
        for &key in keys {
            if let Some(val) = self.source.env_var(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
        None
    }

    fn refresh_snapshot(&self) -> Arc<SystemProxySnapshot> {
        let _guard = self.refresh_lock.lock();
        if let Some(snap) = self.snapshot.load_full()
            && snap.updated_at.elapsed() < SYSTEM_SNAPSHOT_TTL
        {
            return snap;
        }
        let snap = self.build_snapshot();
        self.snapshot.store(Some(Arc::clone(&snap)));
        snap
    }
}

impl SystemProxyProvider for OsSystemProxy {
    fn resolve(&self, target: &Url) -> Result<ResolvedProxy, TransportError> {
        let guard = self.snapshot.load();
        if let Some(snap) = guard.as_deref()
            && snap.updated_at.elapsed() < SYSTEM_SNAPSHOT_TTL
        {
            return snap.strategy.resolve(target);
        }
        drop(guard);
        let snap = self.refresh_snapshot();
        snap.strategy.resolve(target)
    }

    fn fingerprint(&self) -> u64 {
        let _guard = self.refresh_lock.lock();
        let snap = self.build_snapshot();
        let fp = snap.fingerprint;
        self.snapshot.store(Some(snap));
        fp
    }
}
