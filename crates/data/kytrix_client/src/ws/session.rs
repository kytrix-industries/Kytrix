use std::{sync::Arc, time::Duration};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use data_core::{
    download::BoxFuture,
    stream::{PushOutcome, StreamCloseReason, StreamProducer, StreamState},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use http::{HeaderMap, HeaderName, HeaderValue, header::AUTHORIZATION};
use kytrix_model::{
    domains::{
        CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexEvent,
        MarketIndicesCatalog, NewsEvent, WalletChain, WalletTransfer, XFeedEvent,
    },
    error::{KytrixError, MutationUnknown},
    ports::KytrixAuthService,
    session::{AuthSessionState, SessionEntitlements},
};
use rand::{Rng, RngExt};
use smallvec::SmallVec;
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::TransportHub,
    proxy::router::{ProxyRouterEvent, ResolvedRoute, RouteCheck},
    rtt::{WsRttAction, WsRttConfig, WsRttProber},
    ws::{WsMessage, WsStream},
};
use zeroize::Zeroizing;

use crate::{
    auth::service::{
        AuthClient, ClockFn, DEFAULT_EARLY_REFRESH_SECS, WS_RENEWAL_EARLY_REFRESH_SECS,
        map_transport_error, sensitive_header_value,
    },
    endpoints::{KytrixEndpoints, ROUTE_KEY_KYTRIX},
    wire::schema::{self as wire, MAX_AUTH_CHALLENGE_TTL_MS, WS_SUBPROTOCOL_V1},
    ws::{
        codec::{
            DecodedAuthChallenge, DecodedPushEvent, DecodedResponsePayload, DecodedServerFrame,
            decode_server_frame_model, protocol_err,
        },
        protocol::{
            ExternalRpc, ExternalWaiter, KytrixClientConfig, RequestIdGen, RpcFailure,
            SubscriptionTopic, decode_reauthenticate_response, decode_set_subscriptions_response,
            encode_reauthenticate, encode_set_subscriptions,
        },
        replay_cache::ReplayCache,
    },
};

const COMMAND_CHANNEL_CAPACITY: usize = 256;
const RESYNC_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MAX_AUTH_DEADLINE_SECS: u64 = 86_400 + 300;
const HEADER_DPOP: HeaderName = HeaderName::from_static("dpop");
const HEADER_SEC_WS_PROTOCOL: HeaderName = HeaderName::from_static("sec-websocket-protocol");

pub(crate) enum SubscribeRequest {
    CryptoEtf(StreamProducer<CryptoEtfSnapshot>),
    MarketIndicesCatalog(StreamProducer<MarketIndicesCatalog>),
    EconomicCalendar(StreamProducer<EconomicCalendarSnapshot>),
    FearAndGreed(StreamProducer<FearAndGreedSnapshot>),
    News(StreamProducer<NewsEvent>),
    MarketIndices {
        codes: AHashSet<SmolStr>,
        producer: StreamProducer<MarketIndexEvent>,
    },
    Wallet {
        chain: WalletChain,
        producer: StreamProducer<WalletTransfer>,
    },
    X(StreamProducer<XFeedEvent>),
}

impl SubscribeRequest {
    fn topics(&self) -> Vec<SubscriptionTopic> {
        match self {
            Self::CryptoEtf(_) => vec![SubscriptionTopic::CryptoEtf],
            Self::MarketIndicesCatalog(_) => vec![SubscriptionTopic::MarketIndicesCatalog],
            Self::EconomicCalendar(_) => vec![SubscriptionTopic::EconomicCalendar],
            Self::FearAndGreed(_) => vec![SubscriptionTopic::FearAndGreed],
            Self::News(_) => vec![SubscriptionTopic::News],
            Self::MarketIndices { codes, .. } => codes
                .iter()
                .cloned()
                .map(SubscriptionTopic::MarketIndex)
                .collect(),
            Self::Wallet {
                chain: WalletChain::Ethereum,
                ..
            } => vec![SubscriptionTopic::EthereumWallet],
            Self::Wallet {
                chain: WalletChain::Solana,
                ..
            } => vec![SubscriptionTopic::SolanaWallet],
            Self::X(_) => vec![SubscriptionTopic::XFeed],
        }
    }
}

pub(crate) enum SessionCommand {
    Rpc(ExternalRpc),
    Subscribe {
        request: SubscribeRequest,
        reply: oneshot::Sender<Result<(), KytrixError>>,
    },
}

enum InternalEvent {
    SubscriberCancelled(u64),
    ReauthTokenReady {
        nonce: SmolStr,
        outcome: Result<(Zeroizing<String>, String), KytrixError>,
    },
}

enum PendingWaiter {
    External(ExternalWaiter),
    Subscribe {
        sub_id: u64,
        requested: Vec<SubscriptionTopic>,
        reply: oneshot::Sender<Result<(), KytrixError>>,
    },
    InternalSync,
    Reauthenticate {
        nonce: SmolStr,
    },
}

struct PendingRpc {
    deadline: Instant,
    waiter: PendingWaiter,
}

struct PendingReauth {
    nonce: SmolStr,
    deadline: Instant,
    next_attempt_at: Option<Instant>,
    in_flight: bool,
    forced_refresh_attempted: bool,
}

#[cfg(test)]
pub(crate) trait WsSocket: Send {
    fn resolved_route(&self) -> ResolvedRoute;
    fn send_binary<'a>(
        &'a mut self,
        data: Bytes,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>>;
    fn send_ping<'a>(
        &'a mut self,
        payload: Bytes,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), TransportError>>;
    fn recv<'a>(
        &'a mut self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<WsMessage>, TransportError>>;
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

pub(crate) enum LiveSocket {
    Stream(WsStream),
    #[cfg(test)]
    Mock(Box<dyn WsSocket>),
}

impl LiveSocket {
    fn resolved_route(&self) -> ResolvedRoute {
        match self {
            Self::Stream(s) => s.route().clone(),
            #[cfg(test)]
            Self::Mock(m) => m.resolved_route(),
        }
    }

    async fn send_binary(
        &mut self,
        data: Bytes,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        match self {
            Self::Stream(s) => s.send_binary(data, cancel).await,
            #[cfg(test)]
            Self::Mock(m) => m.send_binary(data, cancel).await,
        }
    }

    async fn send_ping(
        &mut self,
        payload: Bytes,
        cancel: &CancellationToken,
    ) -> Result<(), TransportError> {
        match self {
            Self::Stream(s) => s.send_ping(payload, cancel).await,
            #[cfg(test)]
            Self::Mock(m) => m.send_ping(payload, cancel).await,
        }
    }

    async fn recv(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<WsMessage>, TransportError> {
        match self {
            Self::Stream(s) => s.recv(cancel).await,
            #[cfg(test)]
            Self::Mock(m) => m.recv(cancel).await,
        }
    }

    async fn close(self) {
        match self {
            Self::Stream(s) => s.close().await,
            #[cfg(test)]
            Self::Mock(m) => m.close().await,
        }
    }
}

pub(crate) type WsConnectFn = Arc<
    dyn Fn(
            url::Url,
            HeaderMap,
            CancellationToken,
        ) -> BoxFuture<'static, Result<LiveSocket, TransportError>>
        + Send
        + Sync,
>;

pub(crate) fn default_ws_connector(transport: Arc<TransportHub>) -> WsConnectFn {
    Arc::new(move |url, headers, cancel| {
        let transport = Arc::clone(&transport);
        Box::pin(async move {
            let stream = transport
                .ws_pool()
                .connect(
                    transport.router(),
                    transport.lifecycle(),
                    &ROUTE_KEY_KYTRIX,
                    url,
                    headers,
                    &cancel,
                )
                .await?;
            Ok(LiveSocket::Stream(stream))
        })
    })
}

struct LiveConnection {
    stream: LiveSocket,
    user_id: SmolStr,
    route: ResolvedRoute,
    rtt_prober: WsRttProber,
    idle_deadline: Option<Instant>,
    active_topics: AHashSet<SubscriptionTopic>,
    pending_reauth: Option<PendingReauth>,
}

#[derive(Default)]
struct Subscribers {
    crypto_etf: AHashMap<u64, StreamProducer<CryptoEtfSnapshot>>,
    market_indices_catalog: AHashMap<u64, StreamProducer<MarketIndicesCatalog>>,
    economic_calendar: AHashMap<u64, StreamProducer<EconomicCalendarSnapshot>>,
    fear_and_greed: AHashMap<u64, StreamProducer<FearAndGreedSnapshot>>,
    news: AHashMap<u64, StreamProducer<NewsEvent>>,
    market_indices: AHashMap<u64, (AHashSet<SmolStr>, StreamProducer<MarketIndexEvent>)>,
    market_index_subs: AHashMap<SmolStr, SmallVec<[u64; 2]>>,
    eth_wallet: AHashMap<u64, StreamProducer<WalletTransfer>>,
    sol_wallet: AHashMap<u64, StreamProducer<WalletTransfer>>,
    x: AHashMap<u64, StreamProducer<XFeedEvent>>,
    gapped: AHashSet<u64>,
}

impl Subscribers {
    fn is_empty(&self) -> bool {
        self.crypto_etf.is_empty()
            && self.market_indices_catalog.is_empty()
            && self.economic_calendar.is_empty()
            && self.fear_and_greed.is_empty()
            && self.news.is_empty()
            && self.market_indices.is_empty()
            && self.eth_wallet.is_empty()
            && self.sol_wallet.is_empty()
            && self.x.is_empty()
    }

    fn contains(&self, id: u64) -> bool {
        self.crypto_etf.contains_key(&id)
            || self.market_indices_catalog.contains_key(&id)
            || self.economic_calendar.contains_key(&id)
            || self.fear_and_greed.contains_key(&id)
            || self.news.contains_key(&id)
            || self.market_indices.contains_key(&id)
            || self.eth_wallet.contains_key(&id)
            || self.sol_wallet.contains_key(&id)
            || self.x.contains_key(&id)
    }

    fn has_gapped(&self) -> bool {
        !self.gapped.is_empty()
    }

    fn insert(&mut self, id: u64, request: SubscribeRequest) -> CancellationToken {
        match request {
            SubscribeRequest::CryptoEtf(producer) => {
                let token = producer.cancel_token();
                self.crypto_etf.insert(id, producer);
                token
            }
            SubscribeRequest::MarketIndicesCatalog(producer) => {
                let token = producer.cancel_token();
                self.market_indices_catalog.insert(id, producer);
                token
            }
            SubscribeRequest::EconomicCalendar(producer) => {
                let token = producer.cancel_token();
                self.economic_calendar.insert(id, producer);
                token
            }
            SubscribeRequest::FearAndGreed(producer) => {
                let token = producer.cancel_token();
                self.fear_and_greed.insert(id, producer);
                token
            }
            SubscribeRequest::News(producer) => {
                let token = producer.cancel_token();
                self.news.insert(id, producer);
                token
            }
            SubscribeRequest::MarketIndices { codes, producer } => {
                let token = producer.cancel_token();
                for code in &codes {
                    self.market_index_subs
                        .entry(code.clone())
                        .or_default()
                        .push(id);
                }
                self.market_indices.insert(id, (codes, producer));
                token
            }
            SubscribeRequest::Wallet {
                chain: WalletChain::Ethereum,
                producer,
            } => {
                let token = producer.cancel_token();
                self.eth_wallet.insert(id, producer);
                token
            }
            SubscribeRequest::Wallet {
                chain: WalletChain::Solana,
                producer,
            } => {
                let token = producer.cancel_token();
                self.sol_wallet.insert(id, producer);
                token
            }
            SubscribeRequest::X(producer) => {
                let token = producer.cancel_token();
                self.x.insert(id, producer);
                token
            }
        }
    }

    fn remove(&mut self, id: u64) -> bool {
        self.gapped.remove(&id);
        if let Some((codes, _)) = self.market_indices.remove(&id) {
            self.remove_from_market_index_subs(id, &codes);
            return true;
        }
        self.crypto_etf.remove(&id).is_some()
            || self.market_indices_catalog.remove(&id).is_some()
            || self.economic_calendar.remove(&id).is_some()
            || self.fear_and_greed.remove(&id).is_some()
            || self.news.remove(&id).is_some()
            || self.eth_wallet.remove(&id).is_some()
            || self.sol_wallet.remove(&id).is_some()
            || self.x.remove(&id).is_some()
    }

    fn remove_from_market_index_subs(&mut self, id: u64, codes: &AHashSet<SmolStr>) {
        for code in codes {
            let remove_key = if let Some(list) = self.market_index_subs.get_mut(code) {
                list.retain(|sub_id| *sub_id != id);
                list.is_empty()
            } else {
                false
            };
            if remove_key {
                self.market_index_subs.remove(code);
            }
        }
    }

    fn set_live(&self, id: u64) {
        if let Some(p) = self.crypto_etf.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.market_indices_catalog.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.economic_calendar.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.fear_and_greed.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.news.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some((_, p)) = self.market_indices.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.eth_wallet.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.sol_wallet.get(&id) {
            p.set_state(StreamState::Live);
        }
        if let Some(p) = self.x.get(&id) {
            p.set_state(StreamState::Live);
        }
    }

    fn set_live_for_active(&self, active: &AHashSet<SubscriptionTopic>) {
        if active.contains(&SubscriptionTopic::CryptoEtf) {
            for p in self.crypto_etf.values() {
                p.set_state(StreamState::Live);
            }
        }
        if active.contains(&SubscriptionTopic::MarketIndicesCatalog) {
            for p in self.market_indices_catalog.values() {
                p.set_state(StreamState::Live);
            }
        }
        if active.contains(&SubscriptionTopic::EconomicCalendar) {
            for p in self.economic_calendar.values() {
                p.set_state(StreamState::Live);
            }
        }
        if active.contains(&SubscriptionTopic::FearAndGreed) {
            for p in self.fear_and_greed.values() {
                p.set_state(StreamState::Live);
            }
        }
        if active.contains(&SubscriptionTopic::News) {
            for p in self.news.values() {
                p.set_state(StreamState::Live);
            }
        }
        if !self.market_indices.is_empty() {
            let active_codes: AHashSet<&str> = active
                .iter()
                .filter_map(|t| match t {
                    SubscriptionTopic::MarketIndex(c) => Some(c.as_str()),
                    _ => None,
                })
                .collect();
            for (codes, p) in self.market_indices.values() {
                if codes.iter().all(|c| active_codes.contains(c.as_str())) {
                    p.set_state(StreamState::Live);
                }
            }
        }
        if active.contains(&SubscriptionTopic::EthereumWallet) {
            for p in self.eth_wallet.values() {
                p.set_state(StreamState::Live);
            }
        }
        if active.contains(&SubscriptionTopic::SolanaWallet) {
            for p in self.sol_wallet.values() {
                p.set_state(StreamState::Live);
            }
        }
        if active.contains(&SubscriptionTopic::XFeed) {
            for p in self.x.values() {
                p.set_state(StreamState::Live);
            }
        }
    }

    fn replay_for_subscriber(&mut self, id: u64, cache: &ReplayCache) -> PushOutcome {
        let outcome = if let Some(producer) = self.crypto_etf.get(&id) {
            cache
                .crypto_etf()
                .map_or(PushOutcome::Delivered, |s| producer.try_push(s.clone()))
        } else if let Some(producer) = self.market_indices_catalog.get(&id) {
            cache
                .market_indices_catalog()
                .map_or(PushOutcome::Delivered, |c| producer.try_push(c.clone()))
        } else if let Some(producer) = self.economic_calendar.get(&id) {
            cache
                .economic_calendar()
                .map_or(PushOutcome::Delivered, |s| producer.try_push(s.clone()))
        } else if let Some(producer) = self.fear_and_greed.get(&id) {
            cache
                .fear_and_greed()
                .map_or(PushOutcome::Delivered, |s| producer.try_push(s.clone()))
        } else if let Some(producer) = self.news.get(&id) {
            cache
                .replay_news()
                .map_or(PushOutcome::Delivered, |s| producer.try_push(s))
        } else if let Some((codes, producer)) = self.market_indices.get(&id) {
            let mut result = PushOutcome::Delivered;
            for code in codes {
                if let Some(series) = cache.market_index_intraday(code.as_str()) {
                    match producer.try_push(MarketIndexEvent::Intraday(series.clone())) {
                        PushOutcome::Delivered => {}
                        other => {
                            result = other;
                            break;
                        }
                    }
                }
                if let Some(quote) = cache.market_index_quote(code.as_str()) {
                    match producer.try_push(MarketIndexEvent::Quote(quote.clone())) {
                        PushOutcome::Delivered => {}
                        other => {
                            result = other;
                            break;
                        }
                    }
                }
            }
            result
        } else {
            PushOutcome::Delivered
        };

        if outcome == PushOutcome::BackpressureGap {
            self.gapped.insert(id);
        }
        outcome
    }

    fn resync_gapped(&mut self, cache: &ReplayCache) -> bool {
        if self.gapped.is_empty() {
            return false;
        }
        let ids: SmallVec<[u64; 8]> = self.gapped.iter().copied().collect();
        let mut had_closed = false;
        for id in ids {
            let is_cached_domain = self.crypto_etf.contains_key(&id)
                || self.market_indices_catalog.contains_key(&id)
                || self.economic_calendar.contains_key(&id)
                || self.fear_and_greed.contains_key(&id)
                || self.news.contains_key(&id)
                || self.market_indices.contains_key(&id);
            if !is_cached_domain {
                let closed = self.eth_wallet.get(&id).is_some_and(|p| p.is_closed())
                    || self.sol_wallet.get(&id).is_some_and(|p| p.is_closed())
                    || self.x.get(&id).is_some_and(|p| p.is_closed());
                if closed {
                    self.remove(id);
                    had_closed = true;
                }
                continue;
            }
            match self.replay_for_subscriber(id, cache) {
                PushOutcome::Delivered => {
                    self.gapped.remove(&id);
                    self.set_live(id);
                }
                PushOutcome::BackpressureGap => {}
                PushOutcome::Closed => {
                    self.remove(id);
                    had_closed = true;
                }
            }
        }
        had_closed
    }

    fn desired_topics(&self) -> Vec<SubscriptionTopic> {
        let set = self.desired_topic_set();
        let mut out: Vec<SubscriptionTopic> = set.into_iter().collect();
        out.sort();
        out
    }

    fn desired_topic_set(&self) -> AHashSet<SubscriptionTopic> {
        let mut set = AHashSet::new();
        if !self.crypto_etf.is_empty() {
            set.insert(SubscriptionTopic::CryptoEtf);
        }
        if !self.market_indices_catalog.is_empty() {
            set.insert(SubscriptionTopic::MarketIndicesCatalog);
        }
        if !self.economic_calendar.is_empty() {
            set.insert(SubscriptionTopic::EconomicCalendar);
        }
        if !self.fear_and_greed.is_empty() {
            set.insert(SubscriptionTopic::FearAndGreed);
        }
        if !self.news.is_empty() {
            set.insert(SubscriptionTopic::News);
        }
        for code in self.market_index_subs.keys() {
            set.insert(SubscriptionTopic::MarketIndex(code.clone()));
        }
        if !self.eth_wallet.is_empty() {
            set.insert(SubscriptionTopic::EthereumWallet);
        }
        if !self.sol_wallet.is_empty() {
            set.insert(SubscriptionTopic::SolanaWallet);
        }
        if !self.x.is_empty() {
            set.insert(SubscriptionTopic::XFeed);
        }
        set
    }

    fn set_all_state(&self, state: StreamState) {
        for p in self.crypto_etf.values() {
            p.set_state(state);
        }
        for p in self.market_indices_catalog.values() {
            p.set_state(state);
        }
        for p in self.economic_calendar.values() {
            p.set_state(state);
        }
        for p in self.fear_and_greed.values() {
            p.set_state(state);
        }
        for p in self.news.values() {
            p.set_state(state);
        }
        for (_, p) in self.market_indices.values() {
            p.set_state(state);
        }
        for p in self.eth_wallet.values() {
            p.set_state(state);
        }
        for p in self.sol_wallet.values() {
            p.set_state(state);
        }
        for p in self.x.values() {
            p.set_state(state);
        }
    }

    fn close_all(&mut self, reason: StreamCloseReason) {
        self.gapped.clear();
        self.market_index_subs.clear();
        for (_, p) in self.crypto_etf.drain() {
            p.close(reason);
        }
        for (_, p) in self.market_indices_catalog.drain() {
            p.close(reason);
        }
        for (_, p) in self.economic_calendar.drain() {
            p.close(reason);
        }
        for (_, p) in self.fear_and_greed.drain() {
            p.close(reason);
        }
        for (_, p) in self.news.drain() {
            p.close(reason);
        }
        for (_, (_, p)) in self.market_indices.drain() {
            p.close(reason);
        }
        for (_, p) in self.eth_wallet.drain() {
            p.close(reason);
        }
        for (_, p) in self.sol_wallet.drain() {
            p.close(reason);
        }
        for (_, p) in self.x.drain() {
            p.close(reason);
        }
    }

    fn close_for_topic(&mut self, topic: &SubscriptionTopic, reason: StreamCloseReason) {
        match topic {
            SubscriptionTopic::CryptoEtf => {
                for (id, p) in self.crypto_etf.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
            SubscriptionTopic::MarketIndicesCatalog => {
                for (id, p) in self.market_indices_catalog.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
            SubscriptionTopic::EconomicCalendar => {
                for (id, p) in self.economic_calendar.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
            SubscriptionTopic::FearAndGreed => {
                for (id, p) in self.fear_and_greed.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
            SubscriptionTopic::News => {
                for (id, p) in self.news.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
            SubscriptionTopic::MarketIndex(code) => {
                let matching_ids: SmallVec<[u64; 4]> = self
                    .market_index_subs
                    .get(code)
                    .map(|list| list.iter().copied().collect())
                    .unwrap_or_default();
                for id in matching_ids {
                    self.gapped.remove(&id);
                    if let Some((codes, p)) = self.market_indices.remove(&id) {
                        self.remove_from_market_index_subs(id, &codes);
                        p.close(reason);
                    }
                }
            }
            SubscriptionTopic::EthereumWallet => {
                for (id, p) in self.eth_wallet.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
            SubscriptionTopic::SolanaWallet => {
                for (id, p) in self.sol_wallet.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
            SubscriptionTopic::XFeed => {
                for (id, p) in self.x.drain() {
                    self.gapped.remove(&id);
                    p.close(reason);
                }
            }
        }
    }

    fn dispatch_event(&mut self, event: DecodedPushEvent, replay_cache: &mut ReplayCache) -> bool {
        let mut closed_ids: SmallVec<[u64; 4]> = SmallVec::new();
        match event {
            DecodedPushEvent::News(ev) => {
                if self.news.is_empty() {
                    return false;
                }
                replay_cache.apply_news(&ev);
                deliver_to_map(&self.news, ev, &mut self.gapped, &mut closed_ids, false);
            }
            DecodedPushEvent::MarketIndicesCatalog(catalog) => {
                if self.market_indices_catalog.is_empty() {
                    return false;
                }
                replay_cache.apply_push(&DecodedPushEvent::MarketIndicesCatalog(catalog.clone()));
                deliver_to_map(
                    &self.market_indices_catalog,
                    catalog,
                    &mut self.gapped,
                    &mut closed_ids,
                    true,
                );
            }
            DecodedPushEvent::MarketIndexQuote(quote) => {
                let Some(sub_ids) = self.market_index_subs.get(&quote.code) else {
                    return false;
                };
                if sub_ids.is_empty() {
                    return false;
                }
                replay_cache.apply_push(&DecodedPushEvent::MarketIndexQuote(quote.clone()));
                deliver_to_market_index_subs(
                    sub_ids,
                    &self.market_indices,
                    MarketIndexEvent::Quote(quote),
                    &mut self.gapped,
                    &mut closed_ids,
                );
            }
            DecodedPushEvent::MarketIndexIntraday(series) => {
                let Some(sub_ids) = self.market_index_subs.get(&series.code) else {
                    return false;
                };
                if sub_ids.is_empty() {
                    return false;
                }
                replay_cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(series.clone()));
                deliver_to_market_index_subs(
                    sub_ids,
                    &self.market_indices,
                    MarketIndexEvent::Intraday(series),
                    &mut self.gapped,
                    &mut closed_ids,
                );
            }
            DecodedPushEvent::CryptoEtf(snapshot) => {
                if self.crypto_etf.is_empty() {
                    return false;
                }
                replay_cache.apply_push(&DecodedPushEvent::CryptoEtf(snapshot.clone()));
                deliver_to_map(
                    &self.crypto_etf,
                    snapshot,
                    &mut self.gapped,
                    &mut closed_ids,
                    true,
                );
            }
            DecodedPushEvent::EconomicCalendar(snapshot) => {
                if self.economic_calendar.is_empty() {
                    return false;
                }
                replay_cache.apply_push(&DecodedPushEvent::EconomicCalendar(snapshot.clone()));
                deliver_to_map(
                    &self.economic_calendar,
                    snapshot,
                    &mut self.gapped,
                    &mut closed_ids,
                    true,
                );
            }
            DecodedPushEvent::FearAndGreed(snapshot) => {
                if self.fear_and_greed.is_empty() {
                    return false;
                }
                replay_cache.apply_push(&DecodedPushEvent::FearAndGreed(snapshot.clone()));
                deliver_to_map(
                    &self.fear_and_greed,
                    snapshot,
                    &mut self.gapped,
                    &mut closed_ids,
                    true,
                );
            }
            DecodedPushEvent::WalletTransfer(transfer) => {
                let targets = match transfer.chain {
                    WalletChain::Ethereum => &self.eth_wallet,
                    WalletChain::Solana => &self.sol_wallet,
                };
                if targets.is_empty() {
                    return false;
                }
                deliver_to_map(targets, transfer, &mut self.gapped, &mut closed_ids, true);
            }
            DecodedPushEvent::XFeed(ev) => {
                if self.x.is_empty() {
                    return false;
                }
                deliver_to_map(&self.x, ev, &mut self.gapped, &mut closed_ids, true);
            }
        }

        if closed_ids.is_empty() {
            return false;
        }
        for id in closed_ids {
            self.remove(id);
        }
        true
    }
}

fn deliver_to_map<T: Clone>(
    map: &AHashMap<u64, StreamProducer<T>>,
    item: T,
    gapped: &mut AHashSet<u64>,
    closed_ids: &mut SmallVec<[u64; 4]>,
    recover_on_deliver: bool,
) {
    let mut item = Some(item);
    let mut iter = map.iter().peekable();
    while let Some((&id, producer)) = iter.next() {
        let payload = if iter.peek().is_none() {
            item.take().expect("last subscriber receives owned payload")
        } else {
            item.as_ref().expect("payload available").clone()
        };
        match producer.try_push(payload) {
            PushOutcome::Delivered => {
                if recover_on_deliver && gapped.remove(&id) {
                    producer.set_state(StreamState::Live);
                }
            }
            PushOutcome::BackpressureGap => {
                gapped.insert(id);
            }
            PushOutcome::Closed => {
                closed_ids.push(id);
            }
        }
    }
}

fn deliver_to_market_index_subs(
    sub_ids: &[u64],
    market_indices: &AHashMap<u64, (AHashSet<SmolStr>, StreamProducer<MarketIndexEvent>)>,
    event: MarketIndexEvent,
    gapped: &mut AHashSet<u64>,
    closed_ids: &mut SmallVec<[u64; 4]>,
) {
    let mut item = Some(event);
    let last_idx = sub_ids.len().saturating_sub(1);
    for (idx, &id) in sub_ids.iter().enumerate() {
        let Some((_, producer)) = market_indices.get(&id) else {
            continue;
        };
        let payload = if idx == last_idx {
            item.take().expect("last subscriber receives owned event")
        } else {
            item.as_ref().expect("event available").clone()
        };
        match producer.try_push(payload) {
            PushOutcome::Delivered => {}
            PushOutcome::BackpressureGap => {
                gapped.insert(id);
            }
            PushOutcome::Closed => {
                closed_ids.push(id);
            }
        }
    }
}

pub(crate) struct SessionActorArgs {
    pub auth: Arc<AuthClient>,
    pub transport: Arc<TransportHub>,
    pub endpoints: KytrixEndpoints,
    pub runtime: Handle,
    pub config: KytrixClientConfig,
    pub clock: ClockFn,
    pub connector: WsConnectFn,
    pub entitlements_tx: watch::Sender<Option<SessionEntitlements>>,
    pub ws_metrics_tx: watch::Sender<Option<WsConnectionMetrics>>,
    pub shutdown: CancellationToken,
}

pub(crate) struct SessionActor {
    auth: Arc<AuthClient>,
    transport: Arc<TransportHub>,
    endpoints: KytrixEndpoints,
    runtime: Handle,
    config: KytrixClientConfig,
    clock: ClockFn,
    connector: WsConnectFn,
    entitlements_tx: watch::Sender<Option<SessionEntitlements>>,
    ws_metrics_tx: watch::Sender<Option<WsConnectionMetrics>>,
    session_rx: watch::Receiver<AuthSessionState>,
    proxy_rx: watch::Receiver<ProxyRouterEvent>,
    cmd_rx: mpsc::Receiver<SessionCommand>,
    ctrl_tx: mpsc::UnboundedSender<InternalEvent>,
    ctrl_rx: mpsc::UnboundedReceiver<InternalEvent>,
    shutdown: CancellationToken,
    ws: Option<LiveConnection>,
    wire_buf: bitcode::Buffer,
    id_gen: RequestIdGen,
    pending_rpcs: AHashMap<u32, PendingRpc>,
    next_sub_id: u64,
    subscribers: Subscribers,
    replay_cache: ReplayCache,
    reconnect_at: Option<Instant>,
    reconnect_attempt: u32,
    resync_at: Option<Instant>,
}

impl SessionActor {
    pub(crate) fn spawn(args: SessionActorArgs) -> mpsc::Sender<SessionCommand> {
        let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_CHANNEL_CAPACITY);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let session_rx = args.auth.subscribe_session();
        let proxy_rx = args.transport.router().subscribe();
        let runtime = args.runtime.clone();
        let actor = Self {
            auth: args.auth,
            transport: args.transport,
            endpoints: args.endpoints,
            runtime: args.runtime,
            config: args.config,
            clock: args.clock,
            connector: args.connector,
            entitlements_tx: args.entitlements_tx,
            ws_metrics_tx: args.ws_metrics_tx,
            session_rx,
            proxy_rx,
            cmd_rx,
            ctrl_tx,
            ctrl_rx,
            shutdown: args.shutdown,
            ws: None,
            wire_buf: bitcode::Buffer::new(),
            id_gen: RequestIdGen::new(),
            pending_rpcs: AHashMap::new(),
            next_sub_id: 1,
            subscribers: Subscribers::default(),
            replay_cache: ReplayCache::new(),
            reconnect_at: None,
            reconnect_attempt: 0,
            resync_at: None,
        };
        runtime.spawn(actor.run());
        cmd_tx
    }

    async fn run(mut self) {
        let timer_sleep = tokio::time::sleep_until(Instant::now());
        tokio::pin!(timer_sleep);
        let mut armed_deadline: Option<Instant> = None;

        loop {
            let next_deadline = self.next_timer_deadline();
            if next_deadline != armed_deadline {
                if let Some(deadline) = next_deadline {
                    timer_sleep.as_mut().reset(deadline);
                }
                armed_deadline = next_deadline;
            }

            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => break,
                _ = self.session_rx.changed() => {
                    self.on_auth_session_changed().await;
                }
                _ = self.proxy_rx.changed() => {
                    self.on_proxy_table_changed().await;
                }
                ctrl = self.ctrl_rx.recv() => {
                    if let Some(ev) = ctrl {
                        self.handle_internal_event(ev).await;
                    }
                }
                cmd = self.cmd_rx.recv() => {
                    let Some(cmd) = cmd else {
                        break;
                    };
                    self.handle_command(cmd).await;
                }
                frame = recv_live(&mut self.ws, &self.shutdown), if self.ws.is_some() => {
                    self.handle_ws_recv(frame).await;
                }
                _ = &mut timer_sleep, if armed_deadline.is_some() => {
                    armed_deadline = None;
                    self.on_timer_tick(Instant::now()).await;
                }
            }
        }

        if let Some(ws) = self.ws.take() {
            ws.stream.close().await;
        }
        self.publish_ws_metrics(None);
        self.fail_all_pending(RpcFailure::Rejected(KytrixError::Closed));
        self.subscribers.close_all(StreamCloseReason::ServiceClosed);
    }

    fn publish_ws_metrics(&self, state: Option<(WsConnectionState, Option<u32>)>) {
        let next = state.map(|(conn_state, rtt_ms)| WsConnectionMetrics {
            id: SmolStr::new_static("kytrix:cloud"),
            label: SmolStr::new_static("Kytrix Cloud"),
            short_label: SmolStr::new_static("KX"),
            scope: SmolStr::new_static("Intel"),
            kind: WsMetricKind::ActiveStream,
            state: conn_state,
            rtt_ms,
            updated_at: UnixMillis::now(),
        });
        let _ = self.ws_metrics_tx.send_replace(next);
    }

    async fn handle_command(&mut self, cmd: SessionCommand) {
        match cmd {
            SessionCommand::Rpc(rpc) => self.handle_external_rpc(rpc).await,
            SessionCommand::Subscribe { request, reply } => {
                self.handle_subscribe(request, reply).await;
            }
        }
    }

    async fn handle_internal_event(&mut self, ev: InternalEvent) {
        match ev {
            InternalEvent::SubscriberCancelled(sub_id) => {
                self.handle_subscriber_cancelled(sub_id).await;
            }
            InternalEvent::ReauthTokenReady { nonce, outcome } => {
                self.handle_reauth_token_ready(nonce, outcome).await;
            }
        }
    }

    async fn connect_now(&mut self) -> Result<(), KytrixError> {
        if self.ws.is_some() {
            return Ok(());
        }
        if self.shutdown.is_cancelled() {
            return Err(KytrixError::Closed);
        }

        let _ = self.session_rx.borrow_and_update();
        let auth = Arc::clone(&self.auth);
        let token_fut = auth.access_token_with_user(DEFAULT_EARLY_REFRESH_SECS);
        tokio::pin!(token_fut);

        let (access_token, dpop_key, user_id) = loop {
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => return Err(KytrixError::Closed),
                changed = self.session_rx.changed() => {
                    if changed.is_err() {
                        return Err(KytrixError::Closed);
                    }
                    let next = self.session_rx.borrow_and_update().clone();
                    if !matches!(next, AuthSessionState::SignedIn(_)) {
                        let _ = self.entitlements_tx.send_replace(None);
                        self.disconnect_fatal(
                            RpcFailure::Unknown(MutationUnknown::Authentication),
                            StreamCloseReason::Authentication,
                        )
                        .await;
                        return Err(KytrixError::Authentication);
                    }
                }
                res = &mut token_fut => break res?,
            }
        };

        let now_secs = (self.clock)();
        let htu = self.endpoints.ws_dpop_htu();
        let proof = dpop_key.sign_proof(
            "GET",
            htu.as_str(),
            Some(access_token.as_str()),
            None,
            now_secs,
        );
        let auth_header = Zeroizing::new(format!("DPoP {}", access_token.as_str()));

        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, sensitive_header_value(auth_header.as_str()));
        headers.insert(HEADER_DPOP, sensitive_header_value(&proof));
        headers.insert(
            HEADER_SEC_WS_PROTOCOL,
            HeaderValue::from_static(WS_SUBPROTOCOL_V1),
        );

        let _ = self.proxy_rx.borrow_and_update();
        let mut pre_dial_route = self
            .transport
            .router()
            .resolve(&ROUTE_KEY_KYTRIX, &self.endpoints.ws_url)
            .map_err(map_transport_error)?;

        let dial_cancel = self.shutdown.child_token();
        let connect_fut =
            (self.connector)(self.endpoints.ws_url.clone(), headers, dial_cancel.clone());
        tokio::pin!(connect_fut);

        let stream = loop {
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => {
                    dial_cancel.cancel();
                    return Err(KytrixError::Closed);
                }
                changed = self.session_rx.changed() => {
                    if changed.is_err() {
                        dial_cancel.cancel();
                        return Err(KytrixError::Closed);
                    }
                    let next = self.session_rx.borrow_and_update().clone();
                    match next {
                        AuthSessionState::SignedIn(ref id) if id.user_id == user_id => {}
                        AuthSessionState::SignedIn(_) => {
                            dial_cancel.cancel();
                            let _ = self.entitlements_tx.send_replace(None);
                            self.disconnect_fatal(
                                RpcFailure::Rejected(KytrixError::AccountChanged),
                                StreamCloseReason::Authentication,
                            )
                            .await;
                            return Err(KytrixError::AccountChanged);
                        }
                        AuthSessionState::SignedOut
                        | AuthSessionState::RefreshOutcomeUnknown
                        | AuthSessionState::Invalidated => {
                            dial_cancel.cancel();
                            let _ = self.entitlements_tx.send_replace(None);
                            self.disconnect_fatal(
                                RpcFailure::Unknown(MutationUnknown::Authentication),
                                StreamCloseReason::Authentication,
                            )
                            .await;
                            return Err(KytrixError::Authentication);
                        }
                    }
                }
                _ = self.proxy_rx.changed() => {
                    let _ = self.proxy_rx.borrow_and_update();
                    match self.transport.router().check_route(
                        &ROUTE_KEY_KYTRIX,
                        &self.endpoints.ws_url,
                        &pre_dial_route,
                    ) {
                        RouteCheck::Unchanged => {}
                        RouteCheck::MetadataUpdated(next) => {
                            pre_dial_route = next;
                        }
                        RouteCheck::Changed => {
                            dial_cancel.cancel();
                            self.disconnect_fatal(
                                RpcFailure::Unknown(MutationUnknown::RouteChanged),
                                StreamCloseReason::RouteChanged,
                            )
                            .await;
                            return Err(KytrixError::RouteChanged);
                        }
                    }
                }
                res = &mut connect_fut => {
                    break res.map_err(map_transport_error)?;
                }
            }
        };

        let current_session = self.session_rx.borrow_and_update().clone();
        match current_session {
            AuthSessionState::SignedIn(ref id) if id.user_id == user_id => {}
            AuthSessionState::SignedIn(_) => {
                stream.close().await;
                let _ = self.entitlements_tx.send_replace(None);
                self.disconnect_fatal(
                    RpcFailure::Rejected(KytrixError::AccountChanged),
                    StreamCloseReason::Authentication,
                )
                .await;
                return Err(KytrixError::AccountChanged);
            }
            AuthSessionState::SignedOut
            | AuthSessionState::RefreshOutcomeUnknown
            | AuthSessionState::Invalidated => {
                stream.close().await;
                let _ = self.entitlements_tx.send_replace(None);
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
                return Err(KytrixError::Authentication);
            }
        }

        let mut route = stream.resolved_route();
        let _ = self.proxy_rx.borrow_and_update();
        match self
            .transport
            .router()
            .check_route(&ROUTE_KEY_KYTRIX, &self.endpoints.ws_url, &route)
        {
            RouteCheck::Unchanged => {}
            RouteCheck::MetadataUpdated(next) => {
                route = next;
            }
            RouteCheck::Changed => {
                stream.close().await;
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::RouteChanged),
                    StreamCloseReason::RouteChanged,
                )
                .await;
                return Err(KytrixError::RouteChanged);
            }
        }

        let rtt_prober = WsRttProber::new(
            WsRttConfig::strict_cloud(self.config.ping_interval, self.config.pong_timeout),
            rand::rng().next_u64(),
            std::time::Instant::now(),
        );
        self.ws = Some(LiveConnection {
            stream,
            user_id,
            route,
            rtt_prober,
            idle_deadline: None,
            active_topics: AHashSet::new(),
            pending_reauth: None,
        });
        self.reconnect_at = None;
        self.reconnect_attempt = 0;
        self.publish_ws_metrics(Some((WsConnectionState::Connected, None)));
        Ok(())
    }

    async fn send_pending_rpc(&mut self, id: u32, frame: Bytes, waiter: PendingWaiter) {
        self.pending_rpcs.insert(
            id,
            PendingRpc {
                deadline: Instant::now() + self.config.operation_timeout,
                waiter,
            },
        );
        let sent = self
            .ws
            .as_mut()
            .expect("ws connected")
            .stream
            .send_binary(frame, &self.shutdown)
            .await;
        if sent.is_err() {
            self.handle_transient_disconnect(MutationUnknown::Write)
                .await;
        } else {
            self.update_idle_deadline();
        }
    }

    fn external_pending_count(&self) -> usize {
        self.pending_rpcs
            .values()
            .filter(|p| {
                matches!(
                    p.waiter,
                    PendingWaiter::External(_) | PendingWaiter::Subscribe { .. }
                )
            })
            .count()
    }

    async fn handle_external_rpc(&mut self, rpc: ExternalRpc) {
        if self.external_pending_count() >= self.config.max_pending_rpcs {
            rpc.fail(RpcFailure::Rejected(KytrixError::RateLimited));
            return;
        }
        let was_disconnected = self.ws.is_none();
        if let Err(err) = self.connect_now().await {
            rpc.fail(RpcFailure::Rejected(err));
            return;
        }
        if was_disconnected && !self.subscribers.is_empty() {
            self.sync_subscriptions_if_needed().await;
            if self.ws.is_none() {
                rpc.fail(RpcFailure::Unknown(MutationUnknown::Write));
                return;
            }
        }
        let id = self.id_gen.next_id();
        match rpc.into_wire_and_waiter(id, &mut self.wire_buf) {
            Ok((frame, waiter)) => {
                self.send_pending_rpc(id, frame, PendingWaiter::External(waiter))
                    .await;
            }
            Err((waiter, err)) => {
                waiter.fail(RpcFailure::Rejected(err));
                self.update_idle_deadline();
            }
        }
    }

    async fn handle_subscribe(
        &mut self,
        request: SubscribeRequest,
        reply: oneshot::Sender<Result<(), KytrixError>>,
    ) {
        let requested = request.topics();
        let sub_id = self.next_sub_id;
        self.next_sub_id += 1;
        let cancel_token = self.subscribers.insert(sub_id, request);

        if let Err(err) = self.connect_now().await {
            self.subscribers.remove(sub_id);
            let _ = reply.send(Err(err));
            return;
        }

        let already_covered = {
            let ws = self.ws.as_ref().expect("ws connected");
            requested.iter().all(|t| ws.active_topics.contains(t))
        };

        if already_covered {
            let _ = self
                .subscribers
                .replay_for_subscriber(sub_id, &self.replay_cache);
            self.subscribers.set_live(sub_id);
            self.spawn_cancel_watcher(sub_id, cancel_token);
            self.update_resync_schedule();
            self.update_idle_deadline();
            let _ = reply.send(Ok(()));
            return;
        }

        if self.external_pending_count() >= self.config.max_pending_rpcs {
            self.subscribers.remove(sub_id);
            self.update_idle_deadline();
            let _ = reply.send(Err(KytrixError::RateLimited));
            return;
        }

        let desired = self.subscribers.desired_topics();
        let id = self.id_gen.next_id();
        match encode_set_subscriptions(id, &desired, &mut self.wire_buf) {
            Ok(frame) => {
                self.spawn_cancel_watcher(sub_id, cancel_token);
                self.send_pending_rpc(
                    id,
                    frame,
                    PendingWaiter::Subscribe {
                        sub_id,
                        requested,
                        reply,
                    },
                )
                .await;
            }
            Err(err) => {
                self.subscribers.remove(sub_id);
                self.update_idle_deadline();
                let _ = reply.send(Err(err));
            }
        }
    }

    fn spawn_cancel_watcher(&self, sub_id: u64, token: CancellationToken) {
        let weak_tx = self.ctrl_tx.downgrade();
        self.runtime.spawn(async move {
            token.cancelled().await;
            if let Some(tx) = weak_tx.upgrade() {
                let _ = tx.send(InternalEvent::SubscriberCancelled(sub_id));
            }
        });
    }

    async fn handle_subscriber_cancelled(&mut self, sub_id: u64) {
        if !self.subscribers.remove(sub_id) {
            return;
        }
        self.prune_caches();
        self.update_resync_schedule();
        if self.subscribers.is_empty() {
            self.reconnect_at = None;
            self.reconnect_attempt = 0;
        }
        self.sync_subscriptions_if_needed().await;
        self.update_idle_deadline();
    }

    fn prune_caches(&mut self) {
        let active = self.subscribers.desired_topic_set();
        self.replay_cache.retain_topics(&active);
    }

    fn update_resync_schedule(&mut self) {
        if self.subscribers.has_gapped() && self.ws.is_some() {
            if self.resync_at.is_none() {
                self.resync_at = Some(Instant::now() + RESYNC_POLL_INTERVAL);
            }
        } else {
            self.resync_at = None;
        }
    }

    async fn sync_subscriptions_if_needed(&mut self) {
        let Some(ws) = &self.ws else {
            return;
        };
        let desired_set = self.subscribers.desired_topic_set();
        if desired_set == ws.active_topics {
            return;
        }
        let mut desired: Vec<SubscriptionTopic> = desired_set.into_iter().collect();
        desired.sort();
        let id = self.id_gen.next_id();
        match encode_set_subscriptions(id, &desired, &mut self.wire_buf) {
            Ok(frame) => {
                self.send_pending_rpc(id, frame, PendingWaiter::InternalSync)
                    .await;
            }
            Err(_) => {
                self.handle_transient_disconnect(MutationUnknown::Protocol)
                    .await;
            }
        }
    }

    async fn handle_ws_recv(&mut self, frame: Result<Option<WsMessage>, TransportError>) {
        match frame {
            Ok(Some(WsMessage::Binary(bytes))) => {
                if let Some(ws) = &mut self.ws {
                    ws.rtt_prober.on_non_pong_frame();
                }
                self.handle_binary_frame(&bytes).await;
            }
            Ok(Some(WsMessage::Pong(payload))) => {
                let update = {
                    let ws = self.ws.as_mut().expect("ws active during recv");
                    ws.rtt_prober.on_pong(&payload, std::time::Instant::now())
                };
                if update.changed {
                    self.publish_ws_metrics(Some((WsConnectionState::Connected, update.rtt_ms)));
                }
            }
            Ok(Some(WsMessage::Ping(_))) => {
                if let Some(ws) = &mut self.ws {
                    ws.rtt_prober.on_non_pong_frame();
                }
            }
            Ok(Some(WsMessage::Text(_))) => {
                self.handle_transient_disconnect(MutationUnknown::Protocol)
                    .await;
            }
            Ok(Some(WsMessage::Close(_))) | Ok(None) => {
                self.handle_transient_disconnect(MutationUnknown::Disconnected)
                    .await;
            }
            Err(_) => {
                self.handle_transient_disconnect(MutationUnknown::Read)
                    .await;
            }
        }
    }

    async fn handle_binary_frame(&mut self, raw: &[u8]) {
        let now_secs = (self.clock)();
        let decoded = match decode_server_frame_model(raw, &mut self.wire_buf, now_secs) {
            Ok(frame) => frame,
            Err(_) => {
                self.handle_transient_disconnect(MutationUnknown::Protocol)
                    .await;
                return;
            }
        };

        match decoded {
            DecodedServerFrame::Response { id, result } => {
                self.handle_response(id, result).await;
            }
            DecodedServerFrame::Push(decoded_event) => {
                let had_closed = self
                    .subscribers
                    .dispatch_event(decoded_event, &mut self.replay_cache);
                self.update_resync_schedule();
                if had_closed {
                    self.prune_caches();
                    self.sync_subscriptions_if_needed().await;
                    self.update_idle_deadline();
                }
            }
            DecodedServerFrame::SessionState {
                identity,
                entitlements,
            } => {
                let user_matches = self
                    .ws
                    .as_ref()
                    .is_some_and(|ws| ws.user_id == identity.user_id);
                if !user_matches {
                    self.handle_transient_disconnect(MutationUnknown::Protocol)
                        .await;
                    return;
                }
                self.auth.apply_live_identity(identity);
                self.entitlements_tx.send_if_modified(|current| {
                    if let Some(prev) = current
                        && (entitlements.revision < prev.revision || *prev == entitlements)
                    {
                        return false;
                    }
                    *current = Some(entitlements);
                    true
                });
            }
            DecodedServerFrame::AuthChallenge(challenge) => {
                self.handle_auth_challenge(challenge, now_secs);
            }
            DecodedServerFrame::Disconnected(reason) => {
                self.handle_server_disconnected(reason).await;
            }
        }
    }

    async fn handle_server_disconnected(&mut self, reason: wire::DisconnectReason) {
        match reason {
            wire::DisconnectReason::DeviceReplaced
            | wire::DisconnectReason::RefreshTokenReuse
            | wire::DisconnectReason::UserRevoked
            | wire::DisconnectReason::UserDisabled => {
                let ws_user_id = self.ws.as_ref().map(|ws| ws.user_id.clone());
                let invalidated = match ws_user_id {
                    Some(ref uid) => self.auth.invalidate_session_for_user(uid.as_str()).await,
                    None => false,
                };
                if invalidated {
                    let _ = self.entitlements_tx.send_replace(None);
                    let _ = self.session_rx.borrow_and_update();
                }
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
            }
            wire::DisconnectReason::TokenExpired => {
                self.auth.clear_cached_access_token();
                if let Some(ws) = self.ws.take() {
                    ws.stream.close().await;
                }
                self.handle_transient_disconnect(MutationUnknown::Authentication)
                    .await;
            }
            wire::DisconnectReason::SlowClient | wire::DisconnectReason::ServerShutdown => {
                if let Some(ws) = self.ws.take() {
                    ws.stream.close().await;
                }
                self.handle_transient_disconnect(MutationUnknown::Disconnected)
                    .await;
            }
            wire::DisconnectReason::ProtocolError => {
                if let Some(ws) = self.ws.take() {
                    ws.stream.close().await;
                }
                self.handle_transient_disconnect(MutationUnknown::Protocol)
                    .await;
            }
        }
    }

    async fn handle_response(
        &mut self,
        id: u32,
        result: Result<DecodedResponsePayload, wire::ErrorCode>,
    ) {
        let Some(pending) = self.pending_rpcs.remove(&id) else {
            return;
        };
        let mut needs_resync = false;
        match pending.waiter {
            PendingWaiter::External(waiter) => {
                waiter.resolve(result);
            }
            PendingWaiter::Subscribe {
                sub_id,
                requested,
                reply,
            } => match decode_set_subscriptions_response(result) {
                Ok(ack) => {
                    let active: AHashSet<SubscriptionTopic> = ack.accepted.into_iter().collect();
                    self.ws
                        .as_mut()
                        .expect("ws active during response")
                        .active_topics = active.clone();
                    let rejected_match = ack
                        .rejected
                        .iter()
                        .find(|(topic, _)| requested.contains(topic))
                        .map(|(_, err)| err.clone());
                    for (rej_topic, rej_err) in ack.rejected {
                        if !requested.contains(&rej_topic) {
                            self.subscribers
                                .close_for_topic(&rej_topic, map_error_to_close_reason(&rej_err));
                        }
                    }
                    if let Some(err) = rejected_match {
                        self.subscribers.remove(sub_id);
                        self.subscribers.set_live_for_active(&active);
                        let _ = reply.send(Err(err));
                        needs_resync = true;
                    } else if requested.iter().all(|t| active.contains(t)) {
                        if self.subscribers.contains(sub_id) {
                            let _ = self
                                .subscribers
                                .replay_for_subscriber(sub_id, &self.replay_cache);
                            self.replay_cache.retain_topics(&active);
                            self.subscribers.set_live_for_active(&active);
                            self.update_resync_schedule();
                            let _ = reply.send(Ok(()));
                        } else {
                            self.subscribers.set_live_for_active(&active);
                            let _ = reply.send(Err(KytrixError::Cancelled));
                            needs_resync = true;
                        }
                    } else {
                        self.subscribers.remove(sub_id);
                        self.subscribers.set_live_for_active(&active);
                        let _ = reply.send(Err(protocol_err("subscription topic not confirmed")));
                        needs_resync = true;
                    }
                }
                Err(err) => {
                    self.subscribers.remove(sub_id);
                    let _ = reply.send(Err(err));
                    needs_resync = true;
                }
            },
            PendingWaiter::InternalSync => match decode_set_subscriptions_response(result) {
                Ok(ack) => {
                    let active: AHashSet<SubscriptionTopic> = ack.accepted.into_iter().collect();
                    self.ws
                        .as_mut()
                        .expect("ws active during response")
                        .active_topics = active.clone();
                    for (rej_topic, rej_err) in ack.rejected {
                        self.subscribers
                            .close_for_topic(&rej_topic, map_error_to_close_reason(&rej_err));
                    }
                    self.replay_cache.retain_topics(&active);
                    self.subscribers.set_live_for_active(&active);
                }
                Err(KytrixError::EntitlementRequired | KytrixError::QuotaExceeded) => {
                    self.subscribers
                        .close_all(StreamCloseReason::EntitlementRequired);
                }
                Err(_) => {
                    self.handle_transient_disconnect(MutationUnknown::Protocol)
                        .await;
                    return;
                }
            },
            PendingWaiter::Reauthenticate { nonce } => match decode_reauthenticate_response(result)
            {
                Ok(()) => {
                    let ws = self.ws.as_mut().expect("ws active during response");
                    if ws.pending_reauth.as_ref().is_some_and(|r| r.nonce == nonce) {
                        ws.pending_reauth = None;
                    }
                }
                Err(KytrixError::Authentication) => {
                    let should_force_refresh = self
                        .ws
                        .as_mut()
                        .and_then(|ws| ws.pending_reauth.as_mut())
                        .filter(|reauth| reauth.nonce == nonce && !reauth.forced_refresh_attempted)
                        .map(|reauth| {
                            reauth.forced_refresh_attempted = true;
                            reauth.in_flight = true;
                            reauth.next_attempt_at = None;
                        })
                        .is_some();
                    if should_force_refresh {
                        self.auth.clear_cached_access_token();
                        self.spawn_reauth_token_fetch(nonce);
                    } else {
                        self.schedule_reauth_retry(nonce);
                    }
                }
                Err(_) => {
                    self.schedule_reauth_retry(nonce);
                }
            },
        }
        if needs_resync {
            self.prune_caches();
            self.sync_subscriptions_if_needed().await;
        }
        self.update_idle_deadline();
    }

    fn handle_auth_challenge(&mut self, challenge: DecodedAuthChallenge, now_secs: i64) {
        let now_ms = now_secs.saturating_mul(1_000);
        let remaining_ms = challenge
            .expires_at_ms
            .saturating_sub(now_ms)
            .clamp(0, MAX_AUTH_CHALLENGE_TTL_MS) as u64;
        let ttl = Duration::from_millis(remaining_ms)
            .saturating_add(self.config.auth_grace_period)
            .min(Duration::from_secs(MAX_AUTH_DEADLINE_SECS));
        let now = Instant::now();
        let deadline = now
            .checked_add(ttl)
            .unwrap_or_else(|| now + Duration::from_secs(60));
        let nonce = challenge.nonce;
        self.ws
            .as_mut()
            .expect("ws active during auth challenge")
            .pending_reauth = Some(PendingReauth {
            nonce: nonce.clone(),
            deadline,
            next_attempt_at: None,
            in_flight: true,
            forced_refresh_attempted: false,
        });
        self.spawn_reauth_token_fetch(nonce);
    }

    fn spawn_reauth_token_fetch(&self, nonce: SmolStr) {
        let auth = Arc::clone(&self.auth);
        let weak_tx = self.ctrl_tx.downgrade();
        let htu = self.endpoints.ws_dpop_htu();
        let clock = Arc::clone(&self.clock);
        self.runtime.spawn(async move {
            let outcome = match auth.access_token(WS_RENEWAL_EARLY_REFRESH_SECS).await {
                Ok((token, dpop_key)) => {
                    let proof = dpop_key.sign_proof(
                        "GET",
                        htu.as_str(),
                        Some(token.as_str()),
                        Some(nonce.as_str()),
                        clock(),
                    );
                    Ok((token, proof))
                }
                Err(err) => Err(err),
            };
            if let Some(tx) = weak_tx.upgrade() {
                let _ = tx.send(InternalEvent::ReauthTokenReady { nonce, outcome });
            }
        });
    }

    async fn handle_reauth_token_ready(
        &mut self,
        nonce: SmolStr,
        outcome: Result<(Zeroizing<String>, String), KytrixError>,
    ) {
        let matches_pending = self
            .ws
            .as_ref()
            .is_some_and(|ws| ws.pending_reauth.as_ref().is_some_and(|r| r.nonce == nonce));
        if !matches_pending {
            return;
        }

        match outcome {
            Ok((token, proof)) => {
                let id = self.id_gen.next_id();
                match encode_reauthenticate(id, &token, proof) {
                    Ok(frame) => {
                        self.send_pending_rpc(id, frame, PendingWaiter::Reauthenticate { nonce })
                            .await;
                    }
                    Err(_) => {
                        self.schedule_reauth_retry(nonce);
                    }
                }
            }
            Err(KytrixError::NotSignedIn | KytrixError::Authentication) => {
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
            }
            Err(_) => {
                self.schedule_reauth_retry(nonce);
            }
        }
    }

    fn schedule_reauth_retry(&mut self, nonce: SmolStr) {
        let now = Instant::now();
        if let Some(reauth) = self
            .ws
            .as_mut()
            .and_then(|ws| ws.pending_reauth.as_mut())
            .filter(|reauth| reauth.nonce == nonce)
        {
            reauth.in_flight = false;
            reauth.next_attempt_at =
                Some((now + self.config.auth_retry_delay).min(reauth.deadline));
        }
    }

    async fn on_auth_session_changed(&mut self) {
        let next = self.session_rx.borrow_and_update().clone();
        match next {
            AuthSessionState::SignedIn(identity) => {
                let user_changed = self
                    .ws
                    .as_ref()
                    .is_some_and(|ws| ws.user_id != identity.user_id);
                if user_changed {
                    let _ = self.entitlements_tx.send_replace(None);
                    self.disconnect_fatal(
                        RpcFailure::Rejected(KytrixError::AccountChanged),
                        StreamCloseReason::Authentication,
                    )
                    .await;
                }
            }
            AuthSessionState::SignedOut
            | AuthSessionState::RefreshOutcomeUnknown
            | AuthSessionState::Invalidated => {
                let _ = self.entitlements_tx.send_replace(None);
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
            }
        }
    }

    async fn on_proxy_table_changed(&mut self) {
        let _ = self.proxy_rx.borrow_and_update();
        let Some(ws) = self.ws.as_mut() else {
            return;
        };
        match self.transport.router().check_route(
            &ROUTE_KEY_KYTRIX,
            &self.endpoints.ws_url,
            &ws.route,
        ) {
            RouteCheck::Unchanged => {}
            RouteCheck::MetadataUpdated(next) => {
                ws.route = next;
            }
            RouteCheck::Changed => {
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::RouteChanged),
                    StreamCloseReason::RouteChanged,
                )
                .await;
            }
        }
    }

    async fn handle_transient_disconnect(&mut self, reason: MutationUnknown) {
        self.ws = None;
        self.resync_at = None;
        self.replay_cache.clear();
        self.fail_all_pending(RpcFailure::Unknown(reason));

        if !self.subscribers.is_empty() {
            self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
            let delay = compute_reconnect_delay(&self.config, self.reconnect_attempt);
            self.subscribers.set_all_state(StreamState::Reconnecting {
                attempt: self.reconnect_attempt,
            });
            self.reconnect_at = Some(Instant::now() + delay);
            self.publish_ws_metrics(Some((WsConnectionState::Reconnecting, None)));
        } else {
            self.publish_ws_metrics(None);
        }
    }

    async fn disconnect_fatal(
        &mut self,
        rpc_failure: RpcFailure,
        stream_reason: StreamCloseReason,
    ) {
        if let Some(ws) = self.ws.take() {
            ws.stream.close().await;
        }
        self.publish_ws_metrics(None);
        self.replay_cache.clear();
        self.reconnect_at = None;
        self.reconnect_attempt = 0;
        self.resync_at = None;
        self.fail_all_pending(rpc_failure);
        self.subscribers.close_all(stream_reason);
    }

    fn fail_all_pending(&mut self, failure: RpcFailure) {
        for (_, pending) in self.pending_rpcs.drain() {
            match pending.waiter {
                PendingWaiter::External(waiter) => waiter.fail(failure.clone()),
                PendingWaiter::Subscribe { sub_id, reply, .. } => {
                    self.subscribers.remove(sub_id);
                    let _ = reply.send(Err(failure.clone().into_kytrix_error()));
                }
                PendingWaiter::InternalSync | PendingWaiter::Reauthenticate { .. } => {}
            }
        }
    }

    fn update_idle_deadline(&mut self) {
        let Some(ws) = &mut self.ws else {
            return;
        };
        if self.pending_rpcs.is_empty() && self.subscribers.is_empty() {
            if ws.idle_deadline.is_none() {
                ws.idle_deadline = Some(Instant::now() + self.config.idle_grace);
            }
        } else {
            ws.idle_deadline = None;
        }
    }

    fn next_timer_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let mut consider = |t: Instant| {
            earliest = Some(match earliest {
                Some(cur) => cur.min(t),
                None => t,
            });
        };

        for pending in self.pending_rpcs.values() {
            consider(pending.deadline);
        }
        if let Some(ws) = &self.ws {
            if let Some(idle) = ws.idle_deadline {
                consider(idle);
            }
            if let Some(rtt_deadline) = ws.rtt_prober.next_deadline() {
                consider(Instant::from_std(rtt_deadline));
            }
            if let Some(reauth) = &ws.pending_reauth {
                consider(reauth.deadline);
                if let Some(retry_at) = reauth.next_attempt_at {
                    consider(retry_at);
                }
            }
        }
        if let Some(reconnect_at) = self.reconnect_at {
            consider(reconnect_at);
        }
        if let Some(resync_at) = self.resync_at {
            consider(resync_at);
        }
        earliest
    }

    async fn on_timer_tick(&mut self, now: Instant) {
        let expired_ids: Vec<u32> = self
            .pending_rpcs
            .iter()
            .filter_map(|(&id, p)| (p.deadline <= now).then_some(id))
            .collect();
        let mut had_subscribe_timeout = false;
        for id in expired_ids {
            let pending = self
                .pending_rpcs
                .remove(&id)
                .expect("expired id present in pending_rpcs");
            match pending.waiter {
                PendingWaiter::External(waiter) => {
                    waiter.fail(RpcFailure::Unknown(MutationUnknown::Timeout));
                }
                PendingWaiter::Subscribe { sub_id, reply, .. } => {
                    self.subscribers.remove(sub_id);
                    let _ = reply.send(Err(KytrixError::Timeout));
                    had_subscribe_timeout = true;
                }
                PendingWaiter::InternalSync => {
                    self.handle_transient_disconnect(MutationUnknown::Timeout)
                        .await;
                    return;
                }
                PendingWaiter::Reauthenticate { nonce } => {
                    self.schedule_reauth_retry(nonce);
                }
            }
        }

        if had_subscribe_timeout {
            self.prune_caches();
            self.sync_subscriptions_if_needed().await;
            if self.ws.is_none() {
                return;
            }
        }

        if self.resync_at.is_some_and(|t| t <= now) {
            self.resync_at = None;
            let had_closed = self.subscribers.resync_gapped(&self.replay_cache);
            if had_closed {
                self.prune_caches();
                self.sync_subscriptions_if_needed().await;
                if self.ws.is_none() {
                    return;
                }
            }
            self.update_resync_schedule();
        }

        self.update_idle_deadline();

        let idle_expired = self
            .ws
            .as_ref()
            .and_then(|ws| ws.idle_deadline)
            .is_some_and(|d| d <= now);
        if idle_expired {
            self.ws
                .take()
                .expect("ws present when idle_expired")
                .stream
                .close()
                .await;
            self.publish_ws_metrics(None);
            self.replay_cache.clear();
            self.resync_at = None;
            return;
        }

        while let Some((action, update)) = self
            .ws
            .as_mut()
            .map(|ws| ws.rtt_prober.poll_action(now.into_std()))
        {
            if update.changed {
                self.publish_ws_metrics(Some((WsConnectionState::Connected, update.rtt_ms)));
            }
            match action {
                WsRttAction::SendPing(token) => {
                    let sent = self
                        .ws
                        .as_mut()
                        .expect("ws present for ping")
                        .stream
                        .send_ping(Bytes::copy_from_slice(&token), &self.shutdown)
                        .await;
                    if sent.is_ok() {
                        if let Some(ws) = self.ws.as_mut() {
                            ws.rtt_prober
                                .mark_ping_sent(token, std::time::Instant::now());
                        }
                    } else {
                        if let Some(ws) = self.ws.as_mut() {
                            ws.rtt_prober.on_ping_send_failed(std::time::Instant::now());
                        }
                        self.handle_transient_disconnect(MutationUnknown::Write)
                            .await;
                        return;
                    }
                }
                WsRttAction::DeadConnection => {
                    self.handle_transient_disconnect(MutationUnknown::Timeout)
                        .await;
                    return;
                }
                WsRttAction::None | WsRttAction::TriggerFallbackProbe => break,
            }
        }

        let reauth_action = self.ws.as_mut().and_then(|ws| {
            let reauth = ws.pending_reauth.as_mut()?;
            if now >= reauth.deadline {
                Some(ReauthTimerAction::Expired)
            } else if !reauth.in_flight && reauth.next_attempt_at.is_some_and(|t| t <= now) {
                reauth.in_flight = true;
                reauth.next_attempt_at = None;
                Some(ReauthTimerAction::Retry(reauth.nonce.clone()))
            } else {
                None
            }
        });
        match reauth_action {
            Some(ReauthTimerAction::Expired) => {
                self.disconnect_fatal(
                    RpcFailure::Unknown(MutationUnknown::Authentication),
                    StreamCloseReason::Authentication,
                )
                .await;
                return;
            }
            Some(ReauthTimerAction::Retry(nonce)) => {
                self.spawn_reauth_token_fetch(nonce);
            }
            None => {}
        }

        if self.reconnect_at.is_some_and(|t| t <= now) {
            self.reconnect_at = None;
            match self.connect_now().await {
                Ok(()) => {
                    self.sync_subscriptions_if_needed().await;
                }
                Err(
                    KytrixError::NotSignedIn
                    | KytrixError::Authentication
                    | KytrixError::AccountChanged,
                ) => {
                    self.subscribers
                        .close_all(StreamCloseReason::Authentication);
                }
                Err(KytrixError::RouteChanged) => {}
                Err(_) => {
                    self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
                    let delay = compute_reconnect_delay(&self.config, self.reconnect_attempt);
                    self.subscribers.set_all_state(StreamState::Reconnecting {
                        attempt: self.reconnect_attempt,
                    });
                    self.reconnect_at = Some(Instant::now() + delay);
                }
            }
        }
    }
}

fn map_error_to_close_reason(err: &KytrixError) -> StreamCloseReason {
    match err {
        KytrixError::EntitlementRequired | KytrixError::QuotaExceeded => {
            StreamCloseReason::EntitlementRequired
        }
        KytrixError::Authentication | KytrixError::NotSignedIn => StreamCloseReason::Authentication,
        _ => StreamCloseReason::Protocol,
    }
}

enum ReauthTimerAction {
    Expired,
    Retry(SmolStr),
}

async fn recv_live(
    ws: &mut Option<LiveConnection>,
    cancel: &CancellationToken,
) -> Result<Option<WsMessage>, TransportError> {
    ws.as_mut()
        .expect("guarded by ws.is_some()")
        .stream
        .recv(cancel)
        .await
}

pub(crate) fn compute_reconnect_delay(config: &KytrixClientConfig, attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(16);
    let factor = 1u32 << shift;
    let base = config
        .reconnect_base
        .saturating_mul(factor)
        .min(config.reconnect_max);
    let base_nanos = base.as_nanos();
    let jitter_span = base_nanos / 5;
    if jitter_span == 0 {
        return base;
    }
    let span_u64 = jitter_span.saturating_mul(2).min(u128::from(u64::MAX)) as u64;
    let offset = u128::from(rand::rng().random_range(0..=span_u64));
    let jittered = base_nanos
        .saturating_sub(jitter_span)
        .saturating_add(offset);
    let min_nanos = config.reconnect_base.as_nanos();
    let max_nanos = config.reconnect_max.as_nanos().max(min_nanos);
    let bounded = jittered.clamp(min_nanos, max_nanos);
    Duration::from_nanos(bounded.min(u128::from(u64::MAX)) as u64)
}
