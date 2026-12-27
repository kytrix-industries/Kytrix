use std::{
    collections::VecDeque,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ahash::AHashMap;
use bytes::Bytes;
use data_core::{
    stream::{
        DataStream, PushOutcome, StreamCloseReason, StreamProducer, StreamState,
        data_stream_channel,
    },
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use http::HeaderMap;
use market_model::{
    error::MarketError,
    venue::{VenueId, VenueMask},
};
use parking_lot::{Mutex, RwLock};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    runtime::Handle,
    sync::{Notify, mpsc, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::TransportHub,
    proxy::router::{ProxyRouter, ProxyRouterEvent, ResolvedRoute, RouteCheck, RouteKey},
    rtt::{RttFilter, WsRttAction, WsRttCapability, WsRttConfig, WsRttProber},
    ws::{WsMessage, WsStream},
};
use url::Url;

const SESSION_SEND_CAPACITY: usize = 256;
const MAX_SESSION_SUBSCRIPTIONS: usize = 4096;
const DEFAULT_IDLE_SESSION_TIMEOUT: Duration = Duration::from_secs(60);
const EXTERNAL_OWNER_ID: u64 = 0;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct WsConnKey {
    pub venue: VenueId,
    pub scope: SmolStr,
    pub url: SmolStr,
}

pub(crate) const fn encode_close_reason(reason: StreamCloseReason) -> u8 {
    match reason {
        StreamCloseReason::Completed => 0,
        StreamCloseReason::Cancelled => 1,
        StreamCloseReason::Disconnected => 2,
        StreamCloseReason::Authentication => 3,
        StreamCloseReason::EntitlementRequired => 4,
        StreamCloseReason::RouteChanged => 5,
        StreamCloseReason::ResyncFailed => 6,
        StreamCloseReason::Protocol => 7,
        StreamCloseReason::ServiceClosed => 8,
    }
}

pub(crate) const fn decode_close_reason(raw: u8) -> StreamCloseReason {
    match raw {
        0 => StreamCloseReason::Completed,
        1 => StreamCloseReason::Cancelled,
        2 => StreamCloseReason::Disconnected,
        3 => StreamCloseReason::Authentication,
        4 => StreamCloseReason::EntitlementRequired,
        5 => StreamCloseReason::RouteChanged,
        6 => StreamCloseReason::ResyncFailed,
        7 => StreamCloseReason::Protocol,
        8 => StreamCloseReason::ServiceClosed,
        _ => StreamCloseReason::Cancelled,
    }
}

#[derive(Clone)]
pub struct KeepaliveSpec {
    pub interval: Duration,
    pub send_while_active: bool,
    pub payload: WsMessage,
    pub expect_response: Option<WsMessage>,
    pub response_timeout: Option<Duration>,
}

impl KeepaliveSpec {
    pub fn new(interval: Duration, send_while_active: bool, payload: WsMessage) -> Self {
        Self {
            interval,
            send_while_active,
            payload,
            expect_response: None,
            response_timeout: None,
        }
    }

    pub fn with_expected_response(mut self, response: WsMessage, timeout: Duration) -> Self {
        self.expect_response = Some(response);
        self.response_timeout = Some(timeout);
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconnectPolicy {
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_delay: Duration::from_millis(250),
            max_delay: Duration::from_secs(8),
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    pub fn delay_for_attempt(self, attempt: u32) -> Duration {
        let shift = attempt.min(16);
        let factor = 1u32 << shift;
        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }

    pub fn delay_for_attempt_jittered(self, attempt: u32, prng: &mut u64) -> Duration {
        let base = self.delay_for_attempt(attempt);
        if base.is_zero() {
            return Duration::ZERO;
        }
        let base_us = base.as_micros();
        if base_us > 0 {
            let min_us = base_us.saturating_mul(75) / 100;
            let max_us = base_us.min(self.max_delay.as_micros()).max(min_us);
            let span = max_us.saturating_sub(min_us).saturating_add(1);
            let offset = u128::from(next_prng_u64(prng)) % span;
            let us = u64::try_from(min_us.saturating_add(offset)).unwrap_or(u64::MAX);
            return Duration::from_micros(us);
        }
        base
    }

    pub const fn allows_attempt(self, attempt: u32) -> bool {
        match self.max_attempts {
            Some(max) => attempt < max,
            None => true,
        }
    }
}

fn next_prng_u64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub type WsMessageFilter = Arc<dyn Fn(&WsMessage) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct WsSubscribeOptions {
    pub capacity: usize,
    pub topic_key: Option<SmolStr>,
    pub subscribe_payload: Option<WsMessage>,
    pub unsubscribe_payload: Option<WsMessage>,
    pub filter: Option<WsMessageFilter>,
}

impl WsSubscribeOptions {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            topic_key: None,
            subscribe_payload: None,
            unsubscribe_payload: None,
            filter: None,
        }
    }

    pub fn with_topic(
        mut self,
        topic_key: impl Into<SmolStr>,
        subscribe_payload: WsMessage,
        unsubscribe_payload: Option<WsMessage>,
    ) -> Self {
        self.topic_key = Some(topic_key.into());
        self.subscribe_payload = Some(subscribe_payload);
        self.unsubscribe_payload = unsubscribe_payload;
        self
    }

    pub fn with_filter(mut self, filter: WsMessageFilter) -> Self {
        self.filter = Some(filter);
        self
    }
}

struct RegisterRequest {
    id: u64,
    topic_key: Option<SmolStr>,
    subscribe_payload: Option<WsMessage>,
    unsubscribe_payload: Option<WsMessage>,
    filter: Option<WsMessageFilter>,
    producer: StreamProducer<WsMessage>,
}

enum SubControlOp {
    Register(RegisterRequest),
    Unregister { id: u64 },
}

struct SubOpsQueue {
    closed: bool,
    active_count: usize,
    ops: VecDeque<SubControlOp>,
}

impl SubOpsQueue {
    fn new() -> Self {
        Self {
            closed: false,
            active_count: 0,
            ops: VecDeque::new(),
        }
    }
}

struct SendCmd {
    msg: WsMessage,
    reply: oneshot::Sender<Result<(), MarketError>>,
}

struct TopicEntry {
    refcount: usize,
    subscribe_payload: Option<WsMessage>,
    unsubscribe_payload: Option<WsMessage>,
}

struct RegisteredSub {
    id: u64,
    topic_key: Option<SmolStr>,
    unkeyed_resubscribe: Option<WsMessage>,
    unkeyed_unsubscribe: Option<WsMessage>,
    filter: Option<WsMessageFilter>,
    producer: StreamProducer<WsMessage>,
    in_gap: bool,
}

struct SubRegistry {
    subs: Vec<RegisteredSub>,
    topics: AHashMap<SmolStr, TopicEntry>,
    match_scratch: Vec<usize>,
    dead_scratch: Vec<u64>,
}

impl SubRegistry {
    fn new() -> Self {
        Self {
            subs: Vec::new(),
            topics: AHashMap::new(),
            match_scratch: Vec::new(),
            dead_scratch: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.subs.is_empty()
    }

    fn register(&mut self, req: RegisterRequest) -> Option<WsMessage> {
        let RegisterRequest {
            id,
            topic_key,
            subscribe_payload,
            unsubscribe_payload,
            filter,
            producer,
        } = req;
        let (wire_payload, unkeyed_resubscribe, unkeyed_unsubscribe) = match &topic_key {
            Some(key) => {
                let wire = match self.topics.get_mut(key) {
                    Some(entry) => {
                        entry.refcount = entry.refcount.saturating_add(1);
                        if entry.subscribe_payload.is_none() && subscribe_payload.is_some() {
                            entry.subscribe_payload = subscribe_payload;
                        }
                        if entry.unsubscribe_payload.is_none() && unsubscribe_payload.is_some() {
                            entry.unsubscribe_payload = unsubscribe_payload;
                        }
                        None
                    }
                    None => {
                        let wire = subscribe_payload.clone();
                        self.topics.insert(
                            key.clone(),
                            TopicEntry {
                                refcount: 1,
                                subscribe_payload,
                                unsubscribe_payload,
                            },
                        );
                        wire
                    }
                };
                (wire, None, None)
            }
            None => (
                subscribe_payload.clone(),
                subscribe_payload,
                unsubscribe_payload,
            ),
        };

        self.subs.push(RegisteredSub {
            id,
            topic_key,
            unkeyed_resubscribe,
            unkeyed_unsubscribe,
            filter,
            producer,
            in_gap: false,
        });

        wire_payload
    }

    fn unregister(&mut self, id: u64) -> Option<WsMessage> {
        let pos = self.subs.iter().position(|sub| sub.id == id)?;
        let removed = self.subs.swap_remove(pos);
        if let Some(key) = removed.topic_key {
            if let Some(entry) = self.topics.get_mut(&key) {
                entry.refcount = entry.refcount.saturating_sub(1);
                if entry.refcount == 0 {
                    return self.topics.remove(&key).and_then(|e| e.unsubscribe_payload);
                }
            }
            None
        } else {
            removed.unkeyed_unsubscribe
        }
    }

    fn set_all_state(&mut self, state: StreamState) {
        let clear_gap = matches!(state, StreamState::Live);
        for sub in &mut self.subs {
            if clear_gap {
                sub.in_gap = false;
            }
            sub.producer.set_state(state);
        }
    }

    fn mark_all_gap(&mut self) {
        for sub in &mut self.subs {
            sub.in_gap = true;
            sub.producer.mark_gap();
        }
    }

    fn collect_resubscribe_payloads(&self) -> Vec<WsMessage> {
        let mut payloads = Vec::with_capacity(self.topics.len() + self.subs.len());
        for entry in self.topics.values() {
            if let Some(payload) = &entry.subscribe_payload {
                payloads.push(payload.clone());
            }
        }
        for sub in &self.subs {
            if sub.topic_key.is_none()
                && let Some(payload) = &sub.unkeyed_resubscribe
            {
                payloads.push(payload.clone());
            }
        }
        payloads
    }

    fn fan_out(&mut self, msg: WsMessage, pending_unsubs: &mut Vec<WsMessage>) {
        if self.subs.is_empty() {
            return;
        }
        if self.subs.len() == 1 {
            let matched = self.subs[0].filter.as_ref().is_none_or(|f| f(&msg));
            if !matched {
                return;
            }
            match self.subs[0].producer.try_push(msg) {
                PushOutcome::Delivered => {
                    if self.subs[0].in_gap {
                        self.subs[0].in_gap = false;
                        self.subs[0].producer.set_state(StreamState::Live);
                    }
                }
                PushOutcome::BackpressureGap => {
                    self.subs[0].in_gap = true;
                }
                PushOutcome::Closed => {
                    let id = self.subs[0].id;
                    if let Some(unsub) = self.unregister(id) {
                        pending_unsubs.push(unsub);
                    }
                }
            }
            return;
        }

        self.match_scratch.clear();
        for (idx, sub) in self.subs.iter().enumerate() {
            if sub.filter.as_ref().is_none_or(|f| f(&msg)) {
                self.match_scratch.push(idx);
            }
        }
        let Some((&last_idx, init_indices)) = self.match_scratch.split_last() else {
            return;
        };

        self.dead_scratch.clear();
        for &idx in init_indices {
            let sub = &mut self.subs[idx];
            match sub.producer.try_push(msg.clone()) {
                PushOutcome::Delivered => {
                    if sub.in_gap {
                        sub.in_gap = false;
                        sub.producer.set_state(StreamState::Live);
                    }
                }
                PushOutcome::BackpressureGap => {
                    sub.in_gap = true;
                }
                PushOutcome::Closed => {
                    self.dead_scratch.push(sub.id);
                }
            }
        }
        let last_sub = &mut self.subs[last_idx];
        match last_sub.producer.try_push(msg) {
            PushOutcome::Delivered => {
                if last_sub.in_gap {
                    last_sub.in_gap = false;
                    last_sub.producer.set_state(StreamState::Live);
                }
            }
            PushOutcome::BackpressureGap => {
                last_sub.in_gap = true;
            }
            PushOutcome::Closed => {
                self.dead_scratch.push(last_sub.id);
            }
        }

        for i in 0..self.dead_scratch.len() {
            let id = self.dead_scratch[i];
            if let Some(unsub) = self.unregister(id) {
                pending_unsubs.push(unsub);
            }
        }
    }

    fn close_all(&mut self, reason: StreamCloseReason) {
        self.topics.clear();
        for sub in self.subs.drain(..) {
            sub.producer.close(reason);
        }
    }
}

pub struct WsSession {
    key: WsConnKey,
    route_key: RouteKey,
    url: Url,
    active_route: Arc<Mutex<ResolvedRoute>>,
    close_reason: Arc<AtomicU8>,
    send_tx: mpsc::Sender<SendCmd>,
    sub_ops: Arc<Mutex<SubOpsQueue>>,
    sub_notify: Arc<Notify>,
    cancel: CancellationToken,
    next_sub_id: AtomicU64,
}

pub struct WsSubscription {
    stream: DataStream<WsMessage>,
    guard: WsSubscriptionGuard,
}

impl WsSubscription {
    pub fn into_parts(self) -> (DataStream<WsMessage>, WsSubscriptionGuard) {
        (self.stream, self.guard)
    }

    pub fn stream_mut(&mut self) -> &mut DataStream<WsMessage> {
        &mut self.stream
    }
}

pub struct WsSubscriptionGuard {
    id: u64,
    sub_ops: Arc<Mutex<SubOpsQueue>>,
    sub_notify: Arc<Notify>,
}

impl Drop for WsSubscriptionGuard {
    fn drop(&mut self) {
        let mut queue = self.sub_ops.lock();
        queue.active_count = queue.active_count.saturating_sub(1);
        if queue.closed {
            return;
        }
        if let Some(pos) = queue
            .ops
            .iter()
            .position(|op| matches!(op, SubControlOp::Register(reg) if reg.id == self.id))
        {
            queue.ops.remove(pos);
            return;
        }
        queue
            .ops
            .push_back(SubControlOp::Unregister { id: self.id });
        drop(queue);
        self.sub_notify.notify_one();
    }
}

impl WsSession {
    pub fn key(&self) -> &WsConnKey {
        &self.key
    }

    pub fn active_route(&self) -> ResolvedRoute {
        self.active_route.lock().clone()
    }

    pub fn is_closed(&self) -> bool {
        self.cancel.is_cancelled() || self.send_tx.is_closed()
    }

    pub fn close_with_reason(&self, reason: StreamCloseReason) {
        self.close_reason
            .store(encode_close_reason(reason), Ordering::Release);
        self.cancel.cancel();
    }

    pub fn close(&self) {
        self.cancel.cancel();
    }

    pub async fn send(&self, msg: WsMessage) -> Result<(), MarketError> {
        let (tx, rx) = oneshot::channel();
        let cmd = SendCmd { msg, reply: tx };
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Err(MarketError::ServiceClosed),
            res = self.send_tx.send(cmd) => {
                if res.is_err() {
                    return Err(MarketError::ServiceClosed);
                }
            }
        }
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(MarketError::ServiceClosed),
            res = rx => res.unwrap_or(Err(MarketError::ServiceClosed)),
        }
    }

    pub fn subscribe(
        &self,
        capacity: usize,
        resubscribe_payload: Option<WsMessage>,
        unsubscribe_payload: Option<WsMessage>,
    ) -> Result<WsSubscription, MarketError> {
        self.subscribe_with_options(WsSubscribeOptions {
            capacity,
            topic_key: None,
            subscribe_payload: resubscribe_payload,
            unsubscribe_payload,
            filter: None,
        })
    }

    pub fn subscribe_with_options(
        &self,
        options: WsSubscribeOptions,
    ) -> Result<WsSubscription, MarketError> {
        let mut queue = self.sub_ops.lock();
        if queue.closed || self.is_closed() {
            return Err(MarketError::ServiceClosed);
        }
        if queue.active_count >= MAX_SESSION_SUBSCRIPTIONS {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("websocket session subscription limit reached"),
            });
        }
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (producer, stream) = data_stream_channel(options.capacity);
        queue.active_count += 1;
        queue.ops.push_back(SubControlOp::Register(RegisterRequest {
            id,
            topic_key: options.topic_key,
            subscribe_payload: options.subscribe_payload,
            unsubscribe_payload: options.unsubscribe_payload,
            filter: options.filter,
            producer,
        }));
        drop(queue);
        self.sub_notify.notify_one();
        Ok(WsSubscription {
            stream,
            guard: WsSubscriptionGuard {
                id,
                sub_ops: Arc::clone(&self.sub_ops),
                sub_notify: Arc::clone(&self.sub_notify),
            },
        })
    }
}

impl Drop for WsSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct TrackedMetric {
    owner_id: u64,
    venue: Option<VenueId>,
    metric: WsConnectionMetrics,
}

struct TrackerInner {
    entries: Vec<TrackedMetric>,
    idle_probes: [Option<WsConnectionMetrics>; VenueId::ALL.len()],
    venue_epochs: [u64; VenueId::ALL.len()],
    last_published: Arc<[WsConnectionMetrics]>,
}

struct WsMetricsTracker {
    inner: Mutex<TrackerInner>,
    tx: watch::Sender<Arc<[WsConnectionMetrics]>>,
}

impl WsMetricsTracker {
    fn new() -> Self {
        let initial: Arc<[WsConnectionMetrics]> = Arc::from([]);
        let (tx, _) = watch::channel(Arc::clone(&initial));
        Self {
            inner: Mutex::new(TrackerInner {
                entries: Vec::new(),
                idle_probes: std::array::from_fn(|_| None),
                venue_epochs: [1; VenueId::ALL.len()],
                last_published: initial,
            }),
            tx,
        }
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[WsConnectionMetrics]>> {
        self.tx.subscribe()
    }

    fn publish_locked(inner: &mut TrackerInner, tx: &watch::Sender<Arc<[WsConnectionMetrics]>>) {
        let mut active_mask = VenueMask::EMPTY;
        for entry in &inner.entries {
            if entry.metric.kind == WsMetricKind::ActiveStream
                && let Some(venue) = entry
                    .venue
                    .or_else(|| venue_from_metric_id(&entry.metric.id))
            {
                active_mask.insert(venue);
            }
        }
        let mut list = Vec::with_capacity(inner.entries.len() + VenueId::ALL.len());
        for entry in &inner.entries {
            list.push(entry.metric.clone());
        }
        let mut added_probe = false;
        for (idx, probe) in inner.idle_probes.iter().enumerate() {
            let venue = VenueId::ALL[idx];
            if !active_mask.contains(venue)
                && let Some(metric) = probe
            {
                list.push(metric.clone());
                added_probe = true;
            }
        }
        if added_probe {
            list.sort_by(|a, b| a.id.cmp(&b.id));
        }
        if !metrics_slice_semantically_eq(&list, &inner.last_published) {
            let next: Arc<[WsConnectionMetrics]> = Arc::from(list);
            inner.last_published = Arc::clone(&next);
            let _ = tx.send_replace(next);
        }
    }

    fn upsert_session(
        &self,
        session_id: u64,
        venue: VenueId,
        venue_epoch: u64,
        metric: WsConnectionMetrics,
    ) {
        let mut guard = self.inner.lock();
        if venue_epoch < guard.venue_epochs[venue as usize] {
            return;
        }
        match guard
            .entries
            .binary_search_by(|e| e.metric.id.cmp(&metric.id))
        {
            Ok(idx) => {
                let existing = &mut guard.entries[idx];
                if existing.owner_id > session_id {
                    return;
                }
                let unchanged = existing.owner_id == session_id
                    && metric_semantically_eq(&existing.metric, &metric);
                existing.owner_id = session_id;
                existing.venue = Some(venue);
                existing.metric = metric;
                if unchanged {
                    return;
                }
            }
            Err(idx) => {
                guard.entries.insert(
                    idx,
                    TrackedMetric {
                        owner_id: session_id,
                        venue: Some(venue),
                        metric,
                    },
                );
            }
        }
        Self::publish_locked(&mut guard, &self.tx);
    }

    fn remove_session(&self, id: &str, session_id: u64) {
        let mut guard = self.inner.lock();
        if let Ok(idx) = guard
            .entries
            .binary_search_by(|e| e.metric.id.as_str().cmp(id))
            && guard.entries[idx].owner_id == session_id
        {
            guard.entries.remove(idx);
            Self::publish_locked(&mut guard, &self.tx);
        }
    }

    fn upsert_external(&self, metric: WsConnectionMetrics) {
        let mut guard = self.inner.lock();
        let venue = venue_from_metric_id(&metric.id);
        match guard
            .entries
            .binary_search_by(|e| e.metric.id.cmp(&metric.id))
        {
            Ok(idx) => {
                let existing = &mut guard.entries[idx];
                let unchanged = existing.owner_id == EXTERNAL_OWNER_ID
                    && metric_semantically_eq(&existing.metric, &metric);
                existing.owner_id = EXTERNAL_OWNER_ID;
                existing.venue = venue;
                existing.metric = metric;
                if unchanged {
                    return;
                }
            }
            Err(idx) => {
                guard.entries.insert(
                    idx,
                    TrackedMetric {
                        owner_id: EXTERNAL_OWNER_ID,
                        venue,
                        metric,
                    },
                );
            }
        }
        Self::publish_locked(&mut guard, &self.tx);
    }

    fn remove_external(&self, id: &str) {
        let mut guard = self.inner.lock();
        if let Ok(idx) = guard
            .entries
            .binary_search_by(|e| e.metric.id.as_str().cmp(id))
        {
            guard.entries.remove(idx);
            Self::publish_locked(&mut guard, &self.tx);
        }
    }

    fn upsert_idle_probe_checked(
        &self,
        venue: VenueId,
        expected_epoch: Option<u64>,
        metric: WsConnectionMetrics,
    ) {
        let mut guard = self.inner.lock();
        if let Some(expected) = expected_epoch
            && guard.venue_epochs[venue as usize] != expected
        {
            return;
        }
        if let Some(existing) = &mut guard.idle_probes[venue as usize]
            && metric_semantically_eq(existing, &metric)
        {
            existing.updated_at = metric.updated_at;
            return;
        }
        guard.idle_probes[venue as usize] = Some(metric);
        Self::publish_locked(&mut guard, &self.tx);
    }

    fn remove_idle_probe(&self, venue: VenueId) {
        let mut guard = self.inner.lock();
        if guard.idle_probes[venue as usize].take().is_some() {
            Self::publish_locked(&mut guard, &self.tx);
        }
    }

    fn has_active_stream(&self, venue: VenueId) -> bool {
        let guard = self.inner.lock();
        guard.entries.iter().any(|entry| {
            entry.metric.kind == WsMetricKind::ActiveStream
                && entry
                    .venue
                    .or_else(|| venue_from_metric_id(&entry.metric.id))
                    == Some(venue)
        })
    }

    fn remove_venue(&self, venue: VenueId, next_epoch: u64) {
        let mut guard = self.inner.lock();
        guard.venue_epochs[venue as usize] = next_epoch;
        let prev_len = guard.entries.len();
        guard.entries.retain(|entry| {
            entry
                .venue
                .or_else(|| venue_from_metric_id(&entry.metric.id))
                != Some(venue)
        });
        let had_idle = guard.idle_probes[venue as usize].take().is_some();
        if guard.entries.len() != prev_len || had_idle {
            Self::publish_locked(&mut guard, &self.tx);
        }
    }

    fn remove_all_sessions(&self) {
        let mut guard = self.inner.lock();
        let prev_len = guard.entries.len();
        guard
            .entries
            .retain(|entry| entry.owner_id == EXTERNAL_OWNER_ID);
        if guard.entries.len() != prev_len {
            Self::publish_locked(&mut guard, &self.tx);
        }
    }
}

fn venue_from_metric_id(id: &str) -> Option<VenueId> {
    let (prefix, _) = id.split_once(':')?;
    VenueId::ALL
        .into_iter()
        .find(|venue| venue.as_str() == prefix)
}

fn metric_semantically_eq(x: &WsConnectionMetrics, y: &WsConnectionMetrics) -> bool {
    x.id == y.id
        && x.label == y.label
        && x.short_label == y.short_label
        && x.scope == y.scope
        && x.kind == y.kind
        && x.state == y.state
        && x.rtt_ms == y.rtt_ms
}

fn metrics_slice_semantically_eq(a: &[WsConnectionMetrics], b: &[WsConnectionMetrics]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| metric_semantically_eq(x, y))
}

fn venue_metric_labels(venue: VenueId) -> (&'static str, &'static str) {
    match venue {
        VenueId::Binance => ("Binance", "BN"),
        VenueId::Okx => ("OKX", "OKX"),
        VenueId::Hyperliquid => ("Hyperliquid", "HL"),
        VenueId::Longbridge => ("Longbridge", "LB"),
        VenueId::Polymarket => ("Polymarket", "PM"),
        VenueId::Kalshi => ("Kalshi", "KL"),
    }
}

pub type WsHeaderFactory = Arc<dyn Fn() -> Result<HeaderMap, MarketError> + Send + Sync>;

#[derive(Clone)]
pub enum WsConnectHeaders {
    Static(HeaderMap),
    Dynamic(WsHeaderFactory),
}

impl WsConnectHeaders {
    fn resolve(&self) -> Result<HeaderMap, MarketError> {
        match self {
            Self::Static(headers) => Ok(headers.clone()),
            Self::Dynamic(factory) => factory(),
        }
    }
}

fn build_conn_metric(
    id: &SmolStr,
    key: &WsConnKey,
    kind: WsMetricKind,
    state: WsConnectionState,
    rtt_ms: Option<u32>,
) -> WsConnectionMetrics {
    let (label, short_label) = venue_metric_labels(key.venue);
    WsConnectionMetrics {
        id: id.clone(),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(short_label),
        scope: key.scope.clone(),
        kind,
        state,
        rtt_ms,
        updated_at: UnixMillis::now(),
    }
}

#[derive(Clone)]
enum DialOutcome {
    Pending,
    Connected(Arc<WsSession>),
    Failed(MarketError),
    Evicted,
}

struct InflightDial {
    dial_id: u64,
    route_key: RouteKey,
    url: Url,
    resolved_route: Option<ResolvedRoute>,
    last_verified_event: ProxyRouterEvent,
    cancel: CancellationToken,
    evicted: Arc<AtomicBool>,
    waiters: Arc<AtomicUsize>,
    outcome_rx: watch::Receiver<DialOutcome>,
}

enum SlotState {
    Empty,
    Connecting(InflightDial),
    Connected {
        session: Arc<WsSession>,
        session_id: u64,
        last_verified_event: ProxyRouterEvent,
    },
}

struct SlotEntry {
    state: Mutex<SlotState>,
}

struct WaiterGuard {
    waiters: Arc<AtomicUsize>,
    dial_cancel: CancellationToken,
    finished: bool,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if !self.finished && self.waiters.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.dial_cancel.cancel();
        }
    }
}

struct PoolShared {
    runtime: Handle,
    transport: Arc<TransportHub>,
    reconnect: ReconnectPolicy,
    rtt_config: WsRttConfig,
    idle_timeout: Option<Duration>,
    slots: RwLock<AHashMap<WsConnKey, Arc<SlotEntry>>>,
    metrics: Arc<WsMetricsTracker>,
    venue_epochs: [AtomicU64; VenueId::ALL.len()],
    venue_tokens: [Mutex<CancellationToken>; VenueId::ALL.len()],
    next_prober_seed: AtomicU64,
    next_dial_id: AtomicU64,
    next_session_id: AtomicU64,
}

impl PoolShared {
    fn venue_epoch(&self, venue: VenueId) -> u64 {
        self.venue_epochs[venue as usize].load(Ordering::Acquire)
    }

    fn prune_slot_if_empty(&self, key: &WsConnKey, slot: &Arc<SlotEntry>) {
        let mut slots = self.slots.write();
        if slots.get(key).is_some_and(|cur| Arc::ptr_eq(cur, slot))
            && matches!(*slot.state.lock(), SlotState::Empty)
        {
            slots.remove(key);
        }
    }

    fn prune_slot_if_session(&self, key: &WsConnKey, slot: &Arc<SlotEntry>, session_id: u64) {
        let mut slots = self.slots.write();
        if slots.get(key).is_some_and(|cur| Arc::ptr_eq(cur, slot)) {
            let mut state = slot.state.lock();
            if matches!(*state, SlotState::Connected { session_id: id, .. } if id == session_id) {
                *state = SlotState::Empty;
                drop(state);
                slots.remove(key);
            }
        }
    }
}

pub struct WsConnectionPool {
    shared: Arc<PoolShared>,
}

impl WsConnectionPool {
    pub fn new(runtime: Handle, transport: Arc<TransportHub>, reconnect: ReconnectPolicy) -> Self {
        let life_token = transport.lifecycle().token();
        let venue_epochs = std::array::from_fn(|_| AtomicU64::new(1));
        let venue_tokens = std::array::from_fn(|_| Mutex::new(life_token.child_token()));
        Self {
            shared: Arc::new(PoolShared {
                runtime,
                transport,
                reconnect,
                rtt_config: WsRttConfig::market_default(),
                idle_timeout: Some(DEFAULT_IDLE_SESSION_TIMEOUT),
                slots: RwLock::new(AHashMap::new()),
                metrics: Arc::new(WsMetricsTracker::new()),
                venue_epochs,
                venue_tokens,
                next_prober_seed: AtomicU64::new(1),
                next_dial_id: AtomicU64::new(0),
                next_session_id: AtomicU64::new(0),
            }),
        }
    }

    pub fn with_rtt_config(mut self, rtt_config: WsRttConfig) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.rtt_config = rtt_config;
        }
        self
    }

    pub fn with_idle_timeout(mut self, idle_timeout: Option<Duration>) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.idle_timeout = idle_timeout;
        }
        self
    }

    pub fn venue_epoch(&self, venue: VenueId) -> u64 {
        self.shared.venue_epoch(venue)
    }

    pub fn venue_token(&self, venue: VenueId) -> CancellationToken {
        self.shared.venue_tokens[venue as usize].lock().clone()
    }

    pub fn subscribe_metrics(&self) -> watch::Receiver<Arc<[WsConnectionMetrics]>> {
        self.shared.metrics.subscribe()
    }

    pub fn upsert_external_metric(&self, metric: WsConnectionMetrics) {
        self.shared.metrics.upsert_external(metric);
    }

    pub fn remove_external_metric(&self, id: &str) {
        self.shared.metrics.remove_external(id);
    }

    pub fn upsert_idle_probe_metric(&self, venue: VenueId, metric: WsConnectionMetrics) {
        self.shared
            .metrics
            .upsert_idle_probe_checked(venue, None, metric);
    }

    pub fn upsert_idle_probe_metric_checked(
        &self,
        venue: VenueId,
        expected_epoch: u64,
        metric: WsConnectionMetrics,
    ) {
        self.shared
            .metrics
            .upsert_idle_probe_checked(venue, Some(expected_epoch), metric);
    }

    pub fn remove_idle_probe_metric(&self, venue: VenueId) {
        self.shared.metrics.remove_idle_probe(venue);
    }

    pub fn has_active_venue_ws(&self, venue: VenueId) -> bool {
        let has_slot = {
            let slots = self.shared.slots.read();
            slots.iter().any(|(key, entry)| {
                key.venue == venue
                    && match &*entry.state.lock() {
                        SlotState::Empty => false,
                        SlotState::Connecting(dial) => {
                            !dial.cancel.is_cancelled() && !dial.evicted.load(Ordering::Acquire)
                        }
                        SlotState::Connected { session, .. } => !session.is_closed(),
                    }
            })
        };
        has_slot || self.shared.metrics.has_active_stream(venue)
    }

    pub fn active_sessions(&self) -> usize {
        let slots = self.shared.slots.read();
        slots
            .values()
            .filter(|entry| match &*entry.state.lock() {
                SlotState::Empty => false,
                SlotState::Connecting(dial) => {
                    !dial.cancel.is_cancelled() && !dial.evicted.load(Ordering::Acquire)
                }
                SlotState::Connected { session, .. } => !session.is_closed(),
            })
            .count()
    }

    pub async fn get_or_connect(
        &self,
        key: WsConnKey,
        route_key: RouteKey,
        headers: HeaderMap,
        keepalive: Option<KeepaliveSpec>,
        cancel: &CancellationToken,
    ) -> Result<Arc<WsSession>, MarketError> {
        self.get_or_connect_with_headers(
            key,
            route_key,
            WsConnectHeaders::Static(headers),
            keepalive,
            cancel,
        )
        .await
    }

    pub async fn get_or_connect_with_headers(
        &self,
        key: WsConnKey,
        route_key: RouteKey,
        headers: WsConnectHeaders,
        keepalive: Option<KeepaliveSpec>,
        cancel: &CancellationToken,
    ) -> Result<Arc<WsSession>, MarketError> {
        let epoch_before = self.venue_epoch(key.venue);
        let venue_token = self.venue_token(key.venue);
        if cancel.is_cancelled() || venue_token.is_cancelled() {
            return Err(MarketError::Cancelled);
        }

        let url = Url::parse(key.url.as_str()).map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("invalid websocket url"),
        })?;

        loop {
            if cancel.is_cancelled()
                || self.venue_epoch(key.venue) != epoch_before
                || venue_token.is_cancelled()
            {
                return Err(MarketError::Cancelled);
            }

            enum AcquireAction {
                Ready(Arc<WsSession>),
                Wait {
                    is_leader: bool,
                    outcome_rx: watch::Receiver<DialOutcome>,
                    waiters: Arc<AtomicUsize>,
                    dial_cancel: CancellationToken,
                },
            }

            let try_acquire = |state: &SlotState| -> Option<AcquireAction> {
                match state {
                    SlotState::Connected { session, .. } if !session.is_closed() => {
                        Some(AcquireAction::Ready(Arc::clone(session)))
                    }
                    SlotState::Connecting(dial)
                        if !dial.cancel.is_cancelled() && !dial.evicted.load(Ordering::Acquire) =>
                    {
                        dial.waiters.fetch_add(1, Ordering::AcqRel);
                        Some(AcquireAction::Wait {
                            is_leader: false,
                            outcome_rx: dial.outcome_rx.clone(),
                            waiters: Arc::clone(&dial.waiters),
                            dial_cancel: dial.cancel.clone(),
                        })
                    }
                    _ => None,
                }
            };

            let fast_action = {
                let slots = self.shared.slots.read();
                slots.get(&key).and_then(|slot| {
                    let state = slot.state.lock();
                    try_acquire(&state)
                })
            };

            let action = match fast_action {
                Some(action) => action,
                None => {
                    let mut slots = self.shared.slots.write();
                    let slot = slots
                        .entry(key.clone())
                        .or_insert_with(|| {
                            Arc::new(SlotEntry {
                                state: Mutex::new(SlotState::Empty),
                            })
                        })
                        .clone();
                    let mut state = slot.state.lock();
                    match try_acquire(&state) {
                        Some(existing) => existing,
                        None => {
                            let dial_id =
                                self.shared.next_dial_id.fetch_add(1, Ordering::Relaxed) + 1;
                            let dial_cancel = venue_token.child_token();
                            let evicted = Arc::new(AtomicBool::new(false));
                            let waiters = Arc::new(AtomicUsize::new(1));
                            let (outcome_tx, outcome_rx) = watch::channel(DialOutcome::Pending);
                            *state = SlotState::Connecting(InflightDial {
                                dial_id,
                                route_key: route_key.clone(),
                                url: url.clone(),
                                resolved_route: None,
                                last_verified_event: ProxyRouterEvent {
                                    table_generation: 0,
                                    system_generation: 0,
                                },
                                cancel: dial_cancel.clone(),
                                evicted: Arc::clone(&evicted),
                                waiters: Arc::clone(&waiters),
                                outcome_rx: outcome_rx.clone(),
                            });
                            drop(state);
                            drop(slots);

                            let dial_params = SingleflightDialParams {
                                shared: Arc::clone(&self.shared),
                                slot: Arc::clone(&slot),
                                dial_id,
                                key: key.clone(),
                                route_key: route_key.clone(),
                                url: url.clone(),
                                headers: headers.clone(),
                                keepalive: keepalive.clone(),
                                epoch_before,
                                venue_token: venue_token.clone(),
                                dial_cancel: dial_cancel.clone(),
                                evicted,
                                outcome_tx,
                            };
                            self.shared.runtime.spawn(async move {
                                run_singleflight_dial(dial_params).await;
                            });

                            AcquireAction::Wait {
                                is_leader: true,
                                outcome_rx,
                                waiters,
                                dial_cancel,
                            }
                        }
                    }
                }
            };

            let (is_leader, mut outcome_rx, waiters, dial_cancel) = match action {
                AcquireAction::Ready(session) => return Ok(session),
                AcquireAction::Wait {
                    is_leader,
                    outcome_rx,
                    waiters,
                    dial_cancel,
                } => (is_leader, outcome_rx, waiters, dial_cancel),
            };

            let mut waiter_guard = WaiterGuard {
                waiters,
                dial_cancel,
                finished: false,
            };

            let outcome = loop {
                let current = outcome_rx.borrow_and_update().clone();
                if !matches!(current, DialOutcome::Pending) {
                    break current;
                }
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(MarketError::Cancelled),
                    _ = venue_token.cancelled() => return Err(MarketError::Cancelled),
                    res = outcome_rx.changed() => {
                        if res.is_err() {
                            break DialOutcome::Evicted;
                        }
                    }
                }
            };
            waiter_guard.finished = true;

            match outcome {
                DialOutcome::Pending => continue,
                DialOutcome::Connected(session) => {
                    if cancel.is_cancelled()
                        || venue_token.is_cancelled()
                        || self.venue_epoch(key.venue) != epoch_before
                    {
                        return Err(MarketError::Cancelled);
                    }
                    if session.is_closed() {
                        continue;
                    }
                    return Ok(session);
                }
                DialOutcome::Failed(err) => return Err(err),
                DialOutcome::Evicted => {
                    if is_leader
                        || cancel.is_cancelled()
                        || venue_token.is_cancelled()
                        || self.venue_epoch(key.venue) != epoch_before
                    {
                        return Err(MarketError::Cancelled);
                    }
                    continue;
                }
            }
        }
    }

    pub fn invalidate_stale_routes(&self, router: &ProxyRouter) -> VenueMask {
        let current_event = router.current_event();
        enum CheckCandidate {
            Connected {
                key: WsConnKey,
                slot: Arc<SlotEntry>,
                session_id: u64,
                route_key: RouteKey,
                url: Url,
                active: ResolvedRoute,
            },
            Connecting {
                key: WsConnKey,
                slot: Arc<SlotEntry>,
                dial_id: u64,
                route_key: RouteKey,
                url: Url,
                resolved: ResolvedRoute,
            },
        }

        let mut candidates: Vec<CheckCandidate> = Vec::new();
        {
            let slots = self.shared.slots.read();
            for (key, entry) in slots.iter() {
                let state = entry.state.lock();
                match &*state {
                    SlotState::Empty => {}
                    SlotState::Connected {
                        session,
                        session_id,
                        last_verified_event,
                    } => {
                        if *last_verified_event == current_event {
                            continue;
                        }
                        let active = session.active_route.lock().clone();
                        candidates.push(CheckCandidate::Connected {
                            key: key.clone(),
                            slot: Arc::clone(entry),
                            session_id: *session_id,
                            route_key: session.route_key.clone(),
                            url: session.url.clone(),
                            active,
                        });
                    }
                    SlotState::Connecting(dial) => {
                        if dial.last_verified_event == current_event {
                            continue;
                        }
                        if let Some(resolved) = &dial.resolved_route {
                            candidates.push(CheckCandidate::Connecting {
                                key: key.clone(),
                                slot: Arc::clone(entry),
                                dial_id: dial.dial_id,
                                route_key: dial.route_key.clone(),
                                url: dial.url.clone(),
                                resolved: resolved.clone(),
                            });
                        }
                    }
                }
            }
        }

        if candidates.is_empty() {
            return VenueMask::EMPTY;
        }

        let mut mask = VenueMask::EMPTY;
        let mut emptied: Vec<(WsConnKey, Arc<SlotEntry>, u64)> = Vec::new();
        for candidate in candidates {
            match candidate {
                CheckCandidate::Connected {
                    key,
                    slot,
                    session_id,
                    route_key,
                    url,
                    active,
                } => {
                    let check = router.check_route(&route_key, &url, &active);
                    let mut state = slot.state.lock();
                    if let SlotState::Connected {
                        session,
                        session_id: cur_id,
                        last_verified_event,
                    } = &mut *state
                        && *cur_id == session_id
                    {
                        match check {
                            RouteCheck::Unchanged => {
                                *last_verified_event = current_event;
                            }
                            RouteCheck::MetadataUpdated(next) => {
                                *session.active_route.lock() = next;
                                *last_verified_event = current_event;
                            }
                            RouteCheck::Changed => {
                                session.close_with_reason(StreamCloseReason::RouteChanged);
                                *state = SlotState::Empty;
                                mask.insert(key.venue);
                                emptied.push((key, Arc::clone(&slot), session_id));
                            }
                        }
                    }
                }
                CheckCandidate::Connecting {
                    key,
                    slot,
                    dial_id,
                    route_key,
                    url,
                    resolved,
                } => {
                    let check = router.check_route(&route_key, &url, &resolved);
                    let mut state = slot.state.lock();
                    if let SlotState::Connecting(dial) = &mut *state
                        && dial.dial_id == dial_id
                    {
                        match check {
                            RouteCheck::Unchanged => {
                                dial.last_verified_event = current_event;
                            }
                            RouteCheck::MetadataUpdated(next) => {
                                dial.resolved_route = Some(next);
                                dial.last_verified_event = current_event;
                            }
                            RouteCheck::Changed => {
                                dial.evicted.store(true, Ordering::Release);
                                dial.cancel.cancel();
                                mask.insert(key.venue);
                            }
                        }
                    }
                }
            }
        }

        if !emptied.is_empty() {
            let mut removed_metrics = Vec::with_capacity(emptied.len());
            {
                let mut slots = self.shared.slots.write();
                for (key, slot, session_id) in emptied {
                    if slots.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot))
                        && matches!(*slot.state.lock(), SlotState::Empty)
                    {
                        slots.remove(&key);
                        removed_metrics.push((
                            format_smolstr!("{}:{}", key.venue.as_str(), key.scope),
                            session_id,
                        ));
                    }
                }
            }
            for (id, session_id) in removed_metrics {
                self.shared.metrics.remove_session(&id, session_id);
            }
        }
        mask
    }

    pub fn invalidate_venue_where<F>(
        &self,
        venue: VenueId,
        reason: StreamCloseReason,
        predicate: F,
    ) -> usize
    where
        F: Fn(&WsConnKey) -> bool,
    {
        let mut count = 0usize;
        let mut emptied: Vec<(WsConnKey, Arc<SlotEntry>, u64)> = Vec::new();
        {
            let slots = self.shared.slots.read();
            for (key, entry) in slots.iter() {
                if key.venue != venue || !predicate(key) {
                    continue;
                }
                let mut state = entry.state.lock();
                match &mut *state {
                    SlotState::Empty => {}
                    SlotState::Connected {
                        session,
                        session_id,
                        ..
                    } => {
                        let sid = *session_id;
                        session.close_with_reason(reason);
                        *state = SlotState::Empty;
                        emptied.push((key.clone(), Arc::clone(entry), sid));
                        count += 1;
                    }
                    SlotState::Connecting(dial) => {
                        dial.evicted.store(true, Ordering::Release);
                        dial.cancel.cancel();
                        count += 1;
                    }
                }
            }
        }
        if !emptied.is_empty() {
            let mut removed_metrics = Vec::with_capacity(emptied.len());
            {
                let mut slots = self.shared.slots.write();
                for (key, slot, session_id) in emptied {
                    if slots.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot))
                        && matches!(*slot.state.lock(), SlotState::Empty)
                    {
                        slots.remove(&key);
                        removed_metrics.push((
                            format_smolstr!("{}:{}", key.venue.as_str(), key.scope),
                            session_id,
                        ));
                    }
                }
            }
            for (id, session_id) in removed_metrics {
                self.shared.metrics.remove_session(&id, session_id);
            }
        }
        count
    }

    pub fn close_venue(&self, venue: VenueId) {
        let next_epoch =
            self.shared.venue_epochs[venue as usize].fetch_add(1, Ordering::AcqRel) + 1;
        let next_token = self.shared.transport.lifecycle().token().child_token();
        let prev_token = {
            let mut guard = self.shared.venue_tokens[venue as usize].lock();
            std::mem::replace(&mut *guard, next_token)
        };
        prev_token.cancel();

        {
            let mut slots = self.shared.slots.write();
            slots.retain(|key, entry| {
                if key.venue != venue {
                    return true;
                }
                let mut state = entry.state.lock();
                match std::mem::replace(&mut *state, SlotState::Empty) {
                    SlotState::Empty => {}
                    SlotState::Connecting(dial) => {
                        dial.evicted.store(true, Ordering::Release);
                        dial.cancel.cancel();
                    }
                    SlotState::Connected { session, .. } => session.close(),
                }
                false
            });
        }

        self.shared.metrics.remove_venue(venue, next_epoch);
    }

    pub fn close_all(&self) {
        {
            let mut slots = self.shared.slots.write();
            for (_, entry) in slots.drain() {
                let mut state = entry.state.lock();
                match std::mem::replace(&mut *state, SlotState::Empty) {
                    SlotState::Empty => {}
                    SlotState::Connecting(dial) => {
                        dial.evicted.store(true, Ordering::Release);
                        dial.cancel.cancel();
                    }
                    SlotState::Connected { session, .. } => session.close(),
                }
            }
        }
        self.shared.metrics.remove_all_sessions();
    }
}

struct SingleflightDialParams {
    shared: Arc<PoolShared>,
    slot: Arc<SlotEntry>,
    dial_id: u64,
    key: WsConnKey,
    route_key: RouteKey,
    url: Url,
    headers: WsConnectHeaders,
    keepalive: Option<KeepaliveSpec>,
    epoch_before: u64,
    venue_token: CancellationToken,
    dial_cancel: CancellationToken,
    evicted: Arc<AtomicBool>,
    outcome_tx: watch::Sender<DialOutcome>,
}

fn clear_inflight_slot(shared: &PoolShared, key: &WsConnKey, slot: &Arc<SlotEntry>, dial_id: u64) {
    let mut cleared = false;
    {
        let mut state = slot.state.lock();
        if matches!(&*state, SlotState::Connecting(dial) if dial.dial_id == dial_id) {
            *state = SlotState::Empty;
            cleared = true;
        }
    }
    if cleared {
        shared.prune_slot_if_empty(key, slot);
    }
}

fn dial_abort_outcome(
    shared: &PoolShared,
    venue: VenueId,
    epoch_before: u64,
    venue_token: &CancellationToken,
    dial_cancel: &CancellationToken,
    evicted: &AtomicBool,
) -> Option<DialOutcome> {
    if dial_cancel.is_cancelled()
        || evicted.load(Ordering::Acquire)
        || shared.venue_epoch(venue) != epoch_before
        || venue_token.is_cancelled()
    {
        Some(if evicted.load(Ordering::Acquire) {
            DialOutcome::Evicted
        } else {
            DialOutcome::Failed(MarketError::Cancelled)
        })
    } else {
        None
    }
}

async fn run_singleflight_dial(params: SingleflightDialParams) {
    let SingleflightDialParams {
        shared,
        slot,
        dial_id,
        key,
        route_key,
        url,
        headers,
        keepalive,
        epoch_before,
        venue_token,
        dial_cancel,
        evicted,
        outcome_tx,
    } = params;

    let fail_dial = |outcome: DialOutcome| {
        clear_inflight_slot(&shared, &key, &slot, dial_id);
        let _ = outcome_tx.send(outcome);
    };

    let resolved_route = match shared.transport.router().resolve(&route_key, &url) {
        Ok(route) => route,
        Err(err) => {
            fail_dial(DialOutcome::Failed(map_transport_error(err)));
            return;
        }
    };

    let initial_headers = match headers.resolve() {
        Ok(hdrs) => hdrs,
        Err(err) => {
            fail_dial(DialOutcome::Failed(err));
            return;
        }
    };

    {
        let mut state = slot.state.lock();
        if let SlotState::Connecting(dial) = &mut *state
            && dial.dial_id == dial_id
        {
            dial.resolved_route = Some(resolved_route);
        } else {
            let _ = outcome_tx.send(DialOutcome::Evicted);
            return;
        }
    }

    if let Some(outcome) = dial_abort_outcome(
        &shared,
        key.venue,
        epoch_before,
        &venue_token,
        &dial_cancel,
        &evicted,
    ) {
        fail_dial(outcome);
        return;
    }

    let stream = match shared
        .transport
        .ws_pool()
        .connect(
            shared.transport.router(),
            shared.transport.lifecycle(),
            &route_key,
            url.clone(),
            initial_headers,
            &dial_cancel,
        )
        .await
    {
        Ok(stream) => stream,
        Err(err) => {
            let outcome = if evicted.load(Ordering::Acquire) {
                DialOutcome::Evicted
            } else {
                DialOutcome::Failed(map_transport_error(err))
            };
            fail_dial(outcome);
            return;
        }
    };

    let stale_before_check = dial_cancel.is_cancelled()
        || evicted.load(Ordering::Acquire)
        || shared.venue_epoch(key.venue) != epoch_before
        || venue_token.is_cancelled();

    let route_check = if stale_before_check {
        RouteCheck::Changed
    } else {
        shared
            .transport
            .router()
            .check_route(&route_key, &url, stream.route())
    };

    let final_route = match route_check {
        RouteCheck::Changed => {
            let outcome = if evicted.load(Ordering::Acquire) {
                DialOutcome::Evicted
            } else {
                DialOutcome::Failed(MarketError::Cancelled)
            };
            fail_dial(outcome);
            shared.runtime.spawn(async move {
                stream.close().await;
            });
            return;
        }
        RouteCheck::MetadataUpdated(next) => next,
        RouteCheck::Unchanged => stream.route().clone(),
    };

    let commit_result = {
        let slots = shared.slots.read();
        let still_registered = slots.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot));
        let mut state = slot.state.lock();
        let still_valid = still_registered
            && matches!(&*state, SlotState::Connecting(dial) if dial.dial_id == dial_id)
            && !dial_cancel.is_cancelled()
            && !evicted.load(Ordering::Acquire)
            && shared.venue_epoch(key.venue) == epoch_before
            && !venue_token.is_cancelled();
        if !still_valid {
            if matches!(&*state, SlotState::Connecting(dial) if dial.dial_id == dial_id) {
                *state = SlotState::Empty;
            }
            Err(stream)
        } else {
            let active_route = Arc::new(Mutex::new(final_route));
            let close_reason = Arc::new(AtomicU8::new(encode_close_reason(
                StreamCloseReason::Cancelled,
            )));
            let (send_tx, send_rx) = mpsc::channel(SESSION_SEND_CAPACITY);
            let sub_ops = Arc::new(Mutex::new(SubOpsQueue::new()));
            let sub_notify = Arc::new(Notify::new());
            let session_cancel = venue_token.child_token();
            let session_id = shared.next_session_id.fetch_add(1, Ordering::Relaxed) + 1;

            let session = Arc::new(WsSession {
                key: key.clone(),
                route_key: route_key.clone(),
                url: url.clone(),
                active_route: Arc::clone(&active_route),
                close_reason: Arc::clone(&close_reason),
                send_tx,
                sub_ops: Arc::clone(&sub_ops),
                sub_notify: Arc::clone(&sub_notify),
                cancel: session_cancel.clone(),
                next_sub_id: AtomicU64::new(0),
            });

            let metric_id = format_smolstr!("{}:{}", key.venue.as_str(), key.scope);
            let prober_seed = shared.next_prober_seed.fetch_add(1, Ordering::Relaxed);
            let actor_cfg = SessionActorConfig {
                shared: Arc::clone(&shared),
                slot: Arc::clone(&slot),
                session_id,
                venue_epoch: epoch_before,
                key: key.clone(),
                metric_id,
                active_route,
                close_reason,
                sub_ops,
                sub_notify,
                route_key,
                url,
                headers,
                keepalive,
                prober_seed,
            };
            shared.runtime.spawn(async move {
                run_session_actor(actor_cfg, stream, send_rx, session_cancel).await;
            });

            *state = SlotState::Connected {
                session: Arc::clone(&session),
                session_id,
                last_verified_event: ProxyRouterEvent {
                    table_generation: 0,
                    system_generation: 0,
                },
            };
            Ok(session)
        }
    };

    match commit_result {
        Ok(session) => {
            let _ = outcome_tx.send(DialOutcome::Connected(session));
        }
        Err(stream) => {
            shared.prune_slot_if_empty(&key, &slot);
            let outcome = if evicted.load(Ordering::Acquire) {
                DialOutcome::Evicted
            } else {
                DialOutcome::Failed(MarketError::Cancelled)
            };
            let _ = outcome_tx.send(outcome);
            shared.runtime.spawn(async move {
                stream.close().await;
            });
        }
    }
}

struct SessionActorConfig {
    shared: Arc<PoolShared>,
    slot: Arc<SlotEntry>,
    session_id: u64,
    venue_epoch: u64,
    key: WsConnKey,
    metric_id: SmolStr,
    active_route: Arc<Mutex<ResolvedRoute>>,
    close_reason: Arc<AtomicU8>,
    sub_ops: Arc<Mutex<SubOpsQueue>>,
    sub_notify: Arc<Notify>,
    route_key: RouteKey,
    url: Url,
    headers: WsConnectHeaders,
    keepalive: Option<KeepaliveSpec>,
    prober_seed: u64,
}

fn finalize_session_actor(
    cfg: &SessionActorConfig,
    registry: &mut SubRegistry,
    reason: StreamCloseReason,
    stream: Option<WsStream>,
) {
    {
        let mut queue = cfg.sub_ops.lock();
        queue.closed = true;
        while let Some(op) = queue.ops.pop_front() {
            if let SubControlOp::Register(req) = op {
                req.producer.close(reason);
            }
        }
    }
    registry.close_all(reason);
    cfg.shared
        .metrics
        .remove_session(&cfg.metric_id, cfg.session_id);
    cfg.shared
        .prune_slot_if_session(&cfg.key, &cfg.slot, cfg.session_id);
    if let Some(stream) = stream {
        cfg.shared.runtime.spawn(async move {
            stream.close().await;
        });
    }
}

fn drain_sub_ops_reconnecting(cfg: &SessionActorConfig, registry: &mut SubRegistry, attempt: u32) {
    let ops: Vec<SubControlOp> = {
        let mut queue = cfg.sub_ops.lock();
        queue.ops.drain(..).collect()
    };
    for op in ops {
        match op {
            SubControlOp::Register(req) => {
                req.producer
                    .set_state(StreamState::Reconnecting { attempt });
                let _ = registry.register(req);
            }
            SubControlOp::Unregister { id } => {
                let _ = registry.unregister(id);
            }
        }
    }
}

fn reject_send_reconnecting(cmd: SendCmd) {
    let _ = cmd.reply.send(Err(MarketError::Network {
        reason: SmolStr::new_static("websocket reconnecting"),
        retryable: true,
    }));
}

enum ConnectedExit {
    Disconnected,
    Cancelled,
    IdleExpired,
}

fn finalize_cancelled(
    cfg: &SessionActorConfig,
    registry: &mut SubRegistry,
    stream: Option<WsStream>,
) {
    let reason = decode_close_reason(cfg.close_reason.load(Ordering::Acquire));
    finalize_session_actor(cfg, registry, reason, stream);
}

fn publish_session_metric(
    cfg: &SessionActorConfig,
    cancel: &CancellationToken,
    state: WsConnectionState,
    rtt_ms: Option<u32>,
) {
    if !cancel.is_cancelled() {
        cfg.shared.metrics.upsert_session(
            cfg.session_id,
            cfg.key.venue,
            cfg.venue_epoch,
            build_conn_metric(
                &cfg.metric_id,
                &cfg.key,
                WsMetricKind::ActiveStream,
                state,
                rtt_ms,
            ),
        );
    }
}

async fn run_session_actor(
    cfg: SessionActorConfig,
    initial_stream: WsStream,
    mut send_rx: mpsc::Receiver<SendCmd>,
    cancel: CancellationToken,
) {
    let mut registry = SubRegistry::new();
    let mut active_stream = Some(initial_stream);
    let mut attempt: u32 = 0;
    let mut conn_seq: u64 = 0;
    let mut jitter_prng = cfg.prober_seed ^ 0xA5A5_5A5A_1234_5678;

    loop {
        if cancel.is_cancelled() {
            finalize_cancelled(&cfg, &mut registry, active_stream.take());
            return;
        }
        if let Some(mut stream) = active_stream.take() {
            attempt = 0;
            publish_session_metric(&cfg, &cancel, WsConnectionState::Connected, None);
            registry.set_all_state(StreamState::Live);

            let seed = cfg
                .prober_seed
                .wrapping_add(conn_seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            conn_seq = conn_seq.wrapping_add(1);
            let exit = drive_connected_stream(
                &mut stream,
                &mut send_rx,
                &mut registry,
                &cfg,
                seed,
                &cancel,
            )
            .await;

            match exit {
                ConnectedExit::Cancelled => {
                    finalize_cancelled(&cfg, &mut registry, Some(stream));
                    return;
                }
                ConnectedExit::IdleExpired => {
                    cancel.cancel();
                    finalize_session_actor(
                        &cfg,
                        &mut registry,
                        StreamCloseReason::Completed,
                        Some(stream),
                    );
                    return;
                }
                ConnectedExit::Disconnected => {
                    if cancel.is_cancelled() {
                        finalize_cancelled(&cfg, &mut registry, Some(stream));
                        return;
                    }
                    cfg.shared.runtime.spawn(async move {
                        stream.close().await;
                    });
                }
            }
        }

        if !cfg.shared.reconnect.allows_attempt(attempt) {
            cancel.cancel();
            finalize_session_actor(&cfg, &mut registry, StreamCloseReason::Disconnected, None);
            return;
        }

        let display_attempt = attempt.saturating_add(1);
        publish_session_metric(&cfg, &cancel, WsConnectionState::Reconnecting, None);
        registry.set_all_state(StreamState::Reconnecting {
            attempt: display_attempt,
        });

        let delay = cfg
            .shared
            .reconnect
            .delay_for_attempt_jittered(attempt, &mut jitter_prng);
        attempt = attempt.saturating_add(1);

        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            drain_sub_ops_reconnecting(&cfg, &mut registry, display_attempt);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    finalize_cancelled(&cfg, &mut registry, None);
                    return;
                }
                _ = cfg.sub_notify.notified() => {
                    drain_sub_ops_reconnecting(&cfg, &mut registry, display_attempt);
                }
                Some(cmd) = send_rx.recv() => {
                    reject_send_reconnecting(cmd);
                }
                _ = &mut sleep => break,
            }
        }

        let headers = match cfg.headers.resolve() {
            Ok(headers) => headers,
            Err(MarketError::CredentialsRequired(_)) => {
                cancel.cancel();
                finalize_session_actor(
                    &cfg,
                    &mut registry,
                    StreamCloseReason::Authentication,
                    None,
                );
                return;
            }
            Err(_) => continue,
        };

        let connect_fut = cfg.shared.transport.ws_pool().connect(
            cfg.shared.transport.router(),
            cfg.shared.transport.lifecycle(),
            &cfg.route_key,
            cfg.url.clone(),
            headers,
            &cancel,
        );
        tokio::pin!(connect_fut);

        let mut new_stream = loop {
            drain_sub_ops_reconnecting(&cfg, &mut registry, display_attempt);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    finalize_cancelled(&cfg, &mut registry, None);
                    return;
                }
                _ = cfg.sub_notify.notified() => {
                    drain_sub_ops_reconnecting(&cfg, &mut registry, display_attempt);
                }
                Some(cmd) = send_rx.recv() => {
                    reject_send_reconnecting(cmd);
                }
                res = &mut connect_fut => {
                    match res {
                        Ok(stream) => break Some(stream),
                        Err(_) => break None,
                    }
                }
            }
        };

        let Some(mut stream) = new_stream.take() else {
            continue;
        };

        if cancel.is_cancelled() {
            finalize_cancelled(&cfg, &mut registry, Some(stream));
            return;
        }

        drain_sub_ops_reconnecting(&cfg, &mut registry, display_attempt);
        *cfg.active_route.lock() = stream.route().clone();

        let payloads = registry.collect_resubscribe_payloads();
        let mut resub_failed = false;
        for payload in payloads {
            if send_ws_message(&mut stream, payload, &cancel)
                .await
                .is_err()
            {
                resub_failed = true;
                break;
            }
        }
        if resub_failed {
            cfg.shared.runtime.spawn(async move {
                stream.close().await;
            });
            continue;
        }

        registry.mark_all_gap();
        active_stream = Some(stream);
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn sync_timer(
    timer: Pin<&mut tokio::time::Sleep>,
    armed: &mut Option<tokio::time::Instant>,
    desired: Option<tokio::time::Instant>,
) {
    if desired != *armed {
        if let Some(deadline) = desired {
            timer.reset(deadline);
        }
        *armed = desired;
    }
}

async fn flush_sub_ops_connected(
    stream: &mut WsStream,
    registry: &mut SubRegistry,
    cfg: &SessionActorConfig,
    cancel: &CancellationToken,
) -> Result<(), ()> {
    let ops: Vec<SubControlOp> = {
        let mut queue = cfg.sub_ops.lock();
        if queue.ops.is_empty() {
            return Ok(());
        }
        queue.ops.drain(..).collect()
    };
    for op in ops {
        match op {
            SubControlOp::Register(req) => {
                req.producer.set_state(StreamState::Live);
                if let Some(payload) = registry.register(req)
                    && send_ws_message(stream, payload, cancel).await.is_err()
                {
                    return Err(());
                }
            }
            SubControlOp::Unregister { id } => {
                if let Some(payload) = registry.unregister(id)
                    && send_ws_message(stream, payload, cancel).await.is_err()
                {
                    return Err(());
                }
            }
        }
    }
    Ok(())
}

async fn drive_connected_stream(
    stream: &mut WsStream,
    send_rx: &mut mpsc::Receiver<SendCmd>,
    registry: &mut SubRegistry,
    cfg: &SessionActorConfig,
    seed: u64,
    cancel: &CancellationToken,
) -> ConnectedExit {
    let conn_cancel = cancel.child_token();
    let _conn_guard = CancelOnDrop(conn_cancel.clone());
    let mut prober = WsRttProber::new(cfg.shared.rtt_config, seed, Instant::now());
    let mut app_rtt_filter = RttFilter::new();
    let mut inflight_ping_token: Option<[u8; 8]> = None;
    let (fallback_tx, mut fallback_rx) = mpsc::channel::<Result<u32, ()>>(1);

    let now_tokio = tokio::time::Instant::now();
    let far_future = now_tokio + Duration::from_secs(86_400 * 365);

    let keepalive_timer = tokio::time::sleep_until(far_future);
    tokio::pin!(keepalive_timer);
    let mut keepalive_armed: Option<tokio::time::Instant> = None;
    let mut keepalive_next_send: Option<tokio::time::Instant> =
        cfg.keepalive.as_ref().map(|ka| now_tokio + ka.interval);
    let mut keepalive_response_deadline: Option<tokio::time::Instant> = None;
    let mut keepalive_sent_at: Option<Instant> = None;
    let mut saw_activity = false;

    let rtt_timer = tokio::time::sleep_until(far_future);
    tokio::pin!(rtt_timer);
    let mut rtt_armed: Option<tokio::time::Instant> = None;

    let idle_timer = tokio::time::sleep_until(far_future);
    tokio::pin!(idle_timer);
    let mut idle_armed: Option<tokio::time::Instant> = None;
    let mut idle_deadline: Option<tokio::time::Instant> = None;

    let mut pending_unsubs: Vec<WsMessage> = Vec::new();

    if flush_sub_ops_connected(stream, registry, cfg, cancel)
        .await
        .is_err()
    {
        return ConnectedExit::Disconnected;
    }

    loop {
        if cancel.is_cancelled() {
            return ConnectedExit::Cancelled;
        }

        if registry.is_empty() {
            if idle_deadline.is_none()
                && let Some(timeout) = cfg.shared.idle_timeout
            {
                idle_deadline = Some(tokio::time::Instant::now() + timeout);
            }
        } else {
            idle_deadline = None;
        }

        let keepalive_desired = match (keepalive_next_send, keepalive_response_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let rtt_desired = prober.next_deadline().map(tokio::time::Instant::from_std);

        sync_timer(
            keepalive_timer.as_mut(),
            &mut keepalive_armed,
            keepalive_desired,
        );
        sync_timer(rtt_timer.as_mut(), &mut rtt_armed, rtt_desired);
        sync_timer(idle_timer.as_mut(), &mut idle_armed, idle_deadline);

        tokio::select! {
            biased;
            _ = cancel.cancelled() => return ConnectedExit::Cancelled,
            _ = cfg.sub_notify.notified() => {
                if flush_sub_ops_connected(stream, registry, cfg, cancel)
                    .await
                    .is_err()
                {
                    return ConnectedExit::Disconnected;
                }
            }
            Some(cmd) = send_rx.recv() => {
                if flush_sub_ops_connected(stream, registry, cfg, cancel)
                    .await
                    .is_err()
                {
                    let _ = cmd.reply.send(Err(MarketError::Network {
                        reason: SmolStr::new_static("websocket disconnected"),
                        retryable: true,
                    }));
                    return ConnectedExit::Disconnected;
                }
                let res = send_ws_message(stream, cmd.msg, cancel).await;
                let fatal_io = matches!(
                    &res,
                    Err(MarketError::Network { .. } | MarketError::Timeout)
                );
                let _ = cmd.reply.send(res);
                if fatal_io {
                    return ConnectedExit::Disconnected;
                }
                idle_deadline = None;
            }
            Some(res) = fallback_rx.recv() => {
                let now = Instant::now();
                let update = match res {
                    Ok(ms) => prober.on_fallback_rtt(ms, now),
                    Err(()) => prober.on_fallback_failed(now),
                };
                if update.changed {
                    publish_session_metric(cfg, cancel, WsConnectionState::Connected, update.rtt_ms);
                }
            }
            _ = &mut keepalive_timer, if keepalive_armed.is_some() => {
                keepalive_armed = None;
                let now_t = tokio::time::Instant::now();
                if keepalive_response_deadline.is_some_and(|dl| now_t >= dl) {
                    return ConnectedExit::Disconnected;
                }
                if let Some(ka) = cfg.keepalive.as_ref() {
                    if !ka.send_while_active && saw_activity {
                        saw_activity = false;
                        keepalive_next_send = Some(now_t + ka.interval);
                    } else {
                        saw_activity = false;
                        keepalive_next_send = Some(now_t + ka.interval);
                        if send_ws_message(stream, ka.payload.clone(), cancel)
                            .await
                            .is_err()
                        {
                            return ConnectedExit::Disconnected;
                        }
                        if ka.expect_response.is_some()
                            && let Some(timeout) = ka.response_timeout
                            && keepalive_response_deadline.is_none()
                        {
                            keepalive_sent_at = Some(Instant::now());
                            keepalive_response_deadline = Some(now_t + timeout);
                        }
                    }
                }
            }
            _ = &mut rtt_timer, if rtt_armed.is_some() => {
                rtt_armed = None;
                loop {
                    let now = Instant::now();
                    let (action, update) = prober.poll_action(now);
                    if update.changed {
                        publish_session_metric(
                            cfg,
                            cancel,
                            WsConnectionState::Connected,
                            update.rtt_ms,
                        );
                    }
                    match action {
                        WsRttAction::None => break,
                        WsRttAction::SendPing(token) => {
                            if stream
                                .send_ping(Bytes::copy_from_slice(&token), &conn_cancel)
                                .await
                                .is_err()
                            {
                                prober.on_ping_send_failed(Instant::now());
                                return ConnectedExit::Disconnected;
                            }
                            inflight_ping_token = Some(token);
                            prober.mark_ping_sent(token, Instant::now());
                        }
                        WsRttAction::TriggerFallbackProbe => {
                            inflight_ping_token = None;
                            let transport = Arc::clone(&cfg.shared.transport);
                            let route_key = cfg.route_key.clone();
                            let url = cfg.url.clone();
                            let probe_cancel = conn_cancel.clone();
                            let tx = fallback_tx.clone();
                            cfg.shared.runtime.spawn(async move {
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
                            return ConnectedExit::Disconnected;
                        }
                    }
                }
            }
            _ = &mut idle_timer, if idle_armed.is_some() => {
                idle_armed = None;
                if flush_sub_ops_connected(stream, registry, cfg, cancel)
                    .await
                    .is_err()
                {
                    return ConnectedExit::Disconnected;
                }
                if registry.is_empty() {
                    return ConnectedExit::IdleExpired;
                }
                idle_deadline = None;
            }
            incoming = stream.recv(cancel) => {
                match incoming {
                    Ok(Some(WsMessage::Close(_))) | Ok(None) | Err(_) => {
                        return ConnectedExit::Disconnected;
                    }
                    Ok(Some(WsMessage::Pong(payload))) => {
                        let is_internal_pong = inflight_ping_token
                            .is_some_and(|tok| payload.as_ref() == tok.as_slice());
                        if is_internal_pong {
                            inflight_ping_token = None;
                        }
                        let now = Instant::now();
                        let update = prober.on_pong(&payload, now);
                        if update.changed {
                            publish_session_metric(
                                cfg,
                                cancel,
                                WsConnectionState::Connected,
                                update.rtt_ms,
                            );
                        }
                        saw_activity = true;
                        let msg = WsMessage::Pong(payload);
                        let matched_keepalive = cfg
                            .keepalive
                            .as_ref()
                            .and_then(|ka| ka.expect_response.as_ref())
                            .is_some_and(|expected| expected == &msg);
                        if matched_keepalive {
                            keepalive_response_deadline = None;
                            keepalive_sent_at = None;
                        }
                        if !is_internal_pong {
                            registry.fan_out(msg, &mut pending_unsubs);
                        }
                    }
                    Ok(Some(msg)) => {
                        prober.on_non_pong_frame();
                        saw_activity = true;
                        if let Some(ka) = cfg.keepalive.as_ref()
                            && ka.expect_response.as_ref().is_some_and(|exp| exp == &msg)
                        {
                            keepalive_response_deadline = None;
                            if let Some(sent_at) = keepalive_sent_at.take() {
                                let now = Instant::now();
                                let sample_ms = u32::try_from(
                                    now.saturating_duration_since(sent_at).as_millis(),
                                )
                                .unwrap_or(u32::MAX);
                                let median = app_rtt_filter.push(sample_ms, now);
                                if prober.capability() == WsRttCapability::Unsupported {
                                    publish_session_metric(
                                        cfg,
                                        cancel,
                                        WsConnectionState::Connected,
                                        Some(median),
                                    );
                                }
                            }
                        }
                        registry.fan_out(msg, &mut pending_unsubs);
                    }
                }
                if !pending_unsubs.is_empty() {
                    for unsub in pending_unsubs.drain(..) {
                        if send_ws_message(stream, unsub, cancel).await.is_err() {
                            return ConnectedExit::Disconnected;
                        }
                    }
                }
            }
        }
    }
}

async fn send_ws_message(
    stream: &mut WsStream,
    msg: WsMessage,
    cancel: &CancellationToken,
) -> Result<(), MarketError> {
    let res = match msg {
        WsMessage::Text(text) => stream.send_text(text.into_bytes(), cancel).await,
        WsMessage::Binary(data) => stream.send_binary(data, cancel).await,
        WsMessage::Ping(data) => stream.send_ping(data, cancel).await,
        WsMessage::Pong(data) => stream.send_pong(data, cancel).await,
        WsMessage::Close(_) => {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("cannot send raw close via send"),
            });
        }
    };
    res.map_err(map_transport_error)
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

pub fn bench_fan_out_single_and_routed(
    sub_count: usize,
    routed: bool,
    messages: &[WsMessage],
) -> usize {
    let mut registry = SubRegistry::new();
    let mut streams = Vec::with_capacity(sub_count);
    for idx in 0..sub_count {
        let (producer, stream) = data_stream_channel(messages.len().max(16));
        let filter: Option<WsMessageFilter> = if routed {
            let needle = format_smolstr!("sym:{idx}:");
            Some(Arc::new(move |msg: &WsMessage| match msg {
                WsMessage::Text(text) => text.starts_with(needle.as_str()),
                _ => false,
            }))
        } else {
            None
        };
        let _ = registry.register(RegisterRequest {
            id: (idx as u64) + 1,
            topic_key: Some(format_smolstr!("topic:{idx}")),
            subscribe_payload: None,
            unsubscribe_payload: None,
            filter,
            producer,
        });
        streams.push(stream);
    }
    let mut pending_unsubs = Vec::new();
    for msg in messages {
        registry.fan_out(msg.clone(), &mut pending_unsubs);
    }
    let delivered = streams.len();
    registry.close_all(StreamCloseReason::Completed);
    drop(streams);
    delivered
}
