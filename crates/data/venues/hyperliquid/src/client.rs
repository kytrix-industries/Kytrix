use std::sync::Arc;

use bytes::Bytes;
use data_core::stream::{
    DataStream, StreamCloseReason, StreamEvent, StreamProducer, StreamState, data_stream_channel,
};
use futures::{StreamExt, stream::FuturesUnordered};
use http::{
    HeaderMap, HeaderValue, Method, StatusCode,
    header::{CONTENT_TYPE, RETRY_AFTER},
};
use market_model::{error::MarketError, venue::VenueId};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{
        KeepaliveSpec, WsConnKey, WsMessageFilter, WsSession, WsSubscribeOptions, WsSubscription,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
    proxy::router::RouteKey,
    ws::{Utf8Bytes, WsMessage},
};
use url::Url;

use crate::{
    config::{HyperliquidEndpoints, MAX_INFLIGHT_INFO_REQUESTS, RateLimitConfig},
    rate_limit::RateLimiter,
    wire::{HyperliquidInfoReq, WsSubMessage},
};

pub(crate) const ROUTE_KEY_HYPERLIQUID: &str = "venue:hyperliquid";
const PING_PAYLOAD: &str = r#"{"method":"ping"}"#;
const DEFAULT_STREAM_CAPACITY: usize = 256;

pub(crate) struct HyperliquidClient {
    endpoints: HyperliquidEndpoints,
    info_url: Option<Url>,
    json_headers: HeaderMap,
    limiter: RateLimiter,
    info_semaphore: Arc<Semaphore>,
}

impl HyperliquidClient {
    pub(crate) fn new(endpoints: HyperliquidEndpoints, rate_limit: RateLimitConfig) -> Self {
        let info_url = Url::parse(endpoints.info_url.as_str()).ok();
        let mut json_headers = HeaderMap::with_capacity(1);
        json_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        Self {
            endpoints,
            info_url,
            json_headers,
            limiter: RateLimiter::new(rate_limit),
            info_semaphore: Arc::new(Semaphore::new(MAX_INFLIGHT_INFO_REQUESTS)),
        }
    }

    pub(crate) fn endpoints(&self) -> &HyperliquidEndpoints {
        &self.endpoints
    }

    pub(crate) fn debit_returned_items(&self, item_count: usize) {
        self.limiter.debit_returned_items(item_count);
    }

    pub(crate) async fn post_info<Req: HyperliquidInfoReq, Resp: DeserializeOwned>(
        &self,
        ctx: &VenueContext,
        req: &Req,
        weight: u32,
        cancel: &CancellationToken,
    ) -> Result<Resp, MarketError> {
        let kind = req.info_kind();
        let dex = req.info_dex();
        let payload = serde_json::to_vec(req).map_err(|_| MarketError::InvalidRequest {
            reason: format_smolstr!("failed to serialize hyperliquid {kind} request"),
        })?;
        let raw = self
            .post_info_bytes(ctx, kind, dex, Bytes::from(payload), weight, cancel)
            .await?;
        decode_json_response(&raw, kind, dex)
    }

    pub(crate) async fn post_info_bytes(
        &self,
        ctx: &VenueContext,
        kind: &str,
        dex: Option<&str>,
        body: Bytes,
        weight: u32,
        cancel: &CancellationToken,
    ) -> Result<Bytes, MarketError> {
        let Some(url) = self.info_url.as_ref() else {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("invalid hyperliquid info url"),
            });
        };

        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let _permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            permit = self.info_semaphore.acquire() => {
                match permit {
                    Ok(guard) => guard,
                    Err(_) => return Err(MarketError::ServiceClosed),
                }
            }
        };

        let mut attempt = 0u32;
        loop {
            self.limiter.acquire(weight, cancel).await?;
            let request = HttpRequest {
                route_key: RouteKey::new_static(ROUTE_KEY_HYPERLIQUID),
                method: Method::POST,
                url: url.clone(),
                profile: HttpProfile::api(),
                headers: self.json_headers.clone(),
                body: Some(body.clone()),
            };
            let response = ctx
                .transport
                .http()
                .send(request, cancel)
                .await
                .map_err(map_transport_error)?;

            if response.status == StatusCode::TOO_MANY_REQUESTS {
                if attempt >= self.limiter.max_retries() {
                    return Err(MarketError::RateLimited);
                }
                let retry_after = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok());
                let delay = self.limiter.retry_delay(attempt, retry_after);
                self.limiter.penalize_for(delay);
                attempt += 1;
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                    _ = tokio::time::sleep(delay) => {}
                }
                continue;
            }

            if response.status.is_server_error() {
                return Err(MarketError::Network {
                    reason: format_http_status_reason(kind, dex, response.status),
                    retryable: true,
                });
            }

            if !response.status.is_success() {
                return Err(MarketError::Protocol {
                    reason: format_http_status_reason(kind, dex, response.status),
                });
            }

            return response
                .read_bytes_limited(HttpProfile::api().max_body_bytes, cancel)
                .await
                .map_err(map_transport_error);
        }
    }

    pub(crate) async fn ws_session(
        &self,
        ctx: &VenueContext,
    ) -> Result<Arc<WsSession>, MarketError> {
        let key = WsConnKey {
            venue: VenueId::Hyperliquid,
            scope: SmolStr::new_static("main"),
            url: self.endpoints.ws_url.clone(),
        };
        let keepalive = KeepaliveSpec::new(
            self.endpoints.heartbeat_interval,
            true,
            WsMessage::Text(Utf8Bytes::from_static(PING_PAYLOAD)),
        );
        let cancel = ctx.transport.lifecycle().token();
        ctx.ws_pool
            .get_or_connect(
                key,
                RouteKey::new_static(ROUTE_KEY_HYPERLIQUID),
                HeaderMap::new(),
                Some(keepalive),
                &cancel,
            )
            .await
    }

    pub(crate) async fn open_subscription(
        &self,
        ctx: &VenueContext,
        sub_json: String,
        unsub_json: String,
        filter: WsMessageFilter,
    ) -> Result<WsSubscription, MarketError> {
        let session = self.ws_session(ctx).await?;
        register_ws_sub(&session, sub_json, unsub_json, Some(filter))
    }

    pub(crate) async fn subscribe_ws<Sub, Out, State, OnText>(
        &self,
        ctx: &VenueContext,
        sub: Sub,
        filter: WsMessageFilter,
        state: State,
        on_gap: fn(&mut State),
        mut on_text: OnText,
    ) -> Result<DataStream<Out>, MarketError>
    where
        Sub: Serialize,
        Out: Send + 'static,
        State: Send + 'static,
        OnText: FnMut(&str, &mut State, &StreamProducer<Out>) + Send + 'static,
    {
        let (sub_json, unsub_json) = serialize_ws_sub_pair(&sub)?;
        let ws_sub = self
            .open_subscription(ctx, sub_json, unsub_json, filter)
            .await?;
        let (mut raw_stream, guard) = ws_sub.into_parts();
        let (producer, out_stream) = data_stream_channel(DEFAULT_STREAM_CAPACITY);
        let out_cancel = producer.cancel_token();

        ctx.runtime.spawn(async move {
            let _guard = guard;
            let mut local_state = state;
            loop {
                tokio::select! {
                    biased;
                    _ = out_cancel.cancelled() => {
                        producer.close(StreamCloseReason::Cancelled);
                        return;
                    }
                    incoming = raw_stream.recv() => match incoming {
                        Some(StreamEvent::GapDetected) => {
                            on_gap(&mut local_state);
                            producer.mark_gap();
                        }
                        Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                            producer.close(reason);
                            return;
                        }
                        Some(StreamEvent::Status(status)) => {
                            producer.set_state(status);
                        }
                        Some(StreamEvent::Item(WsMessage::Text(text))) => {
                            on_text(text.as_str(), &mut local_state, &producer);
                        }
                        Some(StreamEvent::Item(_)) => {}
                        None => {
                            producer.close(StreamCloseReason::Disconnected);
                            return;
                        }
                    }
                }
            }
        });

        Ok(out_stream)
    }

    pub(crate) async fn subscribe_ws_multi<Sub, Out, State, OnText>(
        &self,
        ctx: &VenueContext,
        entries: Vec<(Sub, WsMessageFilter, State)>,
        on_gap: fn(&mut State),
        mut on_text: OnText,
    ) -> Result<DataStream<Out>, MarketError>
    where
        Sub: Serialize,
        Out: Send + 'static,
        State: Send + 'static,
        OnText: FnMut(&str, &mut State, &StreamProducer<Out>) + Send + 'static,
    {
        let session = self.ws_session(ctx).await?;
        let mut guards = Vec::with_capacity(entries.len());
        let mut states = Vec::with_capacity(entries.len());
        let mut streams = Vec::with_capacity(entries.len());
        for (sub, filter, state) in entries {
            let (sub_json, unsub_json) = serialize_ws_sub_pair(&sub)?;
            let ws_sub = register_ws_sub(&session, sub_json, unsub_json, Some(filter))?;
            let (raw_stream, guard) = ws_sub.into_parts();
            streams.push(raw_stream);
            guards.push(guard);
            states.push(state);
        }

        let (producer, out_stream) = data_stream_channel(DEFAULT_STREAM_CAPACITY);
        let out_cancel = producer.cancel_token();

        ctx.runtime.spawn(async move {
            let _guards = guards;
            let mut states = states;
            let mut pending = FuturesUnordered::new();
            for (idx, stream) in streams.into_iter().enumerate() {
                pending.push(recv_child(idx, stream));
            }
            loop {
                let next_event = tokio::select! {
                    biased;
                    _ = out_cancel.cancelled() => {
                        producer.close(StreamCloseReason::Cancelled);
                        return;
                    }
                    ev = pending.next() => ev,
                };
                let Some((idx, stream, ev)) = next_event else {
                    producer.close(StreamCloseReason::Disconnected);
                    return;
                };
                match ev {
                    Some(StreamEvent::Item(WsMessage::Text(text))) => {
                        on_text(text.as_str(), &mut states[idx], &producer);
                        pending.push(recv_child(idx, stream));
                    }
                    Some(StreamEvent::Item(_)) => {
                        pending.push(recv_child(idx, stream));
                    }
                    Some(StreamEvent::GapDetected) => {
                        on_gap(&mut states[idx]);
                        producer.mark_gap();
                        pending.push(recv_child(idx, stream));
                    }
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        if pending.is_empty() {
                            producer.close(reason);
                            return;
                        }
                        on_gap(&mut states[idx]);
                        producer.mark_gap();
                    }
                    Some(StreamEvent::Status(status)) => {
                        producer.set_state(status);
                        pending.push(recv_child(idx, stream));
                    }
                    None => {
                        if pending.is_empty() {
                            producer.close(StreamCloseReason::Disconnected);
                            return;
                        }
                        on_gap(&mut states[idx]);
                        producer.mark_gap();
                    }
                }
            }
        });

        Ok(out_stream)
    }
}

async fn recv_child(
    idx: usize,
    mut stream: DataStream<WsMessage>,
) -> (usize, DataStream<WsMessage>, Option<StreamEvent<WsMessage>>) {
    let ev = stream.recv().await;
    (idx, stream, ev)
}

fn serialize_ws_sub_pair<Sub: Serialize>(sub: &Sub) -> Result<(String, String), MarketError> {
    let sub_json = serde_json::to_string(&WsSubMessage {
        method: "subscribe",
        subscription: sub,
    })
    .map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("failed to serialize hyperliquid subscribe message"),
    })?;
    let unsub_json = serde_json::to_string(&WsSubMessage {
        method: "unsubscribe",
        subscription: sub,
    })
    .map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("failed to serialize hyperliquid unsubscribe message"),
    })?;
    Ok((sub_json, unsub_json))
}

pub(crate) fn noop_gap<S>(_state: &mut S) {}

pub(crate) fn decode_json_response<Resp: DeserializeOwned>(
    raw: &[u8],
    kind: &str,
    dex: Option<&str>,
) -> Result<Resp, MarketError> {
    serde_json::from_slice(raw).map_err(|err| invalid_json_error(kind, dex, err))
}

#[cold]
#[inline(never)]
fn invalid_json_error(kind: &str, dex: Option<&str>, err: serde_json::Error) -> MarketError {
    let reason = match dex {
        Some(d) => format_smolstr!("hyperliquid {kind}({d}) decode: {err}"),
        None => format_smolstr!("hyperliquid {kind} decode: {err}"),
    };
    MarketError::Protocol { reason }
}

#[cold]
#[inline(never)]
fn format_http_status_reason(kind: &str, dex: Option<&str>, status: StatusCode) -> SmolStr {
    let code = status.as_u16();
    match dex {
        Some(d) => format_smolstr!("hyperliquid {kind}({d}) http {code}"),
        None => format_smolstr!("hyperliquid {kind} http {code}"),
    }
}

pub(crate) fn register_ws_sub(
    session: &WsSession,
    sub_json: String,
    unsub_json: String,
    filter: Option<WsMessageFilter>,
) -> Result<WsSubscription, MarketError> {
    let topic_key = SmolStr::new(&sub_json);
    let mut opts = WsSubscribeOptions::new(DEFAULT_STREAM_CAPACITY).with_topic(
        topic_key,
        WsMessage::Text(Utf8Bytes::from(sub_json)),
        Some(WsMessage::Text(Utf8Bytes::from(unsub_json))),
    );
    if let Some(f) = filter {
        opts = opts.with_filter(f);
    }
    session.subscribe_with_options(opts)
}

pub(crate) fn map_transport_error(err: TransportError) -> MarketError {
    if err.is_cancelled() {
        MarketError::Cancelled
    } else if err.is_timeout() {
        MarketError::Timeout
    } else {
        MarketError::Network {
            reason: SmolStr::new(err.to_string()),
            retryable: true,
        }
    }
}
