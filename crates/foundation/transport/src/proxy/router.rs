use std::{
    fmt,
    hash::{Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use arc_swap::{ArcSwap, ArcSwapOption};
use parking_lot::Mutex;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use smol_str::SmolStr;
use tokio::sync::watch;
use url::Url;
use zeroize::Zeroizing;

use crate::{error::TransportError, proxy::parse::strip_brackets};

pub type DefaultSystemProxy = super::system::OsSystemProxy;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RouteKey(SmolStr);

impl RouteKey {
    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self(value.into())
    }

    pub const fn new_static(value: &'static str) -> Self {
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct ProxyAuth {
    username: SmolStr,
    password: Arc<Zeroizing<String>>,
}

impl Hash for ProxyAuth {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.username.hash(state);
        self.password.as_str().hash(state);
    }
}

impl ProxyAuth {
    pub fn new(username: impl Into<SmolStr>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: Arc::new(Zeroizing::new(password.into())),
        }
    }

    pub fn from_zeroizing(username: impl Into<SmolStr>, password: Zeroizing<String>) -> Self {
        Self {
            username: username.into(),
            password: Arc::new(password),
        }
    }

    pub fn username(&self) -> &str {
        self.username.as_str()
    }

    pub fn password(&self) -> &str {
        self.password.as_str()
    }
}

impl fmt::Debug for ProxyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyAuth")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ProxyEndpoint {
    pub host: SmolStr,
    pub port: u16,
    pub auth: Option<ProxyAuth>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Socks5Endpoint {
    pub host: SmolStr,
    pub port: u16,
    pub auth: Option<ProxyAuth>,
    pub resolve_dns_at_remote: bool,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub enum ProxyRule {
    #[default]
    Direct,
    System,
    Http(ProxyEndpoint),
    Https(ProxyEndpoint),
    Socks5(Socks5Endpoint),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ResolvedProxy {
    Direct,
    Http(ProxyEndpoint),
    Https(ProxyEndpoint),
    Socks5(Socks5Endpoint),
}

impl ResolvedProxy {
    pub const fn is_direct(&self) -> bool {
        matches!(self, Self::Direct)
    }

    pub fn endpoint_url(&self) -> Option<Zeroizing<String>> {
        match self {
            Self::Direct => None,
            Self::Http(ep) => Some(format_proxy_url(
                "http",
                &ep.host,
                ep.port,
                ep.auth.as_ref(),
            )),
            Self::Https(ep) => Some(format_proxy_url(
                "https",
                &ep.host,
                ep.port,
                ep.auth.as_ref(),
            )),
            Self::Socks5(ep) => {
                let scheme = if ep.resolve_dns_at_remote {
                    "socks5h"
                } else {
                    "socks5"
                };
                Some(format_proxy_url(
                    scheme,
                    &ep.host,
                    ep.port,
                    ep.auth.as_ref(),
                ))
            }
        }
    }
}

fn format_proxy_url(
    scheme: &str,
    host: &str,
    port: u16,
    auth: Option<&ProxyAuth>,
) -> Zeroizing<String> {
    let bare_host = strip_brackets(host);
    let bracketed = bare_host.contains(':');
    let mut out = Zeroizing::new(String::with_capacity(
        scheme.len()
            + bare_host.len()
            + 16
            + auth.map_or(0, |c| c.username().len() + c.password().len() + 8),
    ));
    out.push_str(scheme);
    out.push_str("://");
    if let Some(creds) = auth {
        for part in utf8_percent_encode(creds.username(), NON_ALPHANUMERIC) {
            out.push_str(part);
        }
        out.push(':');
        for part in utf8_percent_encode(creds.password(), NON_ALPHANUMERIC) {
            out.push_str(part);
        }
        out.push('@');
    }
    if bracketed {
        out.push('[');
        out.push_str(bare_host);
        out.push(']');
    } else {
        out.push_str(bare_host);
    }
    out.push(':');
    let mut port_buf = [0u8; 5];
    let port_str = format_u16(port, &mut port_buf);
    out.push_str(port_str);
    out
}

fn format_u16(mut n: u16, buf: &mut [u8; 5]) -> &str {
    let mut idx = 5usize;
    loop {
        idx -= 1;
        buf[idx] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[idx..]).unwrap_or("0")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedRoute {
    pub proxy: ResolvedProxy,
    pub rule_is_system: bool,
    pub route_generation: u64,
    pub system_generation: u64,
    pub os_fingerprint: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RouteCheck {
    Unchanged,
    MetadataUpdated(ResolvedRoute),
    Changed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProxyUpdateOutcome {
    pub table_generation: u64,
    pub changed: bool,
    pub default_changed: bool,
    pub changed_routes: Arc<[RouteKey]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProxyRouterEvent {
    pub table_generation: u64,
    pub system_generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RoutePoolStatus {
    Keep,
    UpdateMetadata {
        route_generation: u64,
        rule_is_system: bool,
        system_generation: u64,
    },
    Evict,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProxyTable {
    pub default: ProxyRule,
    pub overrides: AHashMap<RouteKey, ProxyRule>,
}

impl ProxyTable {
    pub fn with_default(mut self, rule: ProxyRule) -> Self {
        self.default = rule;
        self
    }

    pub fn with_override(mut self, key: RouteKey, rule: ProxyRule) -> Self {
        self.overrides.insert(key, rule);
        self
    }

    pub fn rule_for(&self, key: &RouteKey) -> &ProxyRule {
        self.overrides.get(key).unwrap_or(&self.default)
    }

    pub fn uses_system(&self) -> bool {
        matches!(self.default, ProxyRule::System)
            || self
                .overrides
                .values()
                .any(|r| matches!(r, ProxyRule::System))
    }
}

pub trait SystemProxyProvider: Send + Sync {
    fn resolve(&self, target: &Url) -> Result<ResolvedProxy, TransportError>;
    fn fingerprint(&self) -> u64;
}

const OS_FINGERPRINT_TTL: Duration = Duration::from_secs(2);

struct CachedFingerprint {
    value: u64,
    updated_at: Instant,
}

const SMALL_GEN_LIMIT: usize = 16;

#[derive(Clone, Default)]
enum RouteGenerations {
    #[default]
    Empty,
    Single(RouteKey, u64),
    Small(Vec<(RouteKey, u64)>),
    Map(AHashMap<RouteKey, u64>),
}

impl RouteGenerations {
    #[inline]
    fn get(&self, key: &RouteKey) -> Option<u64> {
        match self {
            Self::Empty => None,
            Self::Single(k, g) => (k == key).then_some(*g),
            Self::Small(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, g)| *g),
            Self::Map(map) => map.get(key).copied(),
        }
    }

    fn insert(&mut self, key: RouteKey, gen_val: u64) {
        match self {
            Self::Empty => *self = Self::Single(key, gen_val),
            Self::Single(existing_key, existing_gen) => {
                if *existing_key == key {
                    *existing_gen = gen_val;
                } else {
                    let prev_key = existing_key.clone();
                    let prev_gen = *existing_gen;
                    *self = Self::Small(vec![(prev_key, prev_gen), (key, gen_val)]);
                }
            }
            Self::Small(entries) => {
                if let Some((_, g)) = entries.iter_mut().find(|(k, _)| *k == key) {
                    *g = gen_val;
                    return;
                }
                if entries.len() < SMALL_GEN_LIMIT {
                    entries.push((key, gen_val));
                    return;
                }
                let mut map = AHashMap::with_capacity(entries.len() + 1);
                for (k, g) in entries.drain(..) {
                    map.insert(k, g);
                }
                map.insert(key, gen_val);
                *self = Self::Map(map);
            }
            Self::Map(map) => {
                map.insert(key, gen_val);
            }
        }
    }

    fn for_each_key(&self, mut f: impl FnMut(&RouteKey)) {
        match self {
            Self::Empty => {}
            Self::Single(k, _) => f(k),
            Self::Small(entries) => {
                for (k, _) in entries {
                    f(k);
                }
            }
            Self::Map(map) => {
                for k in map.keys() {
                    f(k);
                }
            }
        }
    }

    #[cfg(test)]
    fn to_map(&self) -> AHashMap<RouteKey, u64> {
        match self {
            Self::Empty => AHashMap::new(),
            Self::Single(k, g) => [(k.clone(), *g)].into_iter().collect(),
            Self::Small(entries) => entries.iter().cloned().collect(),
            Self::Map(map) => map.clone(),
        }
    }
}

struct ChangedRoutes {
    first: Option<RouteKey>,
    extra: Vec<RouteKey>,
}

impl ChangedRoutes {
    fn new() -> Self {
        Self {
            first: None,
            extra: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    fn push(&mut self, key: RouteKey) {
        if self.first.is_none() {
            self.first = Some(key);
        } else {
            self.extra.push(key);
        }
    }

    fn for_each(&self, mut f: impl FnMut(&RouteKey)) {
        if let Some(first) = &self.first {
            f(first);
            for k in &self.extra {
                f(k);
            }
        }
    }

    fn into_arc(self) -> Arc<[RouteKey]> {
        match self.first {
            None => Arc::from([]),
            Some(first) if self.extra.is_empty() => Arc::from([first]),
            Some(first) => {
                let mut out = Vec::with_capacity(1 + self.extra.len());
                out.push(first);
                out.extend(self.extra);
                Arc::from(out)
            }
        }
    }
}

pub(crate) struct RouterState {
    table: Arc<ProxyTable>,
    table_generation: u64,
    default_generation: u64,
    route_generations: RouteGenerations,
    system_generation: u64,
    uses_system: bool,
}

impl RouterState {
    pub(crate) fn table_generation(&self) -> u64 {
        self.table_generation
    }

    pub(crate) fn system_generation(&self) -> u64 {
        self.system_generation
    }

    #[inline]
    pub(crate) fn route_generation_for(&self, key: &RouteKey) -> u64 {
        self.route_generations
            .get(key)
            .unwrap_or(self.default_generation)
    }

    pub(crate) fn check_pool_entry(
        &self,
        route_key: &RouteKey,
        proxy: &ResolvedProxy,
        route_gen: u64,
        rule_is_system: bool,
        system_gen: u64,
    ) -> RoutePoolStatus {
        let cur_route_gen = self.route_generation_for(route_key);
        let cur_sys_gen = self.system_generation;
        if route_gen == cur_route_gen && (!rule_is_system || system_gen == cur_sys_gen) {
            return RoutePoolStatus::Keep;
        }
        let rule = self.table.rule_for(route_key);
        let matches = match (rule, proxy) {
            (ProxyRule::Direct, ResolvedProxy::Direct) => true,
            (ProxyRule::Http(a), ResolvedProxy::Http(b)) => a == b,
            (ProxyRule::Https(a), ResolvedProxy::Https(b)) => a == b,
            (ProxyRule::Socks5(a), ResolvedProxy::Socks5(b)) => a == b,
            _ => false,
        };
        if matches {
            RoutePoolStatus::UpdateMetadata {
                route_generation: cur_route_gen,
                rule_is_system: false,
                system_generation: cur_sys_gen,
            }
        } else {
            RoutePoolStatus::Evict
        }
    }
}

pub struct ProxyRouter {
    state: ArcSwap<RouterState>,
    refresh_lock: Mutex<()>,
    write_lock: Mutex<()>,
    watch_tx: watch::Sender<ProxyRouterEvent>,
    system: Arc<dyn SystemProxyProvider>,
    os_cache: ArcSwapOption<CachedFingerprint>,
}

impl ProxyRouter {
    pub fn new(initial: ProxyTable, system: Arc<dyn SystemProxyProvider>) -> Self {
        let uses_system = initial.uses_system();
        let state = Arc::new(RouterState {
            table: Arc::new(initial),
            table_generation: 1,
            default_generation: 1,
            route_generations: RouteGenerations::Empty,
            system_generation: 1,
            uses_system,
        });
        let initial_event = ProxyRouterEvent {
            table_generation: 1,
            system_generation: 1,
        };
        let (watch_tx, _) = watch::channel(initial_event);
        Self {
            state: ArcSwap::from(state),
            refresh_lock: Mutex::new(()),
            write_lock: Mutex::new(()),
            watch_tx,
            system,
            os_cache: ArcSwapOption::empty(),
        }
    }

    pub fn current_table(&self) -> Arc<ProxyTable> {
        Arc::clone(&self.state.load().table)
    }

    pub fn current_event(&self) -> ProxyRouterEvent {
        let state = self.state.load();
        ProxyRouterEvent {
            table_generation: state.table_generation,
            system_generation: state.system_generation,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<ProxyRouterEvent> {
        self.watch_tx.subscribe()
    }

    pub fn update_table(&self, next: ProxyTable) -> ProxyUpdateOutcome {
        let _write = self.write_lock.lock();
        let prev = self.state.load_full();
        let default_changed = prev.table.default != next.default;
        let next_seq = prev.table_generation + 1;

        let mut changed_routes = ChangedRoutes::new();
        let (next_default_gen, next_gens) = if !default_changed {
            let mut matched_prev = 0usize;
            for (key, new_rule) in &next.overrides {
                let old_rule = match prev.table.overrides.get(key) {
                    Some(rule) => {
                        matched_prev += 1;
                        rule
                    }
                    None => &prev.table.default,
                };
                if old_rule != new_rule {
                    changed_routes.push(key.clone());
                }
            }
            if matched_prev < prev.table.overrides.len() {
                for (key, old_rule) in &prev.table.overrides {
                    if !next.overrides.contains_key(key) && old_rule != &next.default {
                        changed_routes.push(key.clone());
                    }
                }
            }
            if changed_routes.is_empty() {
                return ProxyUpdateOutcome {
                    table_generation: prev.table_generation,
                    changed: false,
                    default_changed: false,
                    changed_routes: Arc::from([]),
                };
            }
            let mut gens = prev.route_generations.clone();
            changed_routes.for_each(|key| gens.insert(key.clone(), next_seq));
            (prev.default_generation, gens)
        } else {
            let mut gens = RouteGenerations::Empty;
            let mut matched_prev = 0usize;
            for (key, new_rule) in &next.overrides {
                let old_rule = match prev.table.overrides.get(key) {
                    Some(rule) => {
                        matched_prev += 1;
                        rule
                    }
                    None => &prev.table.default,
                };
                if old_rule != new_rule {
                    changed_routes.push(key.clone());
                } else {
                    gens.insert(key.clone(), prev.route_generation_for(key));
                }
            }
            if matched_prev < prev.table.overrides.len() {
                for (key, old_rule) in &prev.table.overrides {
                    if next.overrides.contains_key(key) {
                        continue;
                    }
                    if old_rule != &next.default {
                        changed_routes.push(key.clone());
                    } else {
                        gens.insert(key.clone(), prev.route_generation_for(key));
                    }
                }
            }
            prev.route_generations.for_each_key(|key| {
                if !next.overrides.contains_key(key) && !prev.table.overrides.contains_key(key) {
                    changed_routes.push(key.clone());
                }
            });
            (next_seq, gens)
        };

        let uses_system = next.uses_system();
        let next_state = Arc::new(RouterState {
            table: Arc::new(next),
            table_generation: next_seq,
            default_generation: next_default_gen,
            route_generations: next_gens,
            system_generation: prev.system_generation,
            uses_system,
        });
        let event = ProxyRouterEvent {
            table_generation: next_seq,
            system_generation: prev.system_generation,
        };
        self.state.store(next_state);
        let _ = self.watch_tx.send(event);

        ProxyUpdateOutcome {
            table_generation: next_seq,
            changed: true,
            default_changed,
            changed_routes: changed_routes.into_arc(),
        }
    }

    pub fn refresh_system_proxy(&self) -> bool {
        let _refresh = self.refresh_lock.lock();
        let value = self.system.fingerprint();
        let prev_value = self.os_cache.load().as_deref().map(|c| c.value);
        self.os_cache.store(Some(Arc::new(CachedFingerprint {
            value,
            updated_at: Instant::now(),
        })));
        match prev_value {
            Some(prev) if prev != value => {
                let _write = self.write_lock.lock();
                self.bump_system_generation_locked()
            }
            _ => false,
        }
    }

    #[inline]
    fn os_fingerprint_hit(&self) -> Option<u64> {
        let guard = self.os_cache.load();
        let cached = guard.as_deref()?;
        (cached.updated_at.elapsed() < OS_FINGERPRINT_TTL).then_some(cached.value)
    }

    pub fn os_fingerprint(&self) -> u64 {
        if let Some(value) = self.os_fingerprint_hit() {
            return value;
        }

        let _refresh = self.refresh_lock.lock();
        if let Some(cached) = self.os_cache.load().as_deref()
            && cached.updated_at.elapsed() < OS_FINGERPRINT_TTL
        {
            return cached.value;
        }

        let value = self.system.fingerprint();
        let prev_value = self.os_cache.load().as_deref().map(|c| c.value);
        self.os_cache.store(Some(Arc::new(CachedFingerprint {
            value,
            updated_at: Instant::now(),
        })));
        if let Some(prev) = prev_value
            && prev != value
        {
            let _write = self.write_lock.lock();
            self.bump_system_generation_locked();
        }
        value
    }

    pub fn resolve(&self, route: &RouteKey, target: &Url) -> Result<ResolvedRoute, TransportError> {
        let state = self.state.load();
        self.resolve_from_state(&state, route, target)
    }

    pub fn check_route(
        &self,
        route: &RouteKey,
        target: &Url,
        active: &ResolvedRoute,
    ) -> RouteCheck {
        let state = self.state.load();
        self.check_route_with_state(&state, route, target, active)
    }

    pub(crate) fn check_route_with_state(
        &self,
        state: &RouterState,
        route: &RouteKey,
        target: &Url,
        active: &ResolvedRoute,
    ) -> RouteCheck {
        if state.route_generation_for(route) == active.route_generation
            && (!active.rule_is_system || state.system_generation == active.system_generation)
        {
            return RouteCheck::Unchanged;
        }
        match self.resolve_from_state(state, route, target) {
            Ok(next) if next.proxy == active.proxy => RouteCheck::MetadataUpdated(next),
            Ok(_) | Err(_) => RouteCheck::Changed,
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<RouterState> {
        self.state.load_full()
    }

    #[cfg(test)]
    pub(crate) fn pool_generations(&self) -> (u64, u64, AHashMap<RouteKey, u64>, u64) {
        let state = self.state.load();
        (
            state.table_generation,
            state.default_generation,
            state.route_generations.to_map(),
            state.system_generation,
        )
    }

    #[cfg(test)]
    pub(crate) fn expire_os_cache_for_test(&self) {
        let _refresh = self.refresh_lock.lock();
        if let Some(cached) = self.os_cache.load().as_deref() {
            self.os_cache.store(Some(Arc::new(CachedFingerprint {
                value: cached.value,
                updated_at: Instant::now() - OS_FINGERPRINT_TTL - Duration::from_secs(1),
            })));
        }
    }

    fn bump_system_generation_locked(&self) -> bool {
        let prev = self.state.load_full();
        let next_sys_gen = prev.system_generation + 1;
        let uses_system = prev.uses_system;
        let next_state = Arc::new(RouterState {
            table: Arc::clone(&prev.table),
            table_generation: prev.table_generation,
            default_generation: prev.default_generation,
            route_generations: prev.route_generations.clone(),
            system_generation: next_sys_gen,
            uses_system,
        });
        let event = ProxyRouterEvent {
            table_generation: prev.table_generation,
            system_generation: next_sys_gen,
        };
        self.state.store(next_state);
        if uses_system {
            let _ = self.watch_tx.send(event);
        }
        uses_system
    }

    fn resolve_from_state(
        &self,
        state: &RouterState,
        route: &RouteKey,
        target: &Url,
    ) -> Result<ResolvedRoute, TransportError> {
        let rule = state.table.rule_for(route);
        let route_generation = state.route_generation_for(route);
        match rule {
            ProxyRule::Direct => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Direct,
                rule_is_system: false,
                route_generation,
                system_generation: state.system_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::Http(ep) => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Http(ep.clone()),
                rule_is_system: false,
                route_generation,
                system_generation: state.system_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::Https(ep) => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Https(ep.clone()),
                rule_is_system: false,
                route_generation,
                system_generation: state.system_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::Socks5(ep) => Ok(ResolvedRoute {
                proxy: ResolvedProxy::Socks5(ep.clone()),
                rule_is_system: false,
                route_generation,
                system_generation: state.system_generation,
                os_fingerprint: 0,
            }),
            ProxyRule::System => {
                let (os_fingerprint, system_generation) = match self.os_fingerprint_hit() {
                    Some(fp) => (fp, state.system_generation),
                    None => (self.os_fingerprint(), self.state.load().system_generation),
                };
                let proxy = self.system.resolve(target)?;
                Ok(ResolvedRoute {
                    proxy,
                    rule_is_system: true,
                    route_generation,
                    system_generation,
                    os_fingerprint,
                })
            }
        }
    }
}
