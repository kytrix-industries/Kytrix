use std::{
    borrow::Borrow,
    hash::{Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use http::{
    HeaderMap, HeaderName, Method, StatusCode,
    header::{AUTHORIZATION, COOKIE, HOST, LOCATION, PROXY_AUTHORIZATION},
};
use reqwest::{Client, Proxy, redirect::Policy as RedirectPolicy};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    dns::LocalhostDnsResolver,
    error::TransportError,
    hub::{LifecycleBarrier, TransportPermit, TransportPolicy},
    pool::{
        RouteClientPool, RoutePoolKey, build_tls_config, format_proxy_build_error,
        format_reqwest_error, validate_user_agent,
    },
    proxy::router::{ProxyRouter, ResolvedProxy, ResolvedRoute, RouteKey, RouterState},
};

const MAX_POOLED_CLIENTS: usize = 64;
const HTTP_POOL_MAX_IDLE_PER_HOST: usize = 16;
const HTTP_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const HTTP2_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const HTTP2_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);
const HEADER_DPOP: HeaderName = HeaderName::from_static("dpop");

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct HttpProfile {
    pub name: &'static str,
    pub connect_timeout: Duration,
    pub request_timeout: Option<Duration>,
    pub max_redirects: usize,
    pub max_body_bytes: usize,
}

impl HttpProfile {
    pub const fn api() -> Self {
        Self {
            name: "api",
            connect_timeout: Duration::from_secs(10),
            request_timeout: Some(Duration::from_secs(15)),
            max_redirects: 0,
            max_body_bytes: 30 * 1024 * 1024,
        }
    }

    pub const fn media() -> Self {
        Self {
            name: "media",
            connect_timeout: Duration::from_secs(10),
            request_timeout: Some(Duration::from_secs(30)),
            max_redirects: 4,
            max_body_bytes: 32 * 1024 * 1024,
        }
    }

    pub const fn metadata() -> Self {
        Self {
            name: "metadata",
            connect_timeout: Duration::from_secs(10),
            request_timeout: Some(Duration::from_secs(30)),
            max_redirects: 10,
            max_body_bytes: 64 * 1024,
        }
    }

    pub const fn download(max_body_bytes: usize) -> Self {
        Self {
            name: "download",
            connect_timeout: Duration::from_secs(10),
            request_timeout: None,
            max_redirects: 10,
            max_body_bytes,
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
struct PoolKey {
    route_key: RouteKey,
    proxy: ResolvedProxy,
    connect_timeout: Duration,
}

trait PoolKeyView {
    fn parts(&self) -> (&RouteKey, &ResolvedProxy, Duration);
}

impl PoolKeyView for PoolKey {
    fn parts(&self) -> (&RouteKey, &ResolvedProxy, Duration) {
        (&self.route_key, &self.proxy, self.connect_timeout)
    }
}

struct PoolKeyRef<'a> {
    route_key: &'a RouteKey,
    proxy: &'a ResolvedProxy,
    connect_timeout: Duration,
}

impl PoolKeyView for PoolKeyRef<'_> {
    fn parts(&self) -> (&RouteKey, &ResolvedProxy, Duration) {
        (self.route_key, self.proxy, self.connect_timeout)
    }
}

impl PartialEq for dyn PoolKeyView + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn PoolKeyView + '_ {}

impl Hash for dyn PoolKeyView + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl Hash for PoolKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl<'a> Borrow<dyn PoolKeyView + 'a> for PoolKey {
    fn borrow(&self) -> &(dyn PoolKeyView + 'a) {
        self
    }
}

impl RoutePoolKey for PoolKey {
    fn route_key(&self) -> &RouteKey {
        &self.route_key
    }

    fn proxy(&self) -> &ResolvedProxy {
        &self.proxy
    }
}

pub struct HttpClientPool {
    policy: TransportPolicy,
    tls_config: Result<Arc<rustls::ClientConfig>, TransportError>,
    pool: RouteClientPool<PoolKey, Client>,
}

impl HttpClientPool {
    pub fn new(policy: TransportPolicy) -> Self {
        Self::with_capacity(policy, MAX_POOLED_CLIENTS)
    }

    pub fn with_capacity(policy: TransportPolicy, capacity: usize) -> Self {
        let tls_config = build_tls_config(&policy, &[b"h2", b"http/1.1"]);
        Self {
            policy,
            tls_config,
            pool: RouteClientPool::new(capacity),
        }
    }

    pub(crate) fn with_tls(
        policy: TransportPolicy,
        tls_config: Result<Arc<rustls::ClientConfig>, TransportError>,
    ) -> Self {
        Self {
            policy,
            tls_config,
            pool: RouteClientPool::new(MAX_POOLED_CLIENTS),
        }
    }

    pub fn len(&self) -> usize {
        self.pool.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pool.is_empty()
    }

    pub fn evict_stale(&self, router: &ProxyRouter) {
        self.pool.evict_stale(router);
    }

    pub(crate) fn evict_stale_with_state(&self, current: &Arc<RouterState>) {
        self.pool.evict_stale_with_state(current);
    }

    pub fn client(
        &self,
        route_key: &RouteKey,
        route: &ResolvedRoute,
        profile: HttpProfile,
    ) -> Result<Client, TransportError> {
        let lookup = PoolKeyRef {
            route_key,
            proxy: &route.proxy,
            connect_timeout: profile.connect_timeout,
        };
        if let Some(existing) = self.pool.get(&lookup as &dyn PoolKeyView) {
            return Ok(existing);
        }
        let tls = self.tls_config.as_ref().map_err(Clone::clone)?;
        let built =
            build_http_client_with_tls(&self.policy, &route.proxy, profile.connect_timeout, tls)?;
        let key = PoolKey {
            route_key: route_key.clone(),
            proxy: route.proxy.clone(),
            connect_timeout: profile.connect_timeout,
        };
        Ok(self.pool.insert_or_get(key, built, route))
    }
}

#[cfg(test)]
pub(crate) fn build_http_client(
    policy: &TransportPolicy,
    proxy: &ResolvedProxy,
    profile: HttpProfile,
) -> Result<Client, TransportError> {
    let tls = build_tls_config(policy, &[b"h2", b"http/1.1"])?;
    build_http_client_with_tls(policy, proxy, profile.connect_timeout, &tls)
}

fn build_http_client_with_tls(
    policy: &TransportPolicy,
    proxy: &ResolvedProxy,
    connect_timeout: Duration,
    tls_config: &Arc<rustls::ClientConfig>,
) -> Result<Client, TransportError> {
    validate_user_agent(policy.user_agent.as_str())?;
    let mut builder = Client::builder()
        .tls_backend_preconfigured((**tls_config).clone())
        .connect_timeout(connect_timeout)
        .https_only(!policy.allow_plaintext)
        .tcp_nodelay(true)
        .pool_max_idle_per_host(HTTP_POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(Some(HTTP_POOL_IDLE_TIMEOUT))
        .http2_adaptive_window(true)
        .http2_keep_alive_interval(Some(HTTP2_KEEPALIVE_INTERVAL))
        .http2_keep_alive_timeout(HTTP2_KEEPALIVE_TIMEOUT)
        .redirect(RedirectPolicy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .dns_resolver(LocalhostDnsResolver)
        .user_agent(policy.user_agent.as_str());

    if let Some(proxy_url) = proxy.endpoint_url() {
        let parsed =
            Proxy::all(proxy_url.as_str()).map_err(|err| TransportError::InvalidProxy {
                reason: format_proxy_build_error(err),
            })?;
        builder = builder.proxy(parsed);
    }

    builder.build().map_err(|err| TransportError::ClientBuild {
        reason: format_reqwest_error(err),
    })
}

pub type HostAllowlist = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub route_key: RouteKey,
    pub method: Method,
    pub url: Url,
    pub profile: HttpProfile,
    pub headers: HeaderMap,
    pub body: Option<Bytes>,
}

impl HttpRequest {
    pub fn get(route_key: RouteKey, url: Url, profile: HttpProfile) -> Self {
        Self {
            route_key,
            method: Method::GET,
            url,
            profile,
            headers: HeaderMap::new(),
            body: None,
        }
    }
}

pub struct HttpResponse {
    pub status: StatusCode,
    pub final_url: Url,
    pub route: ResolvedRoute,
    raw: reqwest::Response,
    permit: TransportPermit,
}

impl HttpResponse {
    pub fn headers(&self) -> &HeaderMap {
        self.raw.headers()
    }

    pub fn content_length(&self) -> Option<u64> {
        self.raw.content_length()
    }

    pub async fn next_chunk(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<Bytes>, TransportError> {
        next_chunk_cancellable(&mut self.raw, cancel, self.permit.cancel_token()).await
    }

    pub async fn read_bytes_limited(
        mut self,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Bytes, TransportError> {
        if let Some(len) = self.raw.content_length()
            && len > limit as u64
        {
            return Err(TransportError::ResponseBodyTooLarge {
                limit,
                actual: Some(len),
            });
        }
        let hub_token = self.permit.cancel_token();
        let Some(first) = next_chunk_cancellable(&mut self.raw, cancel, hub_token).await? else {
            return Ok(Bytes::new());
        };
        if first.len() > limit {
            return Err(TransportError::ResponseBodyTooLarge {
                limit,
                actual: Some(first.len() as u64),
            });
        }
        let Some(second) = next_chunk_cancellable(&mut self.raw, cancel, hub_token).await? else {
            return Ok(first);
        };
        let combined_len = (first.len() as u64).saturating_add(second.len() as u64);
        if combined_len > limit as u64 {
            return Err(TransportError::ResponseBodyTooLarge {
                limit,
                actual: Some(combined_len),
            });
        }
        let initial_cap = self
            .raw
            .content_length()
            .map(|n| {
                usize::try_from(n)
                    .unwrap_or(usize::MAX)
                    .min(limit)
                    .min(256 * 1024)
            })
            .unwrap_or(0)
            .max(first.len() + second.len());
        let mut buf = BytesMut::with_capacity(initial_cap);
        buf.extend_from_slice(&first);
        buf.extend_from_slice(&second);
        while let Some(chunk) = next_chunk_cancellable(&mut self.raw, cancel, hub_token).await? {
            let next_len = (buf.len() as u64).saturating_add(chunk.len() as u64);
            if next_len > limit as u64 {
                return Err(TransportError::ResponseBodyTooLarge {
                    limit,
                    actual: Some(next_len),
                });
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf.freeze())
    }

    pub async fn stream_limited(
        mut self,
        limit: usize,
        cancel: &CancellationToken,
        on_chunk: &mut (dyn FnMut(Bytes) -> Result<(), TransportError> + Send),
    ) -> Result<u64, TransportError> {
        if let Some(len) = self.raw.content_length()
            && len > limit as u64
        {
            return Err(TransportError::ResponseBodyTooLarge {
                limit,
                actual: Some(len),
            });
        }
        let hub_token = self.permit.cancel_token();
        let mut total = 0u64;
        while let Some(chunk) = next_chunk_cancellable(&mut self.raw, cancel, hub_token).await? {
            total = total.saturating_add(chunk.len() as u64);
            if total > limit as u64 {
                return Err(TransportError::ResponseBodyTooLarge {
                    limit,
                    actual: Some(total),
                });
            }
            on_chunk(chunk)?;
        }
        Ok(total)
    }
}

async fn next_chunk_cancellable(
    response: &mut reqwest::Response,
    cancel: &CancellationToken,
    hub_token: &CancellationToken,
) -> Result<Option<Bytes>, TransportError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(TransportError::Cancelled),
        _ = hub_token.cancelled() => Err(TransportError::Closed),
        chunk = response.chunk() => chunk.map_err(|err| TransportError::ResponseRead {
            reason: format_reqwest_error(err),
        }),
    }
}

#[derive(Clone)]
pub struct HttpExecutor {
    router: Arc<ProxyRouter>,
    pool: Arc<HttpClientPool>,
    lifecycle: Arc<LifecycleBarrier>,
}

impl HttpExecutor {
    pub fn new(
        router: Arc<ProxyRouter>,
        pool: Arc<HttpClientPool>,
        lifecycle: Arc<LifecycleBarrier>,
    ) -> Self {
        Self {
            router,
            pool,
            lifecycle,
        }
    }

    pub async fn send(
        &self,
        request: HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, TransportError> {
        let permit = self.lifecycle.begin()?;
        let route = self.router.resolve(&request.route_key, &request.url)?;
        let client = self
            .pool
            .client(&request.route_key, &route, request.profile)?;

        let mut req = client
            .request(request.method, request.url.clone())
            .headers(request.headers);
        if let Some(timeout) = request.profile.request_timeout {
            req = req.timeout(timeout);
        }
        if let Some(payload) = request.body {
            req = req.body(payload);
        }

        let raw = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TransportError::Cancelled),
            _ = permit.cancel_token().cancelled() => return Err(TransportError::Closed),
            res = req.send() => res.map_err(map_reqwest_error)?,
        };

        Ok(HttpResponse {
            status: raw.status(),
            final_url: request.url,
            route,
            raw,
            permit,
        })
    }

    pub async fn get_with_redirects(
        &self,
        route_key: &RouteKey,
        initial_url: Url,
        profile: HttpProfile,
        headers: HeaderMap,
        allow_host: Option<&HostAllowlist>,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, TransportError> {
        let mut current_url = initial_url;
        if let Some(check) = allow_host
            && !check(&current_url)
        {
            return Err(TransportError::RedirectDisallowedHost {
                host: SmolStr::new(current_url.host_str().unwrap_or("")),
            });
        }

        let deadline = profile
            .request_timeout
            .and_then(|t| Instant::now().checked_add(t));
        let mut hop_headers = headers;
        let mut hops = 0usize;
        loop {
            let hop_timeout = match deadline {
                Some(end) => {
                    let rem = end.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return Err(TransportError::Request {
                            reason: SmolStr::new_static("redirect request timed out"),
                            is_connect: false,
                            is_timeout: true,
                        });
                    }
                    Some(rem)
                }
                None => None,
            };
            let hop_profile = HttpProfile {
                request_timeout: hop_timeout,
                ..profile
            };
            let response = self
                .send(
                    HttpRequest {
                        route_key: route_key.clone(),
                        method: Method::GET,
                        url: current_url.clone(),
                        profile: hop_profile,
                        headers: hop_headers.clone(),
                        body: None,
                    },
                    cancel,
                )
                .await?;

            if !is_followable_redirect(response.status) {
                return Ok(response);
            }

            if hops >= profile.max_redirects {
                return Err(TransportError::RedirectLimit {
                    limit: profile.max_redirects,
                });
            }

            let location_raw = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(TransportError::RedirectMissingLocation)?;

            let next_url = current_url.join(location_raw).map_err(|_| {
                TransportError::RedirectMalformedLocation {
                    location: SmolStr::new(location_raw),
                }
            })?;

            validate_redirect_target(&current_url, &next_url, allow_host)?;
            if !same_origin(&current_url, &next_url) {
                strip_cross_origin_headers(&mut hop_headers);
            }
            current_url = next_url;
            hops += 1;
        }
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn strip_cross_origin_headers(headers: &mut HeaderMap) {
    headers.remove(AUTHORIZATION);
    headers.remove(PROXY_AUTHORIZATION);
    headers.remove(COOKIE);
    headers.remove(HOST);
    headers.remove(&HEADER_DPOP);
    let sensitive_names: Vec<HeaderName> = headers
        .iter()
        .filter(|(_, value)| value.is_sensitive())
        .map(|(name, _)| name.clone())
        .collect();
    for name in sensitive_names {
        headers.remove(&name);
    }
}

pub(crate) fn is_followable_redirect(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

pub(crate) fn validate_redirect_target(
    from: &Url,
    to: &Url,
    allow_host: Option<&HostAllowlist>,
) -> Result<(), TransportError> {
    if !matches!(to.scheme(), "http" | "https") {
        return Err(TransportError::RedirectDisallowedScheme {
            scheme: SmolStr::new(to.scheme()),
        });
    }
    if from.scheme() == "https" && to.scheme() != "https" {
        return Err(TransportError::RedirectDowngrade);
    }
    if let Some(check) = allow_host
        && !check(to)
    {
        return Err(TransportError::RedirectDisallowedHost {
            host: SmolStr::new(to.host_str().unwrap_or("")),
        });
    }
    Ok(())
}

fn map_reqwest_error(err: reqwest::Error) -> TransportError {
    let is_connect = err.is_connect();
    let is_timeout = err.is_timeout();
    TransportError::Request {
        reason: format_reqwest_error(err),
        is_connect,
        is_timeout,
    }
}
