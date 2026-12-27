use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ahash::AHashMap;
use bytes::Bytes;
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Mutex as AsyncMutex, Notify},
};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    error::TransportError,
    hub::{LifecycleBarrier, TransportPolicy},
    pool::{build_tls_config, validate_user_agent},
    proxy::router::{ProxyRouter, ResolvedProxy, ResolvedRoute, RouteCheck, RouteKey, RouterState},
    tunnel::{ProbeIo, connect_probe_stream},
};

const MAX_H1_HEADER_BYTES: usize = 16 * 1024;
const H1_INITIAL_SCRATCH_CAP: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProbeProtocol {
    Http2Ping,
    Http1Head,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbeSample {
    pub rtt_ms: u32,
    pub protocol: ProbeProtocol,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbeConfig {
    pub connect_timeout: Duration,
    pub probe_timeout: Duration,
    pub idle_ttl: Duration,
    pub max_pooled: usize,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            probe_timeout: Duration::from_secs(5),
            idle_ttl: Duration::from_secs(120),
            max_pooled: 32,
        }
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct ProbePoolKey {
    route_key: RouteKey,
    proxy: ResolvedProxy,
    scheme: &'static str,
    host: SmolStr,
    port: u16,
}

struct PooledH2 {
    ping_pong: AsyncMutex<h2::PingPong>,
    _send_req: h2::client::SendRequest<Bytes>,
    driver_cancel: CancellationToken,
}

impl Drop for PooledH2 {
    fn drop(&mut self) {
        self.driver_cancel.cancel();
    }
}

struct PooledH1State {
    io: Option<ProbeIo>,
    scratch: Vec<u8>,
}

struct PooledH1 {
    state: AsyncMutex<PooledH1State>,
    request_bytes: Bytes,
}

enum PooledTransport {
    H2(PooledH2),
    H1(PooledH1),
}

struct PooledEntry {
    origin_url: Url,
    route: Mutex<ResolvedRoute>,
    transport: PooledTransport,
    last_used: Mutex<Instant>,
    last_used_tick: AtomicU64,
}

impl PooledEntry {
    fn is_expired_or_dead(&self, idle_ttl: Duration) -> bool {
        let expired = self.last_used.lock().elapsed() >= idle_ttl;
        let dead_h2 = matches!(
            &self.transport,
            PooledTransport::H2(h2) if h2.driver_cancel.is_cancelled()
        );
        expired || dead_h2
    }
}

struct InflightConnect {
    notify: Notify,
    result: Mutex<Option<Result<Arc<PooledEntry>, TransportError>>>,
    waiters: AtomicUsize,
    connect_cancel: CancellationToken,
}

impl InflightConnect {
    fn new(hub_token: &CancellationToken) -> Self {
        Self {
            notify: Notify::new(),
            result: Mutex::new(None),
            waiters: AtomicUsize::new(1),
            connect_cancel: hub_token.child_token(),
        }
    }
}

struct WaiterGuard {
    inflight: Arc<InflightConnect>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if self.inflight.waiters.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.inflight.connect_cancel.cancel();
        }
    }
}

struct ProberState {
    entries: AHashMap<ProbePoolKey, Arc<PooledEntry>>,
    inflight: AHashMap<ProbePoolKey, Arc<InflightConnect>>,
    capacity: usize,
    watermark: Option<Arc<RouterState>>,
    clock: AtomicU64,
}

impl ProberState {
    fn new(capacity: usize) -> Self {
        Self {
            entries: AHashMap::with_capacity(capacity),
            inflight: AHashMap::new(),
            capacity,
            watermark: None,
            clock: AtomicU64::new(1),
        }
    }

    fn next_tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed)
    }

    fn sweep_expired(&mut self, idle_ttl: Duration) {
        self.entries
            .retain(|_, entry| !entry.is_expired_or_dead(idle_ttl));
    }

    fn take_live_or_evict_expired(
        &mut self,
        key: &ProbePoolKey,
        idle_ttl: Duration,
    ) -> Option<Arc<PooledEntry>> {
        let entry = self.entries.get(key)?;
        if entry.is_expired_or_dead(idle_ttl) {
            self.entries.remove(key);
            return None;
        }
        let tick = self.next_tick();
        entry.last_used_tick.store(tick, Ordering::Relaxed);
        Some(Arc::clone(entry))
    }

    fn insert(&mut self, key: ProbePoolKey, entry: Arc<PooledEntry>, idle_ttl: Duration) {
        if let Some(wm) = &self.watermark {
            let min_gen = wm.route_generation_for(&key.route_key);
            let route_guard = entry.route.lock();
            if route_guard.route_generation < min_gen
                || (route_guard.rule_is_system
                    && route_guard.system_generation < wm.system_generation())
            {
                return;
            }
        }
        self.sweep_expired(idle_ttl);
        if !self.entries.contains_key(&key)
            && self.entries.len() >= self.capacity
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used_tick.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&lru_key);
        }
        let tick = self.next_tick();
        entry.last_used_tick.store(tick, Ordering::Relaxed);
        self.entries.insert(key, entry);
    }

    fn evict_if_same(&mut self, key: &ProbePoolKey, target: &Arc<PooledEntry>) {
        if self
            .entries
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, target))
        {
            self.entries.remove(key);
        }
    }
}

enum ProbeOutcome {
    CallerCancelled(TransportError),
    Fatal(TransportError),
    DeadPooled(TransportError),
}

pub struct EndpointProber {
    policy: TransportPolicy,
    router: Arc<ProxyRouter>,
    lifecycle: Arc<LifecycleBarrier>,
    config: ProbeConfig,
    tls_config: Result<Arc<rustls::ClientConfig>, TransportError>,
    state: Arc<Mutex<ProberState>>,
}

impl EndpointProber {
    pub fn new(
        policy: TransportPolicy,
        router: Arc<ProxyRouter>,
        lifecycle: Arc<LifecycleBarrier>,
    ) -> Self {
        Self::with_config(policy, router, lifecycle, ProbeConfig::default())
    }

    pub fn with_config(
        policy: TransportPolicy,
        router: Arc<ProxyRouter>,
        lifecycle: Arc<LifecycleBarrier>,
        config: ProbeConfig,
    ) -> Self {
        let tls_config = build_tls_config(&policy, &[b"h2", b"http/1.1"]);
        Self::with_config_and_tls(policy, router, lifecycle, config, tls_config)
    }

    pub(crate) fn with_tls(
        policy: TransportPolicy,
        router: Arc<ProxyRouter>,
        lifecycle: Arc<LifecycleBarrier>,
        tls_config: Result<Arc<rustls::ClientConfig>, TransportError>,
    ) -> Self {
        Self::with_config_and_tls(
            policy,
            router,
            lifecycle,
            ProbeConfig::default(),
            tls_config,
        )
    }

    fn with_config_and_tls(
        policy: TransportPolicy,
        router: Arc<ProxyRouter>,
        lifecycle: Arc<LifecycleBarrier>,
        config: ProbeConfig,
        tls_config: Result<Arc<rustls::ClientConfig>, TransportError>,
    ) -> Self {
        let validated_tls = validate_user_agent(policy.user_agent.as_str()).and(tls_config);
        let max_pooled = config.max_pooled.max(1);
        Self {
            policy,
            router,
            lifecycle,
            config: ProbeConfig {
                max_pooled,
                ..config
            },
            tls_config: validated_tls,
            state: Arc::new(Mutex::new(ProberState::new(max_pooled))),
        }
    }

    pub fn pooled_len(&self) -> usize {
        self.state.lock().entries.len()
    }

    pub fn evict_stale(&self, router: &ProxyRouter) {
        let current = router.snapshot();
        self.evict_stale_with_state(router, &current);
    }

    pub(crate) fn evict_stale_with_state(&self, router: &ProxyRouter, current: &Arc<RouterState>) {
        let cur_table = current.table_generation();
        let cur_sys = current.system_generation();
        let snapshot_entries = {
            let mut guard = self.state.lock();
            if !guard.entries.is_empty() {
                guard.sweep_expired(self.config.idle_ttl);
            }
            if guard.watermark.as_ref().is_some_and(|prev| {
                (prev.table_generation(), prev.system_generation()) >= (cur_table, cur_sys)
            }) {
                return;
            }
            guard.watermark = Some(Arc::clone(current));
            if guard.entries.is_empty() {
                return;
            }
            guard
                .entries
                .iter()
                .map(|(key, entry)| {
                    (
                        key.clone(),
                        Arc::clone(entry),
                        entry.origin_url.clone(),
                        entry.route.lock().clone(),
                    )
                })
                .collect::<Vec<_>>()
        };

        let decisions = snapshot_entries
            .into_iter()
            .map(|(key, entry, origin_url, current_route)| {
                let check = router.check_route_with_state(
                    current,
                    &key.route_key,
                    &origin_url,
                    &current_route,
                );
                (key, entry, check)
            })
            .collect::<Vec<_>>();

        let mut guard = self.state.lock();
        for (key, entry, check) in decisions {
            if !guard
                .entries
                .get(&key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &entry))
            {
                continue;
            }
            match check {
                RouteCheck::Unchanged => {}
                RouteCheck::MetadataUpdated(next) => {
                    *entry.route.lock() = next;
                }
                RouteCheck::Changed => {
                    guard.entries.remove(&key);
                }
            }
        }
    }

    pub async fn probe(
        &self,
        route_key: &RouteKey,
        url: &Url,
        cancel: &CancellationToken,
    ) -> Result<ProbeSample, TransportError> {
        let (scheme, host, port, use_tls) = normalize_origin(url, self.policy.allow_plaintext)?;
        let _permit = self.lifecycle.begin()?;
        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        let hub_token = self.lifecycle.token();
        let tls_config = self.tls_config.as_ref().map_err(Clone::clone)?;
        let route = self.router.resolve(route_key, url)?;
        let key = ProbePoolKey {
            route_key: route_key.clone(),
            proxy: route.proxy.clone(),
            scheme,
            host: host.clone(),
            port,
        };

        let (entry, was_pooled) = self
            .acquire_entry(&key, url, &route, use_tls, tls_config, cancel, &hub_token)
            .await?;

        match self.execute_probe(&key, &entry, cancel, &hub_token).await {
            Ok(sample) => Ok(sample),
            Err(ProbeOutcome::CallerCancelled(err)) => Err(err),
            Err(ProbeOutcome::Fatal(err)) => {
                self.state.lock().evict_if_same(&key, &entry);
                Err(err)
            }
            Err(ProbeOutcome::DeadPooled(err)) => {
                self.state.lock().evict_if_same(&key, &entry);
                if !was_pooled {
                    return Err(err);
                }
                let fresh_route = self.router.resolve(route_key, url)?;
                let fresh_key = ProbePoolKey {
                    route_key: route_key.clone(),
                    proxy: fresh_route.proxy.clone(),
                    scheme,
                    host,
                    port,
                };
                let (fresh_entry, _) = self
                    .acquire_entry(
                        &fresh_key,
                        url,
                        &fresh_route,
                        use_tls,
                        tls_config,
                        cancel,
                        &hub_token,
                    )
                    .await?;
                self.execute_probe(&fresh_key, &fresh_entry, cancel, &hub_token)
                    .await
                    .map_err(|outcome| match outcome {
                        ProbeOutcome::CallerCancelled(e) => e,
                        ProbeOutcome::Fatal(e) | ProbeOutcome::DeadPooled(e) => {
                            self.state.lock().evict_if_same(&fresh_key, &fresh_entry);
                            e
                        }
                    })
            }
        }
    }

    async fn acquire_entry(
        &self,
        key: &ProbePoolKey,
        origin_url: &Url,
        resolved_route: &ResolvedRoute,
        use_tls: bool,
        tls_config: &Arc<rustls::ClientConfig>,
        cancel: &CancellationToken,
        hub_token: &CancellationToken,
    ) -> Result<(Arc<PooledEntry>, bool), TransportError> {
        let task_permit = self.lifecycle.begin()?;
        let (inflight, is_leader) = {
            let mut guard = self.state.lock();
            if let Some(entry) = guard.take_live_or_evict_expired(key, self.config.idle_ttl) {
                return Ok((entry, true));
            }
            if let Some(existing) = guard.inflight.get(key) {
                existing.waiters.fetch_add(1, Ordering::AcqRel);
                (Arc::clone(existing), false)
            } else {
                let created = Arc::new(InflightConnect::new(hub_token));
                guard.inflight.insert(key.clone(), Arc::clone(&created));
                (created, true)
            }
        };

        let _waiter_guard = WaiterGuard {
            inflight: Arc::clone(&inflight),
        };

        if is_leader {
            let task_state = Arc::clone(&self.state);
            let task_router = Arc::clone(&self.router);
            let task_key = key.clone();
            let task_url = origin_url.clone();
            let task_route = resolved_route.clone();
            let task_tls = Arc::clone(tls_config);
            let task_user_agent = self.policy.user_agent.clone();
            let task_config = self.config;
            let task_hub_token = hub_token.clone();
            let task_inflight = Arc::clone(&inflight);
            tokio::spawn(async move {
                let _permit = task_permit;
                let res = connect_entry_standalone(
                    &task_key,
                    &task_url,
                    &task_route,
                    use_tls,
                    &task_tls,
                    task_user_agent.as_str(),
                    task_config.connect_timeout,
                    &task_inflight.connect_cancel,
                    &task_hub_token,
                )
                .await;
                let route_check = res
                    .as_ref()
                    .ok()
                    .map(|_| task_router.check_route(&task_key.route_key, &task_url, &task_route));
                {
                    let mut st = task_state.lock();
                    if st
                        .inflight
                        .get(&task_key)
                        .is_some_and(|current| Arc::ptr_eq(current, &task_inflight))
                    {
                        st.inflight.remove(&task_key);
                    }
                    if let (Ok(entry), Some(check)) = (&res, route_check) {
                        match check {
                            RouteCheck::Unchanged => {
                                st.insert(
                                    task_key.clone(),
                                    Arc::clone(entry),
                                    task_config.idle_ttl,
                                );
                            }
                            RouteCheck::MetadataUpdated(next) => {
                                *entry.route.lock() = next;
                                st.insert(
                                    task_key.clone(),
                                    Arc::clone(entry),
                                    task_config.idle_ttl,
                                );
                            }
                            RouteCheck::Changed => {}
                        }
                    }
                    *task_inflight.result.lock() = Some(res);
                }
                task_inflight.notify.notify_waiters();
            });
        } else {
            drop(task_permit);
        }

        let notified = inflight.notify.notified();
        if let Some(res) = inflight.result.lock().clone() {
            return res.map(|entry| (entry, false));
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(TransportError::Cancelled),
            _ = hub_token.cancelled() => Err(TransportError::Closed),
            _ = notified => inflight
                .result
                .lock()
                .clone()
                .unwrap_or(Err(TransportError::Cancelled))
                .map(|entry| (entry, false)),
        }
    }

    async fn execute_probe(
        &self,
        key: &ProbePoolKey,
        entry: &Arc<PooledEntry>,
        cancel: &CancellationToken,
        hub_token: &CancellationToken,
    ) -> Result<ProbeSample, ProbeOutcome> {
        match &entry.transport {
            PooledTransport::H2(h2_entry) => {
                let mut pp = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::CallerCancelled(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::CallerCancelled(TransportError::Closed)),
                    guard = h2_entry.ping_pong.lock() => guard,
                };
                if h2_entry.driver_cancel.is_cancelled() {
                    return Err(ProbeOutcome::DeadPooled(TransportError::Probe {
                        reason: SmolStr::new_static("h2 connection closed"),
                        is_timeout: false,
                    }));
                }
                let t0 = Instant::now();
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Closed)),
                    res = tokio::time::timeout(self.config.probe_timeout, pp.ping(h2::Ping::opaque())) => res,
                };
                match res {
                    Ok(Ok(_pong)) => {
                        let elapsed = t0.elapsed();
                        *entry.last_used.lock() = Instant::now();
                        Ok(ProbeSample {
                            rtt_ms: u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX),
                            protocol: ProbeProtocol::Http2Ping,
                        })
                    }
                    Ok(Err(err)) => Err(ProbeOutcome::DeadPooled(TransportError::Probe {
                        reason: SmolStr::new(format!("h2 ping failed: {err}")),
                        is_timeout: false,
                    })),
                    Err(_) => Err(ProbeOutcome::Fatal(TransportError::Probe {
                        reason: SmolStr::new_static("h2 ping timed out"),
                        is_timeout: true,
                    })),
                }
            }
            PooledTransport::H1(h1_entry) => {
                let mut h1_state = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::CallerCancelled(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::CallerCancelled(TransportError::Closed)),
                    guard = h1_entry.state.lock() => guard,
                };
                let Some(mut io) = h1_state.io.take() else {
                    return Err(ProbeOutcome::DeadPooled(TransportError::Probe {
                        reason: SmolStr::new_static("h1 connection unavailable"),
                        is_timeout: false,
                    }));
                };
                let t0 = Instant::now();
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Cancelled)),
                    _ = hub_token.cancelled() => return Err(ProbeOutcome::Fatal(TransportError::Closed)),
                    res = tokio::time::timeout(
                        self.config.probe_timeout,
                        run_h1_head(&mut io, &h1_entry.request_bytes, &mut h1_state.scratch),
                    ) => res,
                };
                match res {
                    Ok(Ok(keep_alive)) => {
                        let elapsed = t0.elapsed();
                        *entry.last_used.lock() = Instant::now();
                        if keep_alive {
                            h1_state.io = Some(io);
                        } else {
                            drop(io);
                            drop(h1_state);
                            self.state.lock().evict_if_same(key, entry);
                        }
                        Ok(ProbeSample {
                            rtt_ms: u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX),
                            protocol: ProbeProtocol::Http1Head,
                        })
                    }
                    Ok(Err(err)) => Err(ProbeOutcome::DeadPooled(err)),
                    Err(_) => Err(ProbeOutcome::Fatal(TransportError::Probe {
                        reason: SmolStr::new_static("h1 head probe timed out"),
                        is_timeout: true,
                    })),
                }
            }
        }
    }
}

async fn connect_entry_standalone(
    key: &ProbePoolKey,
    origin_url: &Url,
    resolved_route: &ResolvedRoute,
    use_tls: bool,
    tls_config: &Arc<rustls::ClientConfig>,
    user_agent: &str,
    connect_timeout: Duration,
    connect_cancel: &CancellationToken,
    hub_token: &CancellationToken,
) -> Result<Arc<PooledEntry>, TransportError> {
    let deadline = Instant::now().checked_add(connect_timeout);
    let connected = connect_probe_stream(
        &key.proxy,
        key.host.as_str(),
        key.port,
        use_tls,
        tls_config,
        connect_timeout,
        connect_cancel,
    )
    .await?;

    let transport = if connected.is_h2 {
        let remaining = deadline
            .map(|end| end.saturating_duration_since(Instant::now()))
            .unwrap_or(connect_timeout);
        let (send_req, mut conn) = tokio::select! {
            biased;
            _ = connect_cancel.cancelled() => return Err(TransportError::Closed),
            res = tokio::time::timeout(remaining, h2::client::handshake(connected.io)) => {
                match res {
                    Ok(Ok(pair)) => pair,
                    Ok(Err(err)) => return Err(TransportError::Probe {
                        reason: SmolStr::new(format!("h2 handshake failed: {err}")),
                        is_timeout: false,
                    }),
                    Err(_) => return Err(TransportError::Probe {
                        reason: SmolStr::new_static("h2 handshake timed out"),
                        is_timeout: true,
                    }),
                }
            }
        };
        let ping_pong = conn.ping_pong().ok_or_else(|| TransportError::Probe {
            reason: SmolStr::new_static("h2 connection missing ping_pong handle"),
            is_timeout: false,
        })?;
        let driver_cancel = hub_token.child_token();
        let task_cancel = driver_cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = task_cancel.cancelled() => {}
                _ = conn => {}
            }
            task_cancel.cancel();
        });
        PooledTransport::H2(PooledH2 {
            ping_pong: AsyncMutex::new(ping_pong),
            _send_req: send_req,
            driver_cancel,
        })
    } else {
        let request_bytes =
            format_h1_head_request(key.host.as_str(), key.port, use_tls, user_agent);
        PooledTransport::H1(PooledH1 {
            state: AsyncMutex::new(PooledH1State {
                io: Some(connected.io),
                scratch: Vec::with_capacity(H1_INITIAL_SCRATCH_CAP),
            }),
            request_bytes,
        })
    };

    Ok(Arc::new(PooledEntry {
        origin_url: origin_url.clone(),
        route: Mutex::new(resolved_route.clone()),
        transport,
        last_used: Mutex::new(Instant::now()),
        last_used_tick: AtomicU64::new(0),
    }))
}

fn normalize_origin(
    url: &Url,
    allow_plaintext: bool,
) -> Result<(&'static str, SmolStr, u16, bool), TransportError> {
    let (scheme, default_port, use_tls) = match url.scheme() {
        "wss" | "https" => ("https", 443u16, true),
        "ws" | "http" if allow_plaintext => ("http", 80u16, false),
        other => {
            return Err(TransportError::InvalidProbeScheme {
                scheme: SmolStr::new(other),
            });
        }
    };
    let raw_host = url.host_str().unwrap_or("");
    let host = raw_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_host);
    if host.is_empty() {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("probe url empty host"),
            is_timeout: false,
        });
    }
    let port = url.port().unwrap_or(default_port);
    Ok((scheme, SmolStr::new(host), port, use_tls))
}

fn format_h1_head_request(host: &str, port: u16, use_tls: bool, user_agent: &str) -> Bytes {
    let default_port = if use_tls { 443 } else { 80 };
    let host_part = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let host_header = if port == default_port {
        host_part
    } else {
        format!("{host_part}:{port}")
    };
    Bytes::from(format!(
        "HEAD / HTTP/1.1\r\nHost: {host_header}\r\nConnection: keep-alive\r\nUser-Agent: {user_agent}\r\n\r\n"
    ))
}

async fn run_h1_head(
    io: &mut ProbeIo,
    request_bytes: &[u8],
    scratch: &mut Vec<u8>,
) -> Result<bool, TransportError> {
    write_h1_request(io, request_bytes)
        .await
        .map_err(|err| TransportError::Probe {
            reason: SmolStr::new(format!("h1 write failed: {err}")),
            is_timeout: false,
        })?;

    scratch.clear();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let n = io
            .read(&mut chunk)
            .await
            .map_err(|err| TransportError::Probe {
                reason: SmolStr::new(format!("h1 read failed: {err}")),
                is_timeout: false,
            })?;
        if n == 0 {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("h1 server closed before response headers"),
                is_timeout: false,
            });
        }
        if scratch.len() + n > MAX_H1_HEADER_BYTES {
            return Err(TransportError::Probe {
                reason: SmolStr::new_static("h1 response headers exceed limit"),
                is_timeout: false,
            });
        }
        let prev_len = scratch.len();
        scratch.extend_from_slice(&chunk[..n]);
        let scan_start = prev_len.saturating_sub(3);
        if let Some(rel) = scratch[scan_start..]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
        {
            break scan_start + rel;
        }
    };

    parse_h1_response(scratch, header_end)
}

async fn write_h1_request(io: &mut ProbeIo, request_bytes: &[u8]) -> std::io::Result<()> {
    io.write_all(request_bytes).await?;
    if matches!(io, ProbeIo::Tls(_)) {
        io.flush().await?;
    }
    Ok(())
}

pub fn parse_h1_response(buf: &[u8], header_end: usize) -> Result<bool, TransportError> {
    if header_end > buf.len() {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("h1 response invalid header boundary"),
            is_timeout: false,
        });
    }
    let header_bytes = &buf[..header_end];
    let first_line_end = header_bytes
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(header_bytes.len());
    let status_line = &header_bytes[..first_line_end];
    let (is_http11, rest) = if let Some(rest) = status_line.strip_prefix(b"HTTP/1.1 ") {
        (true, rest)
    } else if let Some(rest) = status_line.strip_prefix(b"HTTP/1.0 ") {
        (false, rest)
    } else {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("h1 response invalid protocol version"),
            is_timeout: false,
        });
    };
    let trimmed = trim_ascii_bytes(rest);
    let code_bytes = trimmed
        .split(|b| b.is_ascii_whitespace())
        .next()
        .unwrap_or(b"");
    if code_bytes.len() != 3 || !code_bytes.iter().all(|b| b.is_ascii_digit()) {
        return Err(TransportError::Probe {
            reason: SmolStr::new_static("h1 response invalid status code"),
            is_timeout: false,
        });
    }

    let mut connection_close = false;
    let mut cursor = first_line_end + 2;
    while cursor < header_bytes.len() {
        let remaining = &header_bytes[cursor..];
        let rel_end = remaining
            .windows(2)
            .position(|w| w == b"\r\n")
            .unwrap_or(remaining.len());
        let line = &remaining[..rel_end];
        if let Some(colon) = line.iter().position(|&b| b == b':') {
            let name = trim_ascii_bytes(&line[..colon]);
            if name.eq_ignore_ascii_case(b"connection") {
                let value = &line[colon + 1..];
                if value
                    .split(|&b| b == b',')
                    .any(|tok| trim_ascii_bytes(tok).eq_ignore_ascii_case(b"close"))
                {
                    connection_close = true;
                }
            }
        }
        cursor = cursor.saturating_add(rel_end + 2);
    }

    let has_trailing = buf.len() != header_end + 4;
    Ok(is_http11 && !connection_close && !has_trailing)
}

fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}
