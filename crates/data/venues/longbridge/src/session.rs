use std::{
    collections::HashMap,
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ahash::AHashMap;
use bytes::Bytes;
use config::schema::LongbridgeRegion;
use data_core::{
    stream::StreamCloseReason,
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use longbridge_proto::{
    control::{AuthRequest, AuthResponse, Command as ControlCommand, Heartbeat},
    quote::{
        Command as QuoteCommand, RateLimit, SubscribeRequest, UnsubscribeRequest,
        UserQuoteProfileRequest, UserQuoteProfileResponse,
    },
};
use market_model::error::MarketError;
use market_runtime::{adapter::VenueContext, ws_pool::WsConnectionPool};
use parking_lot::Mutex;
use prost::Message;
use smallvec::SmallVec;
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    hub::TransportHub,
    proxy::router::{ProxyRouter, ResolvedRoute, RouteCheck, RouteKey},
    rtt::{WsRttAction, WsRttConfig, WsRttProber},
    ws::{WsMessage, WsStream},
};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    auth::fetch_socket_token,
    credentials::load_credentials,
    endpoints::{LongbridgeEndpoints, longbridge_route_key, map_transport_error},
    protocol::{
        DEFAULT_FRAME_TIMEOUT_MS, DecodedFrame, MAX_BODY_BYTES, decode_frame_bytes,
        decode_frame_bytes_into, encode_proto_request, encode_request, map_proto_error,
        peek_proto_symbol,
    },
};

const PUSH_CHANNEL_CAPACITY: usize = 256;
const NATURAL_CLOSE_SENTINEL: u8 = u8::MAX;
const NS_PER_SEC: u64 = 1_000_000_000;
pub(crate) const LONGBRIDGE_METRIC_ID: &str = "longbridge:us";

const CLOSE_REASONS: [StreamCloseReason; 9] = [
    StreamCloseReason::Completed,
    StreamCloseReason::Cancelled,
    StreamCloseReason::Disconnected,
    StreamCloseReason::Authentication,
    StreamCloseReason::EntitlementRequired,
    StreamCloseReason::RouteChanged,
    StreamCloseReason::ResyncFailed,
    StreamCloseReason::Protocol,
    StreamCloseReason::ServiceClosed,
];

pub(crate) fn decode_close_reason(raw: u8) -> StreamCloseReason {
    if raw == NATURAL_CLOSE_SENTINEL {
        return StreamCloseReason::Disconnected;
    }
    CLOSE_REASONS
        .get(raw as usize)
        .copied()
        .unwrap_or(StreamCloseReason::Disconnected)
}

pub(crate) fn encode_timeout_ms(timeout: Duration) -> u16 {
    u16::try_from(timeout.as_millis())
        .unwrap_or(u16::MAX)
        .max(1)
}

#[derive(Clone, Copy)]
struct GcraBucket {
    emission_interval_ns: NonZeroU64,
    burst_allowance_ns: u64,
    tat_ns: u64,
}

impl GcraBucket {
    fn new(limit_per_sec: u32, burst: u32) -> Self {
        let interval = (NS_PER_SEC / u64::from(limit_per_sec)).max(1);
        let burst_extra = u64::from(burst.saturating_sub(1));
        Self {
            emission_interval_ns: NonZeroU64::new(interval).expect("interval >= 1"),
            burst_allowance_ns: interval.saturating_mul(burst_extra),
            tat_ns: 0,
        }
    }

    fn reserve(&mut self, now_ns: u64) -> Duration {
        let allow_at = self.tat_ns.saturating_sub(self.burst_allowance_ns);
        let wait_ns = allow_at.saturating_sub(now_ns);
        let interval = self.emission_interval_ns.get();
        self.tat_ns = self.tat_ns.max(now_ns).saturating_add(interval);
        Duration::from_nanos(wait_ns)
    }

    fn refund(&mut self) {
        self.tat_ns = self.tat_ns.saturating_sub(self.emission_interval_ns.get());
    }
}

struct GcraRefundGuard<'a> {
    buckets: &'a Mutex<Box<[Option<GcraBucket>; 256]>>,
    cmd: u8,
    armed: bool,
}

impl Drop for GcraRefundGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self.buckets.lock();
            if let Some(bucket) = guard[usize::from(self.cmd)].as_mut() {
                bucket.refund();
            }
        }
    }
}

pub(crate) struct CommandRateLimiter {
    origin: Instant,
    buckets: Mutex<Box<[Option<GcraBucket>; 256]>>,
}

impl CommandRateLimiter {
    pub(crate) fn from_profile(limits: &[RateLimit]) -> Self {
        let mut table: Box<[Option<GcraBucket>; 256]> = Box::new([None; 256]);
        for rl in limits {
            if let Ok(cmd) = u8::try_from(rl.command)
                && cmd > 0
                && let Ok(limit) = u32::try_from(rl.limit)
                && limit > 0
            {
                let burst = u32::try_from(rl.burst)
                    .ok()
                    .filter(|&b| b > 0)
                    .unwrap_or(limit);
                table[usize::from(cmd)] = Some(GcraBucket::new(limit, burst));
            }
        }
        Self {
            origin: Instant::now(),
            buckets: Mutex::new(table),
        }
    }

    fn elapsed_ns(&self, now: Instant) -> u64 {
        u64::try_from(now.saturating_duration_since(self.origin).as_nanos()).unwrap_or(u64::MAX)
    }

    pub(crate) async fn acquire(
        &self,
        cmd: u8,
        cancel: &CancellationToken,
    ) -> Result<(), MarketError> {
        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let wait = {
            let mut guard = self.buckets.lock();
            match guard[usize::from(cmd)].as_mut() {
                Some(bucket) => bucket.reserve(self.elapsed_ns(Instant::now())),
                None => Duration::ZERO,
            }
        };
        if !wait.is_zero() {
            let mut refund = GcraRefundGuard {
                buckets: &self.buckets,
                cmd,
                armed: true,
            };
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                _ = tokio::time::sleep(wait) => {
                    refund.armed = false;
                }
            }
        }
        Ok(())
    }
}

pub(crate) struct UserQuoteProfile {
    pub subscribe_limit: usize,
    pub history_candlestick_limit: usize,
    pub rate_limiter: CommandRateLimiter,
}

impl UserQuoteProfile {
    pub(crate) fn from_proto(
        resp: UserQuoteProfileResponse,
        now_secs: i64,
    ) -> Result<Self, MarketError> {
        let us = resp
            .quote_level_detail
            .as_ref()
            .and_then(|detail| detail.by_market_code.get("US"))
            .ok_or(MarketError::Protocol {
                reason: SmolStr::new_static("missing US market quote package"),
            })?;
        let has_active = us
            .packages
            .iter()
            .any(|pkg| pkg.end == 0 || pkg.end >= now_secs);
        if !has_active {
            let trimmed = us.warning_msg.trim();
            let reason = if trimmed.is_empty() {
                SmolStr::new_static("no active US market quote package")
            } else {
                SmolStr::new(trimmed)
            };
            return Err(MarketError::Protocol { reason });
        }
        Ok(Self {
            subscribe_limit: usize::try_from(resp.subscribe_limit.max(0)).expect("non-negative"),
            history_candlestick_limit: usize::try_from(resp.history_candlestick_limit.max(0))
                .expect("non-negative"),
            rate_limiter: CommandRateLimiter::from_profile(&resp.rate_limit),
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PushDelivery {
    Frame(u8, Bytes),
    Gap,
}

pub(crate) struct PushReceiver {
    rx: mpsc::Receiver<(u8, Bytes)>,
    gap_rx: watch::Receiver<u64>,
    gap_closed: bool,
}

impl PushReceiver {
    pub(crate) async fn recv(&mut self) -> Option<PushDelivery> {
        tokio::select! {
            biased;
            changed = self.gap_rx.changed(), if !self.gap_closed => {
                match changed {
                    Ok(()) => {
                        let _ = self.gap_rx.borrow_and_update();
                        Some(PushDelivery::Gap)
                    }
                    Err(_) => {
                        self.gap_closed = true;
                        self.rx
                            .recv()
                            .await
                            .map(|(cmd, body)| PushDelivery::Frame(cmd, body))
                    }
                }
            }
            item = self.rx.recv() => item.map(|(cmd, body)| PushDelivery::Frame(cmd, body)),
        }
    }
}

enum SubscribeWaitOutcome {
    Ready,
    Retry,
    Failed(MarketError),
}

enum ClaimOutcome {
    AlreadySubscribed,
    Lead,
    Wait(oneshot::Receiver<SubscribeWaitOutcome>),
}

struct RegisterPushPlan {
    to_subscribe: Vec<i32>,
    wait_for: Vec<(i32, oneshot::Receiver<SubscribeWaitOutcome>)>,
}

enum TopicState {
    Subscribing {
        count: usize,
        leader_id: u64,
        waiters: Vec<oneshot::Sender<SubscribeWaitOutcome>>,
    },
    Subscribed {
        count: usize,
    },
}

struct PushSubscription {
    symbol_upper: SmolStr,
    sub_types: SmallVec<[i32; 2]>,
    push_cmds: SmallVec<[u8; 2]>,
    tx: mpsc::Sender<(u8, Bytes)>,
    gap_tx: watch::Sender<u64>,
}

enum SessionCmd {
    Rpc {
        req_id: u32,
        frame: Bytes,
        reply: oneshot::Sender<Result<Bytes, MarketError>>,
    },
    CancelRpc {
        req_id: u32,
    },
    RegisterPush {
        id: u64,
        symbol_upper: SmolStr,
        sub_types: Vec<i32>,
        push_cmds: Vec<u8>,
        tx: mpsc::Sender<(u8, Bytes)>,
        gap_tx: watch::Sender<u64>,
        reply: oneshot::Sender<Result<RegisterPushPlan, MarketError>>,
    },
    FinishSubscribe {
        id: u64,
        symbol_upper: SmolStr,
        sub_types: Vec<i32>,
        result: Result<(), MarketError>,
    },
    ClaimSubscribe {
        id: u64,
        symbol_upper: SmolStr,
        sub_type: i32,
        reply: oneshot::Sender<ClaimOutcome>,
    },
    UnregisterPush {
        id: u64,
    },
}

pub(crate) struct PushSubGuard {
    id: u64,
    cmd_tx: mpsc::UnboundedSender<SessionCmd>,
}

impl Drop for PushSubGuard {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(SessionCmd::UnregisterPush { id: self.id });
    }
}

struct RpcCancelGuard<'a> {
    req_id: u32,
    cmd_tx: &'a mpsc::UnboundedSender<SessionCmd>,
    armed: bool,
}

impl Drop for RpcCancelGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.cmd_tx.send(SessionCmd::CancelRpc {
                req_id: self.req_id,
            });
        }
    }
}

struct LeaderFinishGuard<'a> {
    id: u64,
    symbol_upper: SmolStr,
    sub_types: Vec<i32>,
    cmd_tx: &'a mpsc::UnboundedSender<SessionCmd>,
    armed: bool,
}

impl Drop for LeaderFinishGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.cmd_tx.send(SessionCmd::FinishSubscribe {
                id: self.id,
                symbol_upper: self.symbol_upper.clone(),
                sub_types: std::mem::take(&mut self.sub_types),
                result: Err(MarketError::Cancelled),
            });
        }
    }
}

pub(crate) struct QuoteSession {
    route_key: RouteKey,
    ws_url: Url,
    active_route: Mutex<ResolvedRoute>,
    region: LongbridgeRegion,
    credentials_generation: u64,
    close_reason: Arc<AtomicU8>,
    metric_gate: Arc<Mutex<bool>>,
    rpc_timeout: Duration,
    profile: UserQuoteProfile,
    cmd_tx: mpsc::UnboundedSender<SessionCmd>,
    cancel: CancellationToken,
    next_req_id: Arc<AtomicU32>,
    next_sub_id: AtomicU64,
}

impl QuoteSession {
    pub(crate) async fn connect(
        ctx: &VenueContext,
        endpoints: &LongbridgeEndpoints,
        credentials_generation: u64,
        region: LongbridgeRegion,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, MarketError> {
        Self::connect_with_rtt(
            ctx,
            endpoints,
            credentials_generation,
            region,
            WsRttConfig::market_default(),
            cancel,
        )
        .await
    }

    pub(crate) async fn connect_with_rtt(
        ctx: &VenueContext,
        endpoints: &LongbridgeEndpoints,
        credentials_generation: u64,
        region: LongbridgeRegion,
        rtt_config: WsRttConfig,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, MarketError> {
        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let creds = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            res = load_credentials(ctx.secrets.as_ref()) => res?,
        };
        let token = fetch_socket_token(ctx, endpoints, &creds, cancel).await?;
        let route_key = longbridge_route_key();
        let ws_url = endpoints.quote_ws_url()?;
        let probe_url = ws_url.clone();
        let headers = creds.base_headers();

        let mut stream = ctx
            .transport
            .ws_pool()
            .connect(
                ctx.transport.router(),
                ctx.transport.lifecycle(),
                &route_key,
                ws_url.clone(),
                headers,
                cancel,
            )
            .await
            .map_err(map_transport_error)?;
        let active_route = stream.route().clone();
        let route_generation = active_route.route_generation;

        let mut metadata = HashMap::with_capacity(1);
        metadata.insert("need_over_night_quote".to_owned(), "true".to_owned());
        let mut auth_req = AuthRequest {
            token: token.otp.as_str().to_owned(),
            metadata,
        };
        let mut auth_encoded = Zeroizing::new(Vec::with_capacity(auth_req.encoded_len()));
        auth_req
            .encode(&mut *auth_encoded)
            .expect("Vec has unlimited capacity");
        auth_req.token.zeroize();
        let auth_bytes = handshake_rpc(
            &mut stream,
            ControlCommand::CmdAuth as u8,
            1,
            &auth_encoded,
            endpoints.rpc_timeout,
            cancel,
        )
        .await?;
        drop(auth_encoded);

        let auth_resp = AuthResponse::decode(auth_bytes).map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid longbridge auth response"),
        })?;
        if auth_resp.limit > 0 && auth_resp.online > auth_resp.limit {
            stream.close().await;
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("longbridge session connection limit exceeded"),
            });
        }

        let profile_req = UserQuoteProfileRequest {
            language: "en".to_owned(),
        };
        let profile_bytes = handshake_rpc_proto(
            &mut stream,
            QuoteCommand::QueryUserQuoteProfile as u8,
            2,
            &profile_req,
            endpoints.rpc_timeout,
            cancel,
        )
        .await?;
        let profile_resp =
            UserQuoteProfileResponse::decode(profile_bytes).map_err(|_| MarketError::Protocol {
                reason: SmolStr::new_static("invalid longbridge user quote profile"),
            })?;
        let profile =
            UserQuoteProfile::from_proto(profile_resp, jiff::Timestamp::now().as_second())?;

        if cancel.is_cancelled() {
            stream.close().await;
            return Err(MarketError::Cancelled);
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let session_cancel = ctx.transport.lifecycle().token().child_token();
        let next_req_id = Arc::new(AtomicU32::new(3));
        let close_reason = Arc::new(AtomicU8::new(NATURAL_CLOSE_SENTINEL));
        let metric_gate = Arc::new(Mutex::new(false));
        let prober_seed = (credentials_generation ^ route_generation.rotate_left(17))
            ^ (jiff::Timestamp::now().as_nanosecond() as u64).max(1);

        let actor_cfg = ActorConfig {
            runtime: ctx.runtime.clone(),
            transport: Arc::clone(&ctx.transport),
            route_key: route_key.clone(),
            probe_url,
            rtt_config,
            prober_seed,
            heartbeat_interval: endpoints.heartbeat_interval,
            liveness_timeout: endpoints.liveness_timeout,
            subscribe_limit: profile.subscribe_limit,
            next_req_id: Arc::clone(&next_req_id),
            ws_pool: Arc::clone(&ctx.ws_pool),
            close_reason: Arc::clone(&close_reason),
            metric_gate: Arc::clone(&metric_gate),
            cancel: session_cancel.clone(),
        };
        ctx.runtime.spawn(async move {
            run_session_actor(actor_cfg, stream, cmd_rx).await;
        });

        Ok(Arc::new(Self {
            route_key,
            ws_url,
            active_route: Mutex::new(active_route),
            region,
            credentials_generation,
            close_reason,
            metric_gate,
            rpc_timeout: endpoints.rpc_timeout,
            profile,
            cmd_tx,
            cancel: session_cancel,
            next_req_id,
            next_sub_id: AtomicU64::new(0),
        }))
    }

    pub(crate) fn check_route(&self, router: &ProxyRouter) -> RouteCheck {
        let mut active = self.active_route.lock();
        let check = router.check_route(&self.route_key, &self.ws_url, &active);
        if let RouteCheck::MetadataUpdated(next) = &check {
            *active = next.clone();
        }
        check
    }

    pub(crate) fn matches_credentials(&self, credentials_generation: u64) -> bool {
        self.credentials_generation == credentials_generation
    }

    pub(crate) fn matches_region(&self, region: LongbridgeRegion) -> bool {
        self.region == region
    }

    pub(crate) fn matches_venue_config(
        &self,
        region: LongbridgeRegion,
        credentials_generation: u64,
    ) -> bool {
        self.matches_region(region) && self.matches_credentials(credentials_generation)
    }

    pub(crate) fn matches(
        &self,
        router: &ProxyRouter,
        region: LongbridgeRegion,
        credentials_generation: u64,
    ) -> bool {
        !self.is_closed()
            && self.region == region
            && self.credentials_generation == credentials_generation
            && self.check_route(router) != RouteCheck::Changed
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.cancel.is_cancelled() || self.cmd_tx.is_closed()
    }

    pub(crate) fn close_with_reason(&self, reason: StreamCloseReason) {
        self.close_reason.store(reason as u8, Ordering::Release);
        self.cancel.cancel();
    }

    pub(crate) fn close_reason_handle(&self) -> Arc<AtomicU8> {
        Arc::clone(&self.close_reason)
    }

    pub(crate) fn close_external_with_reason(
        &self,
        ws_pool: &WsConnectionPool,
        reason: StreamCloseReason,
    ) {
        let mut gate = self.metric_gate.lock();
        *gate = true;
        self.close_with_reason(reason);
        ws_pool.remove_external_metric(LONGBRIDGE_METRIC_ID);
    }

    pub(crate) fn close_external(&self, ws_pool: Option<&WsConnectionPool>) {
        let mut gate = self.metric_gate.lock();
        *gate = true;
        self.close();
        if let Some(pool) = ws_pool {
            pool.remove_external_metric(LONGBRIDGE_METRIC_ID);
        }
    }

    pub(crate) fn close(&self) {
        self.cancel.cancel();
    }

    pub(crate) fn history_candlestick_limit(&self) -> usize {
        self.profile.history_candlestick_limit
    }

    pub(crate) fn encode_rpc_proto<M: Message>(
        &self,
        cmd: u8,
        msg: &M,
    ) -> Result<(u32, Bytes), MarketError> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let timeout_ms = encode_timeout_ms(self.rpc_timeout);
        let frame = encode_proto_request(cmd, req_id, timeout_ms, msg)?;
        Ok((req_id, frame))
    }

    pub(crate) async fn execute_encoded_rpc(
        &self,
        cmd: u8,
        req_id: u32,
        frame: Bytes,
        cancel: &CancellationToken,
    ) -> Result<Bytes, MarketError> {
        self.profile.rate_limiter.acquire(cmd, cancel).await?;
        self.send_rpc_frame(req_id, frame, cancel).await
    }

    pub(crate) async fn rpc_proto<M: Message>(
        &self,
        cmd: u8,
        msg: &M,
        cancel: &CancellationToken,
    ) -> Result<Bytes, MarketError> {
        self.profile.rate_limiter.acquire(cmd, cancel).await?;
        let (req_id, frame) = self.encode_rpc_proto(cmd, msg)?;
        self.send_rpc_frame(req_id, frame, cancel).await
    }

    async fn send_rpc_frame(
        &self,
        req_id: u32,
        frame: Bytes,
        cancel: &CancellationToken,
    ) -> Result<Bytes, MarketError> {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(SessionCmd::Rpc {
                req_id,
                frame,
                reply: tx,
            })
            .is_err()
        {
            return Err(MarketError::ServiceClosed);
        }

        let mut guard = RpcCancelGuard {
            req_id,
            cmd_tx: &self.cmd_tx,
            armed: true,
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(MarketError::Cancelled),
            _ = tokio::time::sleep(self.rpc_timeout) => Err(MarketError::Timeout),
            res = rx => {
                guard.armed = false;
                res.unwrap_or(Err(MarketError::ServiceClosed))
            }
        }
    }

    async fn lead_subscribe(
        &self,
        id: u64,
        symbol_upper: &SmolStr,
        sub_types: Vec<i32>,
        cancel: &CancellationToken,
    ) -> Result<(), MarketError> {
        let mut finish_guard = LeaderFinishGuard {
            id,
            symbol_upper: symbol_upper.clone(),
            sub_types: sub_types.clone(),
            cmd_tx: &self.cmd_tx,
            armed: true,
        };
        let req = SubscribeRequest {
            symbol: vec![symbol_upper.to_string()],
            sub_type: sub_types,
            is_first_push: true,
        };
        let rpc_res = self
            .rpc_proto(QuoteCommand::Subscribe as u8, &req, cancel)
            .await;
        let finish_res = match &rpc_res {
            Ok(_) => Ok(()),
            Err(err) => Err(err.clone()),
        };
        finish_guard.armed = false;
        let _ = self.cmd_tx.send(SessionCmd::FinishSubscribe {
            id,
            symbol_upper: finish_guard.symbol_upper.clone(),
            sub_types: std::mem::take(&mut finish_guard.sub_types),
            result: finish_res,
        });
        rpc_res.map(|_| ())
    }

    pub(crate) async fn subscribe_push(
        &self,
        symbol: SmolStr,
        sub_types: Vec<i32>,
        push_cmds: Vec<u8>,
        cancel: &CancellationToken,
    ) -> Result<(PushReceiver, PushSubGuard), MarketError> {
        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let symbol_upper = normalize_upper_symbol(symbol);
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel(PUSH_CHANNEL_CAPACITY);
        let (gap_tx, gap_rx) = watch::channel(0u64);
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(SessionCmd::RegisterPush {
                id,
                symbol_upper: symbol_upper.clone(),
                sub_types,
                push_cmds,
                tx,
                gap_tx,
                reply: reply_tx,
            })
            .is_err()
        {
            return Err(MarketError::ServiceClosed);
        }
        let plan = reply_rx.await.unwrap_or(Err(MarketError::ServiceClosed))?;
        let guard = PushSubGuard {
            id,
            cmd_tx: self.cmd_tx.clone(),
        };

        if !plan.to_subscribe.is_empty() {
            self.lead_subscribe(id, &symbol_upper, plan.to_subscribe, cancel)
                .await?;
        }

        for (st, mut wait_rx) in plan.wait_for {
            loop {
                let outcome = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                    res = &mut wait_rx => match res {
                        Ok(outcome) => outcome,
                        Err(_) => return Err(MarketError::ServiceClosed),
                    }
                };
                match outcome {
                    SubscribeWaitOutcome::Ready => break,
                    SubscribeWaitOutcome::Failed(err) => return Err(err),
                    SubscribeWaitOutcome::Retry => {
                        let (claim_tx, claim_rx) = oneshot::channel();
                        if self
                            .cmd_tx
                            .send(SessionCmd::ClaimSubscribe {
                                id,
                                symbol_upper: symbol_upper.clone(),
                                sub_type: st,
                                reply: claim_tx,
                            })
                            .is_err()
                        {
                            return Err(MarketError::ServiceClosed);
                        }
                        match claim_rx.await {
                            Ok(ClaimOutcome::AlreadySubscribed) => break,
                            Ok(ClaimOutcome::Lead) => {
                                self.lead_subscribe(id, &symbol_upper, vec![st], cancel)
                                    .await?;
                                break;
                            }
                            Ok(ClaimOutcome::Wait(next_rx)) => {
                                wait_rx = next_rx;
                            }
                            Err(_) => return Err(MarketError::ServiceClosed),
                        }
                    }
                }
            }
        }

        Ok((
            PushReceiver {
                rx,
                gap_rx,
                gap_closed: false,
            },
            guard,
        ))
    }
}

impl Drop for QuoteSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn normalize_upper_symbol(symbol: SmolStr) -> SmolStr {
    if symbol.bytes().all(|b| !b.is_ascii_lowercase()) {
        symbol
    } else {
        SmolStr::new(symbol.to_ascii_uppercase())
    }
}

pub(crate) async fn handshake_rpc(
    stream: &mut WsStream,
    cmd: u8,
    req_id: u32,
    body: &[u8],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Bytes, MarketError> {
    let timeout_ms = encode_timeout_ms(timeout);
    let frame = encode_request(cmd, req_id, timeout_ms, body)
        .expect("handshake request fits within frame limit");
    handshake_rpc_frame(stream, req_id, frame, timeout, cancel).await
}

async fn handshake_rpc_proto<M: Message>(
    stream: &mut WsStream,
    cmd: u8,
    req_id: u32,
    msg: &M,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Bytes, MarketError> {
    let timeout_ms = encode_timeout_ms(timeout);
    let frame = encode_proto_request(cmd, req_id, timeout_ms, msg)
        .expect("handshake request fits within frame limit");
    handshake_rpc_frame(stream, req_id, frame, timeout, cancel).await
}

async fn handshake_rpc_frame(
    stream: &mut WsStream,
    req_id: u32,
    frame: Bytes,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Bytes, MarketError> {
    stream
        .send_binary(frame, cancel)
        .await
        .map_err(map_transport_error)?;

    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => return Err(MarketError::Timeout),
            incoming = stream.recv(cancel) => {
                match incoming {
                    Ok(Some(WsMessage::Binary(raw))) => {
                        match decode_frame_bytes(raw)? {
                            DecodedFrame::Response {
                                cmd: resp_cmd,
                                req_id: resp_id,
                                status,
                                body,
                            } if resp_id == req_id => {
                                if status == 0 {
                                    return Ok(body);
                                }
                                return Err(map_proto_error(resp_cmd, status, &body));
                            }
                            DecodedFrame::Push { cmd, .. }
                                if cmd == ControlCommand::CmdClose as u8 =>
                            {
                                return Err(MarketError::Network {
                                    reason: SmolStr::new_static(
                                        "longbridge server closed session during handshake",
                                    ),
                                    retryable: true,
                                });
                            }
                            _ => {}
                        }
                    }
                    Ok(Some(WsMessage::Close(_))) | Ok(None) => {
                        return Err(MarketError::Network {
                            reason: SmolStr::new_static(
                                "longbridge websocket closed during handshake",
                            ),
                            retryable: true,
                        });
                    }
                    Ok(Some(_)) => {}
                    Err(err) => return Err(map_transport_error(err)),
                }
            }
        }
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct ActorConfig {
    runtime: Handle,
    transport: Arc<TransportHub>,
    route_key: RouteKey,
    probe_url: Url,
    rtt_config: WsRttConfig,
    prober_seed: u64,
    heartbeat_interval: Duration,
    liveness_timeout: Duration,
    subscribe_limit: usize,
    next_req_id: Arc<AtomicU32>,
    ws_pool: Arc<WsConnectionPool>,
    close_reason: Arc<AtomicU8>,
    metric_gate: Arc<Mutex<bool>>,
    cancel: CancellationToken,
}

fn upsert_metric_if_active(cfg: &ActorConfig, rtt_ms: Option<u32>) {
    let gate = cfg.metric_gate.lock();
    if !*gate && !cfg.cancel.is_cancelled() {
        cfg.ws_pool
            .upsert_external_metric(longbridge_ws_metric(rtt_ms));
    }
}

fn remove_metric_on_exit(cfg: &ActorConfig) {
    let mut gate = cfg.metric_gate.lock();
    if !*gate {
        *gate = true;
        cfg.ws_pool.remove_external_metric(LONGBRIDGE_METRIC_ID);
    }
}

fn longbridge_ws_metric(rtt_ms: Option<u32>) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(LONGBRIDGE_METRIC_ID),
        label: SmolStr::new_static("Longbridge"),
        short_label: SmolStr::new_static("LB"),
        scope: SmolStr::new_static("US"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms,
        updated_at: UnixMillis::now(),
    }
}

struct PushRegistry {
    subs: AHashMap<u64, PushSubscription>,
    routes: AHashMap<u8, AHashMap<SmolStr, SmallVec<[u64; 2]>>>,
    topics: AHashMap<(SmolStr, i32), TopicState>,
    symbol_refcounts: AHashMap<SmolStr, usize>,
}

impl PushRegistry {
    fn new() -> Self {
        Self {
            subs: AHashMap::new(),
            routes: AHashMap::new(),
            topics: AHashMap::new(),
            symbol_refcounts: AHashMap::new(),
        }
    }

    fn register(
        &mut self,
        subscribe_limit: usize,
        id: u64,
        symbol_upper: SmolStr,
        raw_sub_types: Vec<i32>,
        raw_push_cmds: Vec<u8>,
        tx: mpsc::Sender<(u8, Bytes)>,
        gap_tx: watch::Sender<u64>,
    ) -> Result<RegisterPushPlan, MarketError> {
        if subscribe_limit > 0
            && !self.symbol_refcounts.contains_key(symbol_upper.as_str())
            && self.symbol_refcounts.len() >= subscribe_limit
        {
            return Err(MarketError::RateLimited);
        }

        let mut unique_sub_types: SmallVec<[i32; 2]> = SmallVec::new();
        for st in raw_sub_types {
            if !unique_sub_types.contains(&st) {
                unique_sub_types.push(st);
            }
        }
        let mut unique_push_cmds: SmallVec<[u8; 2]> = SmallVec::new();
        for cmd in raw_push_cmds {
            if !unique_push_cmds.contains(&cmd) {
                unique_push_cmds.push(cmd);
            }
        }

        let mut to_subscribe = Vec::with_capacity(unique_sub_types.len());
        let mut wait_for = Vec::new();
        for &st in &unique_sub_types {
            let key = (symbol_upper.clone(), st);
            match self.topics.get_mut(&key) {
                None => {
                    self.topics.insert(
                        key,
                        TopicState::Subscribing {
                            count: 1,
                            leader_id: id,
                            waiters: Vec::new(),
                        },
                    );
                    *self
                        .symbol_refcounts
                        .entry(symbol_upper.clone())
                        .or_insert(0) += 1;
                    to_subscribe.push(st);
                }
                Some(TopicState::Subscribing {
                    count,
                    leader_id,
                    waiters,
                }) => {
                    *count += 1;
                    if *leader_id == 0 {
                        *leader_id = id;
                        to_subscribe.push(st);
                    } else {
                        let (w_tx, w_rx) = oneshot::channel();
                        waiters.push(w_tx);
                        wait_for.push((st, w_rx));
                    }
                }
                Some(TopicState::Subscribed { count }) => {
                    *count += 1;
                }
            }
        }

        for &cmd in &unique_push_cmds {
            self.routes
                .entry(cmd)
                .or_default()
                .entry(symbol_upper.clone())
                .or_default()
                .push(id);
        }
        self.subs.insert(
            id,
            PushSubscription {
                symbol_upper,
                sub_types: unique_sub_types,
                push_cmds: unique_push_cmds,
                tx,
                gap_tx,
            },
        );
        Ok(RegisterPushPlan {
            to_subscribe,
            wait_for,
        })
    }

    fn finish_subscribe(
        &mut self,
        id: u64,
        symbol_upper: &SmolStr,
        sub_types: &[i32],
        result: &Result<(), MarketError>,
    ) {
        for &st in sub_types {
            let key = (symbol_upper.clone(), st);
            let Some(state) = self.topics.get_mut(&key) else {
                continue;
            };
            match state {
                TopicState::Subscribing {
                    count,
                    leader_id,
                    waiters,
                } if *leader_id == id => {
                    let drained = std::mem::take(waiters);
                    match result {
                        Ok(()) => {
                            let c = *count;
                            *state = TopicState::Subscribed { count: c };
                            for tx in drained {
                                let _ = tx.send(SubscribeWaitOutcome::Ready);
                            }
                        }
                        Err(MarketError::Cancelled) => {
                            *leader_id = 0;
                            for tx in drained {
                                let _ = tx.send(SubscribeWaitOutcome::Retry);
                            }
                        }
                        Err(err) => {
                            *leader_id = 0;
                            for tx in drained {
                                let _ = tx.send(SubscribeWaitOutcome::Failed(err.clone()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn claim_subscribe(&mut self, id: u64, symbol_upper: &SmolStr, sub_type: i32) -> ClaimOutcome {
        let key = (symbol_upper.clone(), sub_type);
        match self.topics.get_mut(&key) {
            Some(TopicState::Subscribed { .. }) => ClaimOutcome::AlreadySubscribed,
            Some(TopicState::Subscribing {
                leader_id, waiters, ..
            }) => {
                if *leader_id == 0 {
                    *leader_id = id;
                    ClaimOutcome::Lead
                } else {
                    let (w_tx, w_rx) = oneshot::channel();
                    waiters.push(w_tx);
                    ClaimOutcome::Wait(w_rx)
                }
            }
            None => ClaimOutcome::AlreadySubscribed,
        }
    }

    fn unregister(&mut self, id: u64) -> Option<(SmolStr, Vec<i32>)> {
        let sub = self.subs.remove(&id)?;
        for &cmd in &sub.push_cmds {
            if let Some(by_symbol) = self.routes.get_mut(&cmd) {
                if let Some(ids) = by_symbol.get_mut(sub.symbol_upper.as_str()) {
                    if let Some(pos) = ids.iter().position(|&x| x == id) {
                        ids.swap_remove(pos);
                    }
                    if ids.is_empty() {
                        by_symbol.remove(sub.symbol_upper.as_str());
                    }
                }
                if by_symbol.is_empty() {
                    self.routes.remove(&cmd);
                }
            }
        }

        let mut to_unsub = Vec::with_capacity(sub.sub_types.len());
        for st in sub.sub_types {
            let key = (sub.symbol_upper.clone(), st);
            let remove_topic = match self.topics.get_mut(&key) {
                Some(TopicState::Subscribed { count }) => {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        to_unsub.push(st);
                        true
                    } else {
                        false
                    }
                }
                Some(TopicState::Subscribing { count, .. }) => {
                    *count = count.saturating_sub(1);
                    *count == 0
                }
                None => false,
            };
            if remove_topic {
                self.topics.remove(&key);
                if let Some(sym_count) = self.symbol_refcounts.get_mut(sub.symbol_upper.as_str()) {
                    *sym_count = sym_count.saturating_sub(1);
                    if *sym_count == 0 {
                        self.symbol_refcounts.remove(sub.symbol_upper.as_str());
                    }
                }
            }
        }
        if to_unsub.is_empty() {
            None
        } else {
            Some((sub.symbol_upper, to_unsub))
        }
    }

    fn dispatch(&self, cmd: u8, body: Bytes) {
        let Some(by_symbol) = self.routes.get(&cmd) else {
            return;
        };
        if let Some(sym) = peek_proto_symbol(&body) {
            if let Some(sub_ids) = lookup_symbol_targets(by_symbol, sym) {
                deliver_to_targets(cmd, body, &self.subs, sub_ids);
            }
            return;
        }
        for sub_ids in by_symbol.values() {
            deliver_to_targets(cmd, body.clone(), &self.subs, sub_ids);
        }
    }

    fn clear(&mut self) {
        self.subs.clear();
        self.routes.clear();
        self.topics.clear();
        self.symbol_refcounts.clear();
    }
}

fn lookup_symbol_targets<'a>(
    by_symbol: &'a AHashMap<SmolStr, SmallVec<[u64; 2]>>,
    sym: &str,
) -> Option<&'a [u64]> {
    if sym.bytes().all(|b| !b.is_ascii_lowercase()) {
        return by_symbol.get(sym).map(SmallVec::as_slice);
    }
    let mut stack = [0u8; 32];
    if sym.len() <= stack.len() {
        for (dst, &b) in stack.iter_mut().zip(sym.as_bytes()) {
            *dst = b.to_ascii_uppercase();
        }
        let upper = std::str::from_utf8(&stack[..sym.len()]).ok()?;
        by_symbol.get(upper).map(SmallVec::as_slice)
    } else {
        let upper = sym.to_ascii_uppercase();
        by_symbol.get(upper.as_str()).map(SmallVec::as_slice)
    }
}

fn deliver_to_targets(
    cmd: u8,
    mut body: Bytes,
    subs: &AHashMap<u64, PushSubscription>,
    sub_ids: &[u64],
) {
    let last_idx = sub_ids.len().saturating_sub(1);
    for (idx, sub_id) in sub_ids.iter().enumerate() {
        let Some(sub) = subs.get(sub_id) else {
            continue;
        };
        let payload = if idx == last_idx {
            std::mem::take(&mut body)
        } else {
            body.clone()
        };
        if let Err(mpsc::error::TrySendError::Full(_)) = sub.tx.try_send((cmd, payload)) {
            sub.gap_tx
                .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
        }
    }
}

async fn run_session_actor(
    cfg: ActorConfig,
    mut stream: WsStream,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCmd>,
) {
    if cfg.cancel.is_cancelled() {
        remove_metric_on_exit(&cfg);
        stream.close().await;
        return;
    }

    let conn_cancel = cfg.cancel.child_token();
    let _conn_guard = CancelOnDrop(conn_cancel.clone());
    let mut prober = WsRttProber::new(cfg.rtt_config, cfg.prober_seed, Instant::now());
    let (fallback_tx, mut fallback_rx) = mpsc::channel::<Result<u32, ()>>(1);

    let mut pending: AHashMap<u32, oneshot::Sender<Result<Bytes, MarketError>>> = AHashMap::new();
    let mut registry = PushRegistry::new();
    let mut inflate_buf: Vec<u8> = Vec::new();
    let mut hb_seq: i32 = 0;

    let hb_sleep = tokio::time::sleep_until(tokio::time::Instant::now() + cfg.heartbeat_interval);
    tokio::pin!(hb_sleep);
    let liveness_sleep =
        tokio::time::sleep_until(tokio::time::Instant::now() + cfg.liveness_timeout);
    tokio::pin!(liveness_sleep);
    let mut rtt_deadline = prober.next_deadline();
    let rtt_sleep = tokio::time::sleep_until(
        rtt_deadline
            .map(tokio::time::Instant::from_std)
            .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600)),
    );
    tokio::pin!(rtt_sleep);

    upsert_metric_if_active(&cfg, None);

    let close_err: MarketError = loop {
        let next_rtt = prober.next_deadline();
        if next_rtt != rtt_deadline {
            rtt_deadline = next_rtt;
            if let Some(deadline) = next_rtt {
                rtt_sleep
                    .as_mut()
                    .reset(tokio::time::Instant::from_std(deadline));
            }
        }

        tokio::select! {
            biased;
            _ = cfg.cancel.cancelled() => break MarketError::Cancelled,
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    SessionCmd::Rpc { req_id, frame, reply } => {
                        pending.insert(req_id, reply);
                        if let Err(err) = stream.send_binary(frame, &cfg.cancel).await {
                            let mapped = map_transport_error(err);
                            if let Some(tx) = pending.remove(&req_id) {
                                let _ = tx.send(Err(mapped.clone()));
                            }
                            break mapped;
                        }
                    }
                    SessionCmd::CancelRpc { req_id } => {
                        pending.remove(&req_id);
                    }
                    SessionCmd::RegisterPush {
                        id,
                        symbol_upper,
                        sub_types,
                        push_cmds,
                        tx,
                        gap_tx,
                        reply,
                    } => {
                        let res = registry.register(
                            cfg.subscribe_limit,
                            id,
                            symbol_upper,
                            sub_types,
                            push_cmds,
                            tx,
                            gap_tx,
                        );
                        let _ = reply.send(res);
                    }
                    SessionCmd::FinishSubscribe {
                        id,
                        symbol_upper,
                        sub_types,
                        result,
                    } => {
                        registry.finish_subscribe(id, &symbol_upper, &sub_types, &result);
                    }
                    SessionCmd::ClaimSubscribe {
                        id,
                        symbol_upper,
                        sub_type,
                        reply,
                    } => {
                        let outcome = registry.claim_subscribe(id, &symbol_upper, sub_type);
                        let _ = reply.send(outcome);
                    }
                    SessionCmd::UnregisterPush { id } => {
                        if let Some((symbol, to_unsub)) = registry.unregister(id) {
                            let req = UnsubscribeRequest {
                                symbol: vec![symbol.to_string()],
                                sub_type: to_unsub,
                                unsub_all: false,
                            };
                            let req_id = cfg.next_req_id.fetch_add(1, Ordering::Relaxed);
                            let frame = encode_proto_request(
                                QuoteCommand::Unsubscribe as u8,
                                req_id,
                                DEFAULT_FRAME_TIMEOUT_MS,
                                &req,
                            )
                            .expect("unsubscribe request fits within frame limit");
                            if let Err(err) = stream.send_binary(frame, &cfg.cancel).await {
                                break map_transport_error(err);
                            }
                        }
                    }
                }
            }
            Some(res) = fallback_rx.recv() => {
                let now = Instant::now();
                let update = match res {
                    Ok(ms) => prober.on_fallback_rtt(ms, now),
                    Err(()) => prober.on_fallback_failed(now),
                };
                if update.changed {
                    upsert_metric_if_active(&cfg, update.rtt_ms);
                }
            }
            _ = &mut hb_sleep => {
                hb_seq = hb_seq.wrapping_add(1);
                hb_sleep
                    .as_mut()
                    .reset(tokio::time::Instant::now() + cfg.heartbeat_interval);
                let hb = Heartbeat {
                    timestamp: jiff::Timestamp::now().as_second(),
                    heartbeat_id: Some(hb_seq),
                };
                let req_id = cfg.next_req_id.fetch_add(1, Ordering::Relaxed);
                let frame = encode_proto_request(
                    ControlCommand::CmdHeartbeat as u8,
                    req_id,
                    DEFAULT_FRAME_TIMEOUT_MS,
                    &hb,
                )
                .expect("heartbeat frame fits within frame limit");
                if let Err(err) = stream.send_binary(frame, &cfg.cancel).await {
                    break map_transport_error(err);
                }
            }
            _ = &mut liveness_sleep => {
                break MarketError::Timeout;
            }
            _ = &mut rtt_sleep, if rtt_deadline.is_some() => {
                let mut rtt_err: Option<MarketError> = None;
                loop {
                    let now = Instant::now();
                    let (action, update) = prober.poll_action(now);
                    if update.changed {
                        upsert_metric_if_active(&cfg, update.rtt_ms);
                    }
                    match action {
                        WsRttAction::None => break,
                        WsRttAction::SendPing(token) => {
                            if let Err(err) = stream
                                .send_ping(Bytes::copy_from_slice(&token), &cfg.cancel)
                                .await
                            {
                                rtt_err = Some(map_transport_error(err));
                                break;
                            }
                            prober.mark_ping_sent(token, Instant::now());
                        }
                        WsRttAction::TriggerFallbackProbe => {
                            let transport = Arc::clone(&cfg.transport);
                            let route_key = cfg.route_key.clone();
                            let url = cfg.probe_url.clone();
                            let probe_cancel = conn_cancel.clone();
                            let tx = fallback_tx.clone();
                            cfg.runtime.spawn(async move {
                                let res = transport
                                    .prober()
                                    .probe(&route_key, &url, &probe_cancel)
                                    .await
                                    .map(|sample| sample.rtt_ms)
                                    .map_err(|_| ());
                                let _ = tx.try_send(res);
                            });
                        }
                        WsRttAction::DeadConnection => {
                            rtt_err = Some(MarketError::Timeout);
                            break;
                        }
                    }
                }
                if let Some(err) = rtt_err {
                    break err;
                }
                rtt_deadline = prober.next_deadline();
                if let Some(deadline) = rtt_deadline {
                    rtt_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::from_std(deadline));
                }
            }
            incoming = stream.recv(&cfg.cancel) => {
                match incoming {
                    Ok(Some(WsMessage::Binary(raw))) => {
                        liveness_sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + cfg.liveness_timeout);
                        prober.on_non_pong_frame();
                        let decoded = match decode_frame_bytes_into(raw, &mut inflate_buf, MAX_BODY_BYTES) {
                            Ok(frame) => frame,
                            Err(err) => break err,
                        };
                        match decoded {
                            DecodedFrame::Response { cmd, req_id, status, body } => {
                                if let Some(reply) = pending.remove(&req_id) {
                                    let result = if status == 0 {
                                        Ok(body)
                                    } else {
                                        Err(map_proto_error(cmd, status, &body))
                                    };
                                    let _ = reply.send(result);
                                }
                            }
                            DecodedFrame::Push { cmd, body } => {
                                if cmd == ControlCommand::CmdClose as u8 {
                                    break MarketError::Network {
                                        reason: SmolStr::new_static(
                                            "longbridge server closed session",
                                        ),
                                        retryable: true,
                                    };
                                }
                                registry.dispatch(cmd, body);
                            }
                            DecodedFrame::Request { .. } => {}
                        }
                    }
                    Ok(Some(WsMessage::Ping(_))) | Ok(Some(WsMessage::Text(_))) => {
                        liveness_sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + cfg.liveness_timeout);
                        prober.on_non_pong_frame();
                    }
                    Ok(Some(WsMessage::Pong(payload))) => {
                        liveness_sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + cfg.liveness_timeout);
                        let update = prober.on_pong(&payload, Instant::now());
                        if update.changed {
                            upsert_metric_if_active(&cfg, update.rtt_ms);
                        }
                    }
                    Ok(Some(WsMessage::Close(_))) | Ok(None) | Err(_) => {
                        break MarketError::Network {
                            reason: SmolStr::new_static("longbridge websocket disconnected"),
                            retryable: true,
                        };
                    }
                }
            }
        }
    };

    if matches!(close_err, MarketError::Protocol { .. }) {
        let _ = cfg.close_reason.compare_exchange(
            NATURAL_CLOSE_SENTINEL,
            StreamCloseReason::Protocol as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
    cfg.cancel.cancel();
    remove_metric_on_exit(&cfg);
    for (_, reply) in pending.drain() {
        let _ = reply.send(Err(close_err.clone()));
    }
    registry.clear();
    stream.close().await;
}
