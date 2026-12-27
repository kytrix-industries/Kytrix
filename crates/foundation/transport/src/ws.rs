use std::{
    borrow::Borrow,
    fmt,
    hash::{Hash, Hasher},
    ops::Deref,
    str::Utf8Error,
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use futures::SinkExt;
use http::{
    HeaderMap, StatusCode,
    header::{
        CONNECTION, HOST, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY,
        SEC_WEBSOCKET_VERSION, UPGRADE,
    },
};
use rand::Rng;
use reqwest::{Client, Proxy, redirect::Policy as RedirectPolicy};
use sha1::{Digest, Sha1};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use url::Url;
use yawc::{
    HttpStream, HttpWebSocket, Options, Role, WebSocket, WebSocketError,
    close::CloseCode,
    frame::{Frame, OpCode},
};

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

const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const WS_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const WS_FRAGMENT_TIMEOUT: Duration = Duration::from_secs(30);
const WS_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const WS_COMPRESSION_THRESHOLD_BYTES: usize = 256;
const WS_MAX_CONTROL_PAYLOAD_BYTES: usize = 125;
const WS_MAX_POOLED_CLIENTS: usize = 32;
const WS_POOL_MAX_IDLE_PER_HOST: usize = 2;
const WS_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const WS_ACCEPT_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Clone, Default, Eq, Hash, PartialEq)]
pub struct Utf8Bytes(Bytes);

impl Utf8Bytes {
    pub const fn from_static(s: &'static str) -> Self {
        Self(Bytes::from_static(s.as_bytes()))
    }

    pub fn try_from_bytes(bytes: Bytes) -> Result<Self, Utf8Error> {
        std::str::from_utf8(&bytes)?;
        Ok(Self(bytes))
    }

    pub fn into_bytes(self) -> Bytes {
        self.0
    }

    pub fn as_str(&self) -> &str {
        unsafe { std::str::from_utf8_unchecked(&self.0) }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Deref for Utf8Bytes {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl AsRef<str> for Utf8Bytes {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<[u8]> for Utf8Bytes {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl Borrow<str> for Utf8Bytes {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Debug for Utf8Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for Utf8Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq<&str> for Utf8Bytes {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for Utf8Bytes {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<String> for Utf8Bytes {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl PartialEq<SmolStr> for Utf8Bytes {
    fn eq(&self, other: &SmolStr) -> bool {
        self.as_str() == other.as_str()
    }
}

impl From<&'static str> for Utf8Bytes {
    fn from(value: &'static str) -> Self {
        Self::from_static(value)
    }
}

impl From<String> for Utf8Bytes {
    fn from(value: String) -> Self {
        Self(Bytes::from(value))
    }
}

impl From<SmolStr> for Utf8Bytes {
    fn from(value: SmolStr) -> Self {
        Self(Bytes::copy_from_slice(value.as_bytes()))
    }
}

impl TryFrom<Bytes> for Utf8Bytes {
    type Error = Utf8Error;

    fn try_from(value: Bytes) -> Result<Self, Self::Error> {
        Self::try_from_bytes(value)
    }
}

impl From<Utf8Bytes> for Bytes {
    fn from(value: Utf8Bytes) -> Self {
        value.0
    }
}

#[derive(Clone, Eq, PartialEq)]
struct WsPoolKey {
    route_key: RouteKey,
    proxy: ResolvedProxy,
}

trait WsPoolKeyView {
    fn parts(&self) -> (&RouteKey, &ResolvedProxy);
}

impl WsPoolKeyView for WsPoolKey {
    fn parts(&self) -> (&RouteKey, &ResolvedProxy) {
        (&self.route_key, &self.proxy)
    }
}

struct WsPoolKeyRef<'a> {
    route_key: &'a RouteKey,
    proxy: &'a ResolvedProxy,
}

impl WsPoolKeyView for WsPoolKeyRef<'_> {
    fn parts(&self) -> (&RouteKey, &ResolvedProxy) {
        (self.route_key, self.proxy)
    }
}

impl PartialEq for dyn WsPoolKeyView + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn WsPoolKeyView + '_ {}

impl Hash for dyn WsPoolKeyView + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl Hash for WsPoolKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl<'a> Borrow<dyn WsPoolKeyView + 'a> for WsPoolKey {
    fn borrow(&self) -> &(dyn WsPoolKeyView + 'a) {
        self
    }
}

impl RoutePoolKey for WsPoolKey {
    fn route_key(&self) -> &RouteKey {
        &self.route_key
    }

    fn proxy(&self) -> &ResolvedProxy {
        &self.proxy
    }
}

pub struct WsClientPool {
    policy: TransportPolicy,
    tls_config: Result<Arc<rustls::ClientConfig>, TransportError>,
    pool: RouteClientPool<WsPoolKey, Client>,
    connect_timeout: Duration,
    write_timeout: Duration,
}

impl WsClientPool {
    pub fn new(policy: TransportPolicy) -> Self {
        Self::with_capacity(policy, WS_MAX_POOLED_CLIENTS)
    }

    pub fn with_capacity(policy: TransportPolicy, capacity: usize) -> Self {
        let tls_config = build_tls_config(&policy, &[b"http/1.1"]);
        Self {
            policy,
            tls_config,
            pool: RouteClientPool::new(capacity),
            connect_timeout: WS_CONNECT_TIMEOUT,
            write_timeout: WS_WRITE_TIMEOUT,
        }
    }

    pub fn with_timeouts(mut self, connect_timeout: Duration, write_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self.write_timeout = write_timeout;
        self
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
    ) -> Result<Client, TransportError> {
        let lookup = WsPoolKeyRef {
            route_key,
            proxy: &route.proxy,
        };
        if let Some(existing) = self.pool.get(&lookup as &dyn WsPoolKeyView) {
            return Ok(existing);
        }
        let tls = self.tls_config.as_ref().map_err(Clone::clone)?;
        let built =
            build_ws_client_with_tls(&self.policy, &route.proxy, self.connect_timeout, tls)?;
        let key = WsPoolKey {
            route_key: route_key.clone(),
            proxy: route.proxy.clone(),
        };
        Ok(self.pool.insert_or_get(key, built, route))
    }

    pub async fn connect(
        &self,
        router: &ProxyRouter,
        lifecycle: &Arc<LifecycleBarrier>,
        route_key: &RouteKey,
        url: Url,
        headers: HeaderMap,
        cancel: &CancellationToken,
    ) -> Result<WsStream, TransportError> {
        validate_ws_scheme(&url, self.policy.allow_plaintext)?;
        let permit = lifecycle.begin()?;
        let route = router.resolve(route_key, &url)?;
        let client = self.client(route_key, &route)?;

        let options = Options::default()
            .with_limits(WS_MAX_FRAME_BYTES, WS_MAX_FRAME_BYTES)
            .with_fragment_timeout(WS_FRAGMENT_TIMEOUT)
            .with_utf8()
            .with_low_latency_compression()
            .with_compression_threshold(WS_COMPRESSION_THRESHOLD_BYTES);

        let connect_timeout = self.connect_timeout;
        let write_timeout = self.write_timeout;
        let upgrade_fut = upgrade_websocket(url, client, headers, options);
        let socket = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TransportError::Cancelled),
            _ = permit.cancel_token().cancelled() => return Err(TransportError::Closed),
            res = tokio::time::timeout(connect_timeout, upgrade_fut) => {
                match res {
                    Ok(Ok(ws)) => ws,
                    Ok(Err(err)) => return Err(err),
                    Err(_) => return Err(TransportError::WebSocketConnect {
                        reason: SmolStr::new_static("websocket connect timed out"),
                        is_timeout: true,
                    }),
                }
            }
        };

        Ok(WsStream {
            inner: socket,
            route,
            write_timeout,
            write_poisoned: false,
            permit,
        })
    }
}

async fn upgrade_websocket(
    mut url: Url,
    client: Client,
    headers: HeaderMap,
    options: Options,
) -> Result<HttpWebSocket, TransportError> {
    let host = url
        .host_str()
        .ok_or_else(|| TransportError::WebSocketConnect {
            reason: SmolStr::new_static("websocket url missing host"),
            is_timeout: false,
        })?;
    let host_header = if let Some(port) = url.port() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    };

    match url.scheme() {
        "ws" => {
            let _ = url.set_scheme("http");
        }
        "wss" => {
            let _ = url.set_scheme("https");
        }
        _ => {}
    }

    let mut raw_key = [0u8; 16];
    rand::rng().fill_bytes(&mut raw_key);
    let key = STANDARD.encode(raw_key);
    let expected_accept = compute_ws_accept(&key);

    let req = client
        .get(url.as_str())
        .headers(headers)
        .header(HOST, host_header.as_str())
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "upgrade")
        .header(SEC_WEBSOCKET_KEY, key.as_str())
        .header(SEC_WEBSOCKET_VERSION, "13")
        .header(SEC_WEBSOCKET_EXTENSIONS, "permessage-deflate");

    let response = req.send().await.map_err(|err| {
        let is_timeout = err.is_timeout();
        TransportError::WebSocketConnect {
            reason: format_reqwest_error(err),
            is_timeout,
        }
    })?;

    verify_upgrade_response(&response, &expected_accept)?;

    let negotiated_ext = response
        .headers()
        .get(SEC_WEBSOCKET_EXTENSIONS)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let upgraded = response
        .upgrade()
        .await
        .map_err(|err| TransportError::WebSocketConnect {
            reason: format_reqwest_error(err),
            is_timeout: false,
        })?;

    WebSocket::from_stream_with_extensions(
        HttpStream::from(upgraded),
        Role::Client,
        negotiated_ext.as_deref(),
        options,
    )
    .map_err(|err| TransportError::WebSocketConnect {
        reason: SmolStr::new(err.to_string()),
        is_timeout: false,
    })
}

fn compute_ws_accept(key: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(WS_ACCEPT_GUID);
    STANDARD.encode(hasher.finalize())
}

fn verify_upgrade_response(
    response: &reqwest::Response,
    expected_accept: &str,
) -> Result<(), TransportError> {
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(TransportError::WebSocketConnect {
            reason: SmolStr::new(format!(
                "websocket upgrade failed with status {}",
                response.status().as_u16()
            )),
            is_timeout: false,
        });
    }
    let headers = response.headers();
    let upgrade_ok = headers
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"));
    if !upgrade_ok {
        return Err(TransportError::WebSocketConnect {
            reason: SmolStr::new_static("websocket upgrade missing valid Upgrade header"),
            is_timeout: false,
        });
    }
    let connection_ok = headers
        .get(CONNECTION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
        });
    if !connection_ok {
        return Err(TransportError::WebSocketConnect {
            reason: SmolStr::new_static("websocket upgrade missing valid Connection header"),
            is_timeout: false,
        });
    }
    let accept_ok = headers
        .get(SEC_WEBSOCKET_ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == expected_accept);
    if !accept_ok {
        return Err(TransportError::WebSocketConnect {
            reason: SmolStr::new_static("websocket upgrade invalid Sec-WebSocket-Accept header"),
            is_timeout: false,
        });
    }
    Ok(())
}

pub(crate) fn validate_ws_scheme(url: &Url, allow_plaintext: bool) -> Result<(), TransportError> {
    match url.scheme() {
        "wss" => Ok(()),
        "ws" if allow_plaintext => Ok(()),
        other => Err(TransportError::InvalidWebSocketScheme {
            scheme: SmolStr::new(other),
        }),
    }
}

#[cfg(test)]
pub(crate) fn build_ws_client(
    policy: &TransportPolicy,
    proxy: &ResolvedProxy,
) -> Result<Client, TransportError> {
    let tls = build_tls_config(policy, &[b"http/1.1"])?;
    build_ws_client_with_tls(policy, proxy, WS_CONNECT_TIMEOUT, &tls)
}

fn build_ws_client_with_tls(
    policy: &TransportPolicy,
    proxy: &ResolvedProxy,
    connect_timeout: Duration,
    tls_config: &Arc<rustls::ClientConfig>,
) -> Result<Client, TransportError> {
    validate_user_agent(policy.user_agent.as_str())?;
    let mut builder = Client::builder()
        .tls_backend_preconfigured((**tls_config).clone())
        .http1_only()
        .tcp_nodelay(true)
        .connect_timeout(connect_timeout)
        .pool_max_idle_per_host(WS_POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(Some(WS_POOL_IDLE_TIMEOUT))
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WsCloseFrame {
    pub code: u16,
    pub reason: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WsMessage {
    Text(Utf8Bytes),
    Binary(Bytes),
    Ping(Bytes),
    Pong(Bytes),
    Close(Option<WsCloseFrame>),
}

pub struct WsStream {
    inner: HttpWebSocket,
    route: ResolvedRoute,
    write_timeout: Duration,
    write_poisoned: bool,
    permit: TransportPermit,
}

impl WsStream {
    pub fn route(&self) -> &ResolvedRoute {
        &self.route
    }

    pub async fn send_text(
        &mut self,
        text: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        self.send_frame(Frame::text(text.into()), cancel).await
    }

    pub async fn send_binary(
        &mut self,
        data: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        self.send_frame(Frame::binary(data.into()), cancel).await
    }

    pub async fn send_ping(
        &mut self,
        payload: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        let bytes = payload.into();
        if bytes.len() > WS_MAX_CONTROL_PAYLOAD_BYTES {
            return Err(TransportError::WebSocketIo {
                reason: SmolStr::new_static("websocket ping payload exceeds 125 bytes"),
                is_timeout: false,
            });
        }
        self.send_frame(Frame::ping(bytes), cancel).await
    }

    pub async fn send_pong(
        &mut self,
        payload: impl Into<Bytes>,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        let bytes = payload.into();
        if bytes.len() > WS_MAX_CONTROL_PAYLOAD_BYTES {
            return Err(TransportError::WebSocketIo {
                reason: SmolStr::new_static("websocket pong payload exceeds 125 bytes"),
                is_timeout: false,
            });
        }
        self.send_frame(Frame::pong(bytes), cancel).await
    }

    async fn send_frame(
        &mut self,
        frame: Frame,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        if self.write_poisoned {
            return Err(TransportError::WebSocketIo {
                reason: SmolStr::new_static("websocket stream write poisoned"),
                is_timeout: false,
            });
        }
        let hub_token = self.permit.cancel_token();
        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        if hub_token.is_cancelled() {
            return Err(TransportError::Closed);
        }
        let res = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(TransportError::Cancelled),
            _ = hub_token.cancelled() => Err(TransportError::Closed),
            res = tokio::time::timeout(self.write_timeout, self.inner.send(frame)) => {
                match res {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(err)) => Err(TransportError::WebSocketIo {
                        reason: SmolStr::new(err.to_string()),
                        is_timeout: false,
                    }),
                    Err(_) => Err(TransportError::WebSocketIo {
                        reason: SmolStr::new_static("websocket write timed out"),
                        is_timeout: true,
                    }),
                }
            }
        };
        if res.is_err() {
            self.write_poisoned = true;
        }
        res
    }

    pub async fn recv(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<WsMessage>, TransportError> {
        let hub_token = self.permit.cancel_token();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(TransportError::Cancelled),
            _ = hub_token.cancelled() => Err(TransportError::Closed),
            next = self.inner.next_frame() => {
                match next {
                    Ok(frame) => decode_frame(frame.opcode(), frame.into_payload()).map(Some),
                    Err(WebSocketError::ConnectionClosed) => Ok(None),
                    Err(err) => Err(TransportError::WebSocketIo {
                        reason: SmolStr::new(err.to_string()),
                        is_timeout: false,
                    }),
                }
            }
        }
    }

    pub async fn close(mut self) {
        if self.write_poisoned {
            return;
        }
        let _ = tokio::time::timeout(WS_CLOSE_TIMEOUT, async {
            let _ = self.inner.send(Frame::close(CloseCode::Normal, [])).await;
            let _ = self.inner.close().await;
        })
        .await;
    }
}

pub fn decode_frame(opcode: OpCode, payload: Bytes) -> Result<WsMessage, TransportError> {
    match opcode {
        OpCode::Text => {
            let text =
                Utf8Bytes::try_from_bytes(payload).map_err(|_| TransportError::WebSocketIo {
                    reason: SmolStr::new_static("invalid utf-8 text frame"),
                    is_timeout: false,
                })?;
            Ok(WsMessage::Text(text))
        }
        OpCode::Binary => Ok(WsMessage::Binary(payload)),
        OpCode::Ping => Ok(WsMessage::Ping(payload)),
        OpCode::Pong => Ok(WsMessage::Pong(payload)),
        OpCode::Close => {
            if payload.is_empty() {
                Ok(WsMessage::Close(None))
            } else if payload.len() >= 2 {
                let code = u16::from_be_bytes([payload[0], payload[1]]);
                let reason = std::str::from_utf8(&payload[2..]).map_err(|_| {
                    TransportError::WebSocketIo {
                        reason: SmolStr::new_static("invalid utf-8 close reason"),
                        is_timeout: false,
                    }
                })?;
                Ok(WsMessage::Close(Some(WsCloseFrame {
                    code,
                    reason: SmolStr::new(reason),
                })))
            } else {
                Err(TransportError::WebSocketIo {
                    reason: SmolStr::new_static("invalid close frame length"),
                    is_timeout: false,
                })
            }
        }
        OpCode::Continuation => Err(TransportError::WebSocketIo {
            reason: SmolStr::new_static("unexpected continuation frame"),
            is_timeout: false,
        }),
    }
}
