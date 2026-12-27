use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicU64, Ordering},
};

use ahash::{AHashMap, AHashSet};
use data_core::{
    decimal::Decimal,
    stream::{
        DataStream, PushOutcome, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
        data_stream_channel,
    },
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    prediction::{
        PredictionEventRef, PredictionLegRef, PredictionOrderBookUpdate, PredictionPricePoint,
        PredictionSeries, PredictionTrade,
    },
    venue::{KALSHI_PREDICT, VenueId},
};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{
        WsConnKey, WsConnectHeaders, WsHeaderFactory, WsMessageFilter, WsSession,
        WsSubscribeOptions,
    },
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use transport::ws::{Utf8Bytes, WsMessage};
use url::Url;

use crate::{
    book::{
        DeltaApplyOutcome, KalshiReciprocalBook, apply_ws_delta, apply_ws_snapshot,
        project_delta_update,
    },
    credentials::KalshiSigner,
    dto::{
        KALSHI_ROUTE_KEY, KalshiLegSide, WireTimestamp, WsErrorMsg, WsFrameEnvelope,
        WsOrderbookDeltaMsg, WsOrderbookSnapshotMsg, WsSubscribeCommand, WsSubscribeParams,
        WsSubscribedMsg, WsTickerMsg, WsTradeMsg, WsUnsubscribeCommand, WsUnsubscribeParams,
        contains_ascii_ignore_case, decode_ws_trade_for_leg, validate_kalshi_route,
    },
};

const WS_STREAM_CAPACITY: usize = 256;
const MAX_PENDING_CMDS: usize = 256;

#[derive(Default)]
struct TrackerState {
    epoch: u64,
    counts: AHashMap<(&'static str, SmolStr), usize>,
    pending_cmds: AHashMap<u64, (&'static str, Vec<SmolStr>)>,
    sids: AHashMap<(&'static str, SmolStr), u64>,
    books: AHashMap<SmolStr, KalshiReciprocalBook>,
}

pub struct ChannelRefTracker {
    state: Mutex<TrackerState>,
    next_cmd_id: AtomicU64,
}

impl Default for ChannelRefTracker {
    fn default() -> Self {
        Self {
            state: Mutex::new(TrackerState::default()),
            next_cmd_id: AtomicU64::new(1),
        }
    }
}

impl ChannelRefTracker {
    pub fn next_cmd_id(&self) -> u64 {
        self.next_cmd_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn acquire(&self, channel: &'static str, tickers: &[SmolStr]) -> (u64, Vec<SmolStr>) {
        let mut state = self.state.lock();
        let mut newly_added = Vec::new();
        for ticker in tickers {
            let entry = state.counts.entry((channel, ticker.clone())).or_insert(0);
            if *entry == 0 {
                newly_added.push(ticker.clone());
            }
            *entry += 1;
        }
        (state.epoch, newly_added)
    }

    pub fn record_pending_subscribe(
        &self,
        cmd_id: u64,
        channel: &'static str,
        tickers: Vec<SmolStr>,
    ) {
        let mut state = self.state.lock();
        if state.pending_cmds.len() >= MAX_PENDING_CMDS {
            state.pending_cmds.clear();
        }
        state.pending_cmds.insert(cmd_id, (channel, tickers));
    }

    pub fn record_subscribed(&self, cmd_id: Option<u64>, channel: &str, sid: u64) {
        let mut state = self.state.lock();
        if let Some(id) = cmd_id
            && let Some((ch, tickers)) = state.pending_cmds.remove(&id)
        {
            for ticker in tickers {
                state.sids.insert((ch, ticker), sid);
            }
            return;
        }
        let static_ch = match channel {
            "ticker" => Some("ticker"),
            "orderbook_delta" => Some("orderbook_delta"),
            "trade" => Some("trade"),
            _ => None,
        };
        if let Some(ch) = static_ch {
            let matching: Vec<SmolStr> = state
                .counts
                .keys()
                .filter(|(c, _)| *c == ch)
                .map(|(_, t)| t.clone())
                .collect();
            for ticker in matching {
                state.sids.entry((ch, ticker)).or_insert(sid);
            }
        }
    }

    pub fn record_sid(&self, channel: &'static str, ticker: &SmolStr, sid: u64) {
        let mut state = self.state.lock();
        if state.counts.contains_key(&(channel, ticker.clone())) {
            state.sids.insert((channel, ticker.clone()), sid);
        }
    }

    pub fn sid_for(&self, channel: &'static str, ticker: &str) -> Option<u64> {
        let state = self.state.lock();
        state
            .sids
            .iter()
            .find(|((c, t), _)| *c == channel && t.as_str() == ticker)
            .map(|(_, &sid)| sid)
    }

    pub fn update_cached_book(&self, ticker: &SmolStr, book: &KalshiReciprocalBook) {
        let mut state = self.state.lock();
        if state
            .counts
            .contains_key(&("orderbook_delta", ticker.clone()))
        {
            state.books.insert(ticker.clone(), book.clone());
        }
    }

    pub fn cached_book(&self, ticker: &str) -> Option<KalshiReciprocalBook> {
        self.state.lock().books.get(ticker).cloned()
    }

    pub fn release(
        &self,
        epoch: u64,
        channel: &'static str,
        tickers: &[SmolStr],
    ) -> (Vec<u64>, Vec<SmolStr>) {
        let mut state = self.state.lock();
        if state.epoch != epoch {
            return (Vec::new(), Vec::new());
        }
        let mut unsub_tickers = Vec::new();
        let mut unsub_sids = Vec::new();
        let mut seen_sids = AHashSet::new();
        for ticker in tickers {
            let key = (channel, ticker.clone());
            if let Some(count) = state.counts.get_mut(&key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    state.counts.remove(&key);
                    if channel == "orderbook_delta" {
                        state.books.remove(ticker);
                    }
                    if let Some(sid) = state.sids.remove(&key)
                        && !state.sids.values().any(|&other| other == sid)
                        && seen_sids.insert(sid)
                    {
                        unsub_sids.push(sid);
                    }
                    unsub_tickers.push(ticker.clone());
                }
            }
        }
        (unsub_sids, unsub_tickers)
    }

    pub fn clear(&self) {
        let mut state = self.state.lock();
        state.epoch = state.epoch.wrapping_add(1);
        state.counts.clear();
        state.pending_cmds.clear();
        state.sids.clear();
        state.books.clear();
    }
}

pub fn encode_subscribe(cmd_id: u64, channel: &'static str, tickers: &[SmolStr]) -> WsMessage {
    let payload = WsSubscribeCommand {
        id: cmd_id,
        cmd: "subscribe",
        params: WsSubscribeParams {
            channels: &[channel],
            market_tickers: tickers,
        },
    };
    let text =
        serde_json::to_string(&payload).expect("kalshi ws subscribe serialization is infallible");
    WsMessage::Text(Utf8Bytes::from(text))
}

pub fn encode_unsubscribe_sids(cmd_id: u64, sids: &[u64]) -> WsMessage {
    let payload = WsUnsubscribeCommand {
        id: cmd_id,
        cmd: "unsubscribe",
        params: WsUnsubscribeParams {
            sids: Some(sids),
            channels: None,
            market_tickers: None,
        },
    };
    let text =
        serde_json::to_string(&payload).expect("kalshi ws unsubscribe serialization is infallible");
    WsMessage::Text(Utf8Bytes::from(text))
}

pub fn build_ws_headers(
    signer: Arc<KalshiSigner>,
    ws_url: &str,
) -> Result<WsConnectHeaders, MarketError> {
    let parsed = Url::parse(ws_url).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid kalshi websocket url"),
    })?;
    let ws_path = parsed.path().to_owned();
    let last_ts = Arc::new(AtomicI64::new(0));
    let factory: WsHeaderFactory = Arc::new(move || {
        let now_ms = UnixMillis::now().as_i64();
        let mut ts = now_ms;
        let _ = last_ts.try_update(Ordering::AcqRel, Ordering::Acquire, |prev| {
            let next = if now_ms > prev {
                now_ms
            } else {
                prev.saturating_add(1)
            };
            ts = next;
            Some(next)
        });
        signer
            .sign_headers("GET", &ws_path, ts)
            .map_err(|_| MarketError::CredentialsRequired(VenueId::Kalshi))
    });
    Ok(WsConnectHeaders::Dynamic(factory))
}

pub enum WsStreamSink {
    Series {
        legs: Vec<(PredictionLegRef, KalshiLegSide)>,
        legs_by_ticker: AHashMap<SmolStr, Vec<usize>>,
        producer: StreamProducer<Vec<PredictionSeries>>,
    },
    OrderBook {
        target_ticker: SmolStr,
        target_side: KalshiLegSide,
        book: KalshiReciprocalBook,
        active_sid: Option<u64>,
        needs_replace_emit: bool,
        producer: StreamProducer<Vec<PredictionOrderBookUpdate>>,
    },
    Trades {
        target_ticker: SmolStr,
        leg: PredictionLegRef,
        side: KalshiLegSide,
        producer: StreamProducer<Vec<PredictionTrade>>,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub enum FrameAction {
    Continue,
    Close(StreamCloseReason),
    ConsumerClosed,
    ResubscribeOrderBook {
        ticker: SmolStr,
        old_sid: Option<u64>,
    },
}

impl WsStreamSink {
    fn cancel_token(&self) -> CancellationToken {
        match self {
            Self::Series { producer, .. } => producer.cancel_token(),
            Self::OrderBook { producer, .. } => producer.cancel_token(),
            Self::Trades { producer, .. } => producer.cancel_token(),
        }
    }

    fn set_state(&self, state: StreamState) {
        match self {
            Self::Series { producer, .. } => producer.set_state(state),
            Self::OrderBook { producer, .. } => producer.set_state(state),
            Self::Trades { producer, .. } => producer.set_state(state),
        }
    }

    fn mark_gap(&self) {
        match self {
            Self::Series { producer, .. } => producer.mark_gap(),
            Self::OrderBook { producer, .. } => producer.mark_gap(),
            Self::Trades { producer, .. } => producer.mark_gap(),
        }
    }

    fn close(self, reason: StreamCloseReason) {
        match self {
            Self::Series { producer, .. } => producer.close(reason),
            Self::OrderBook { producer, .. } => producer.close(reason),
            Self::Trades { producer, .. } => producer.close(reason),
        }
    }

    pub fn handle_text(&mut self, text: &str, tracker: Option<&ChannelRefTracker>) -> FrameAction {
        let Ok(frame) = serde_json::from_str::<WsFrameEnvelope<'_>>(text) else {
            return FrameAction::Continue;
        };
        let frame_type = frame.frame_type.as_ref();
        if frame_type == "subscribed" {
            if let Some(raw_msg) = frame.msg
                && let Ok(sub) = serde_json::from_str::<WsSubscribedMsg<'_>>(raw_msg.get())
                && let Some(tr) = tracker
            {
                tr.record_subscribed(frame.id, sub.channel.as_ref(), sub.sid);
            }
            return FrameAction::Continue;
        }
        if frame_type == "error" {
            if let Some(raw_msg) = frame.msg
                && let Ok(err) = serde_json::from_str::<WsErrorMsg<'_>>(raw_msg.get())
            {
                let is_auth = err.code == Some(401)
                    || err
                        .msg
                        .as_deref()
                        .is_some_and(|m| contains_ascii_ignore_case(m, "unauthor"));
                if is_auth {
                    return FrameAction::Close(StreamCloseReason::Authentication);
                }
            }
            return FrameAction::Continue;
        }

        let Some(raw_msg) = frame.msg else {
            return FrameAction::Continue;
        };

        match self {
            Self::Series {
                legs,
                legs_by_ticker,
                producer,
            } => {
                if frame_type != "ticker" {
                    return FrameAction::Continue;
                }
                let Ok(ticker_msg) = serde_json::from_str::<WsTickerMsg<'_>>(raw_msg.get()) else {
                    return FrameAction::Continue;
                };
                let Some(indices) = legs_by_ticker.get(ticker_msg.market_ticker.as_ref()) else {
                    return FrameAction::Continue;
                };
                let Some(yes_prob) = ticker_msg.yes_probability() else {
                    return FrameAction::Continue;
                };
                let timestamp = ticker_msg
                    .ts
                    .and_then(WireTimestamp::to_unix_millis)
                    .unwrap_or_else(UnixMillis::now);

                let mut batch = Vec::with_capacity(indices.len());
                for &idx in indices {
                    let (leg, side) = &legs[idx];
                    let probability = match side {
                        KalshiLegSide::Yes => yes_prob,
                        KalshiLegSide::No => Decimal::ONE - yes_prob,
                    };
                    batch.push(PredictionSeries {
                        leg: leg.clone(),
                        points: vec![PredictionPricePoint {
                            timestamp,
                            probability,
                        }],
                        candles: Vec::new(),
                    });
                }
                if !batch.is_empty() && producer.try_push(batch) == PushOutcome::Closed {
                    return FrameAction::ConsumerClosed;
                }
            }
            Self::OrderBook {
                target_ticker,
                target_side,
                book,
                active_sid,
                needs_replace_emit,
                producer,
            } => match frame_type {
                "orderbook_snapshot" => {
                    let Ok(snap) =
                        serde_json::from_str::<WsOrderbookSnapshotMsg<'_>>(raw_msg.get())
                    else {
                        return FrameAction::Continue;
                    };
                    if snap.market_ticker.as_ref() != target_ticker.as_str() {
                        return FrameAction::Continue;
                    }
                    *active_sid = frame.sid;
                    if let (Some(sid), Some(tr)) = (frame.sid, tracker) {
                        tr.record_sid("orderbook_delta", target_ticker, sid);
                    }
                    apply_ws_snapshot(book, &snap, frame.seq);
                    if let Some(tr) = tracker {
                        tr.update_cached_book(target_ticker, book);
                    }
                    let ts = snap
                        .ts
                        .and_then(WireTimestamp::to_unix_millis)
                        .unwrap_or_else(UnixMillis::now);
                    let update = book.project_replace_update(*target_side, ts);
                    match producer.try_push(vec![update]) {
                        PushOutcome::Delivered => {
                            *needs_replace_emit = false;
                        }
                        PushOutcome::BackpressureGap => {
                            *needs_replace_emit = true;
                        }
                        PushOutcome::Closed => return FrameAction::ConsumerClosed,
                    }
                }
                "orderbook_delta" => {
                    if let (Some(expected_sid), Some(msg_sid)) = (*active_sid, frame.sid)
                        && msg_sid != expected_sid
                    {
                        return FrameAction::Continue;
                    }
                    let Ok(delta) = serde_json::from_str::<WsOrderbookDeltaMsg<'_>>(raw_msg.get())
                    else {
                        return FrameAction::Continue;
                    };
                    if delta.market_ticker.as_ref() != target_ticker.as_str() {
                        return FrameAction::Continue;
                    }
                    match apply_ws_delta(book, &delta, frame.seq) {
                        Some(DeltaApplyOutcome::Applied {
                            side,
                            price,
                            new_quantity,
                        }) => {
                            if let Some(tr) = tracker {
                                tr.update_cached_book(target_ticker, book);
                            }
                            let ts = delta
                                .ts
                                .and_then(WireTimestamp::to_unix_millis)
                                .unwrap_or_else(UnixMillis::now);
                            let update = if *needs_replace_emit {
                                book.project_replace_update(*target_side, ts)
                            } else {
                                project_delta_update(*target_side, side, price, new_quantity, ts)
                            };
                            match producer.try_push(vec![update]) {
                                PushOutcome::Delivered => {
                                    *needs_replace_emit = false;
                                }
                                PushOutcome::BackpressureGap => {
                                    *needs_replace_emit = true;
                                }
                                PushOutcome::Closed => return FrameAction::ConsumerClosed,
                            }
                        }
                        Some(DeltaApplyOutcome::GapDetected) => {
                            let old_sid = active_sid.take();
                            book.reset();
                            *needs_replace_emit = false;
                            producer.mark_gap();
                            return FrameAction::ResubscribeOrderBook {
                                ticker: target_ticker.clone(),
                                old_sid,
                            };
                        }
                        Some(DeltaApplyOutcome::Stale) | None => {}
                    }
                }
                _ => {}
            },
            Self::Trades {
                target_ticker,
                leg,
                side,
                producer,
            } => {
                if frame_type != "trade" {
                    return FrameAction::Continue;
                }
                let Ok(dto) = serde_json::from_str::<WsTradeMsg<'_>>(raw_msg.get()) else {
                    return FrameAction::Continue;
                };
                let msg_ticker = dto
                    .market_ticker
                    .as_deref()
                    .or(dto.ticker.as_deref())
                    .unwrap_or("");
                if msg_ticker != target_ticker.as_str() {
                    return FrameAction::Continue;
                }
                if let Some(trade) = decode_ws_trade_for_leg(&dto, leg, *side)
                    && producer.try_push(vec![trade]) == PushOutcome::Closed
                {
                    return FrameAction::ConsumerClosed;
                }
            }
        }
        FrameAction::Continue
    }
}

pub type SignerCacheSlot = Arc<Mutex<Option<(u64, Arc<KalshiSigner>)>>>;

pub async fn drive_ws_bridge(
    mut raw_stream: DataStream<WsMessage>,
    mut sink: WsStreamSink,
    session: Option<(&WsSession, &ChannelRefTracker)>,
    signer_slot: Option<&SignerCacheSlot>,
) {
    let out_cancel = sink.cancel_token();
    let tracker = session.map(|(_, t)| t);
    loop {
        let next = tokio::select! {
            biased;
            _ = out_cancel.cancelled() => return,
            ev = raw_stream.recv() => ev,
        };
        match next {
            None => {
                sink.close(StreamCloseReason::Disconnected);
                return;
            }
            Some(StreamEvent::Item(WsMessage::Text(text))) => {
                match sink.handle_text(text.as_str(), tracker) {
                    FrameAction::Continue => {}
                    FrameAction::ConsumerClosed => return,
                    FrameAction::Close(reason) => {
                        if reason == StreamCloseReason::Authentication {
                            if let Some(slot) = signer_slot {
                                *slot.lock() = None;
                            }
                            if let Some((ws_session, _)) = session {
                                ws_session.close_with_reason(StreamCloseReason::Authentication);
                            }
                        }
                        sink.close(reason);
                        return;
                    }
                    FrameAction::ResubscribeOrderBook { ticker, old_sid } => {
                        if let Some((ws_session, tr)) = session
                            && !ws_session.is_closed()
                        {
                            let sid = old_sid.or_else(|| tr.sid_for("orderbook_delta", &ticker));
                            if let Some(sid_val) = sid {
                                let unsub = encode_unsubscribe_sids(tr.next_cmd_id(), &[sid_val]);
                                let _ = ws_session.send(unsub).await;
                            }
                            let tickers = [ticker];
                            let cmd_id = tr.next_cmd_id();
                            tr.record_pending_subscribe(
                                cmd_id,
                                "orderbook_delta",
                                tickers.to_vec(),
                            );
                            let sub = encode_subscribe(cmd_id, "orderbook_delta", &tickers);
                            let _ = ws_session.send(sub).await;
                        }
                    }
                }
            }
            Some(StreamEvent::Item(_)) => {}
            Some(StreamEvent::GapDetected) => {
                if let WsStreamSink::OrderBook {
                    book,
                    active_sid,
                    needs_replace_emit,
                    ..
                } = &mut sink
                {
                    book.reset();
                    *active_sid = None;
                    *needs_replace_emit = false;
                }
                sink.mark_gap();
            }
            Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                sink.close(reason);
                return;
            }
            Some(StreamEvent::Status(state)) => {
                sink.set_state(state);
            }
        }
    }
}

struct TrackerReleaseGuard {
    runtime: Handle,
    session: Arc<WsSession>,
    tracker: Arc<ChannelRefTracker>,
    epoch: u64,
    channel: &'static str,
    tickers: Vec<SmolStr>,
}

impl Drop for TrackerReleaseGuard {
    fn drop(&mut self) {
        let (unsub_sids, _) = self
            .tracker
            .release(self.epoch, self.channel, &self.tickers);
        if !unsub_sids.is_empty() && !self.session.is_closed() {
            let unsub_msg = encode_unsubscribe_sids(self.tracker.next_cmd_id(), &unsub_sids);
            let session = Arc::clone(&self.session);
            self.runtime.spawn(async move {
                let _ = session.send(unsub_msg).await;
            });
        }
    }
}

pub(crate) fn make_frame_filter(channel: &'static str, tickers: &[SmolStr]) -> WsMessageFilter {
    let owned_tickers: Vec<SmolStr> = tickers.to_vec();
    Arc::new(move |msg: &WsMessage| {
        let WsMessage::Text(text) = msg else {
            return false;
        };
        let s = text.as_str();
        if s.contains("\"error\"") || s.contains("\"subscribed\"") {
            return true;
        }
        let type_match = match channel {
            "ticker" => s.contains("\"ticker\""),
            "orderbook_delta" => {
                s.contains("\"orderbook_snapshot\"") || s.contains("\"orderbook_delta\"")
            }
            "trade" => s.contains("\"trade\""),
            _ => true,
        };
        if !type_match {
            return false;
        }
        owned_tickers.is_empty()
            || owned_tickers.len() > 8
            || owned_tickers.iter().any(|t| s.contains(t.as_str()))
    })
}

fn attach_ws_session(
    runtime: &Handle,
    session: Arc<WsSession>,
    tracker: Arc<ChannelRefTracker>,
    signer_slot: Option<SignerCacheSlot>,
    channel: &'static str,
    tickers: Vec<SmolStr>,
    sink: WsStreamSink,
) -> Result<(), MarketError> {
    let filter = make_frame_filter(channel, &tickers);
    let (tracker_epoch, newly_added) = tracker.acquire(channel, &tickers);

    let options = if tickers.len() == 1 {
        let topic_key = format_smolstr!("{channel}:{}", tickers[0]);
        let cmd_id = tracker.next_cmd_id();
        if !newly_added.is_empty() {
            tracker.record_pending_subscribe(cmd_id, channel, newly_added);
        }
        let sub_msg = encode_subscribe(cmd_id, channel, &tickers);
        WsSubscribeOptions::new(WS_STREAM_CAPACITY)
            .with_topic(topic_key, sub_msg, None)
            .with_filter(filter)
    } else {
        let mut opts = WsSubscribeOptions::new(WS_STREAM_CAPACITY).with_filter(filter);
        let cmd_id = tracker.next_cmd_id();
        tracker.record_pending_subscribe(cmd_id, channel, tickers.clone());
        opts.subscribe_payload = Some(encode_subscribe(cmd_id, channel, &tickers));
        opts
    };

    let raw_sub = match session.subscribe_with_options(options) {
        Ok(sub) => sub,
        Err(err) => {
            let _ = tracker.release(tracker_epoch, channel, &tickers);
            return Err(err);
        }
    };

    let (raw_stream, sub_guard) = raw_sub.into_parts();
    let rt_clone = runtime.clone();
    runtime.spawn(async move {
        let _release_guard = TrackerReleaseGuard {
            runtime: rt_clone,
            session: Arc::clone(&session),
            tracker: Arc::clone(&tracker),
            epoch: tracker_epoch,
            channel,
            tickers,
        };
        drive_ws_bridge(
            raw_stream,
            sink,
            Some((session.as_ref(), tracker.as_ref())),
            signer_slot.as_ref(),
        )
        .await;
        drop(sub_guard);
    });
    Ok(())
}

async fn open_ws_stream(
    ctx: &VenueContext,
    ws_url: SmolStr,
    signer: Arc<KalshiSigner>,
    signer_slot: Option<SignerCacheSlot>,
    tracker: Arc<ChannelRefTracker>,
    channel: &'static str,
    tickers: Vec<SmolStr>,
    sink: WsStreamSink,
) -> Result<(), MarketError> {
    let headers = build_ws_headers(signer, ws_url.as_str())?;
    let cancel = ctx.transport.lifecycle().token();
    let key = WsConnKey {
        venue: VenueId::Kalshi,
        scope: SmolStr::new_static(KALSHI_PREDICT),
        url: ws_url,
    };
    let session = ctx
        .ws_pool
        .get_or_connect_with_headers(key, KALSHI_ROUTE_KEY, headers, None, &cancel)
        .await?;
    attach_ws_session(
        &ctx.runtime,
        session,
        tracker,
        signer_slot,
        channel,
        tickers,
        sink,
    )
}

pub async fn subscribe_series(
    ctx: &VenueContext,
    ws_url: SmolStr,
    signer: Arc<KalshiSigner>,
    signer_slot: Option<SignerCacheSlot>,
    tracker: Arc<ChannelRefTracker>,
    event: PredictionEventRef,
    legs: Vec<PredictionLegRef>,
) -> Result<DataStream<Vec<PredictionSeries>>, MarketError> {
    validate_kalshi_route(&event.route)?;
    if legs.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("at least one prediction leg is required"),
        });
    }

    let mut tickers = Vec::with_capacity(legs.len());
    let mut legs_by_ticker: AHashMap<SmolStr, Vec<usize>> = AHashMap::with_capacity(legs.len());
    let mut parsed_legs = Vec::with_capacity(legs.len());

    for (idx, leg) in legs.into_iter().enumerate() {
        validate_kalshi_route(&leg.market.event.route)?;
        let ticker = leg.market.market_id.trim();
        if ticker.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("kalshi market ticker must not be empty"),
            });
        }
        let side = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
        let ticker_key = SmolStr::new(ticker);
        let entry = legs_by_ticker.entry(ticker_key.clone()).or_default();
        if entry.is_empty() {
            tickers.push(ticker_key);
        }
        entry.push(idx);
        parsed_legs.push((leg, side));
    }

    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::Series {
        legs: parsed_legs,
        legs_by_ticker,
        producer,
    };
    open_ws_stream(
        ctx,
        ws_url,
        signer,
        signer_slot,
        tracker,
        "ticker",
        tickers,
        sink,
    )
    .await?;
    Ok(out_stream)
}

pub async fn subscribe_order_book(
    ctx: &VenueContext,
    ws_url: SmolStr,
    signer: Arc<KalshiSigner>,
    signer_slot: Option<SignerCacheSlot>,
    tracker: Arc<ChannelRefTracker>,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError> {
    validate_kalshi_route(&event.route)?;
    validate_kalshi_route(&leg.market.event.route)?;
    let ticker = leg.market.market_id.trim();
    if ticker.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("kalshi market ticker must not be empty"),
        });
    }
    let target_side = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
    let target_ticker = SmolStr::new(ticker);
    let tickers = vec![target_ticker.clone()];
    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);

    let (book, active_sid) = match tracker.cached_book(target_ticker.as_str()) {
        Some(cached) if cached.is_initialized() => {
            let sid = tracker.sid_for("orderbook_delta", target_ticker.as_str());
            let initial = cached.project_replace_update(target_side, UnixMillis::now());
            let _ = producer.try_push(vec![initial]);
            (cached, sid)
        }
        _ => (KalshiReciprocalBook::new(), None),
    };

    let sink = WsStreamSink::OrderBook {
        target_ticker,
        target_side,
        book,
        active_sid,
        needs_replace_emit: false,
        producer,
    };
    open_ws_stream(
        ctx,
        ws_url,
        signer,
        signer_slot,
        tracker,
        "orderbook_delta",
        tickers,
        sink,
    )
    .await?;
    Ok(out_stream)
}

pub async fn subscribe_trades(
    ctx: &VenueContext,
    ws_url: SmolStr,
    signer: Arc<KalshiSigner>,
    signer_slot: Option<SignerCacheSlot>,
    tracker: Arc<ChannelRefTracker>,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<DataStream<Vec<PredictionTrade>>, MarketError> {
    validate_kalshi_route(&event.route)?;
    validate_kalshi_route(&leg.market.event.route)?;
    let ticker = leg.market.market_id.trim();
    if ticker.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("kalshi market ticker must not be empty"),
        });
    }
    let side = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
    let target_ticker = SmolStr::new(ticker);
    let tickers = vec![target_ticker.clone()];
    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::Trades {
        target_ticker,
        leg,
        side,
        producer,
    };
    open_ws_stream(
        ctx,
        ws_url,
        signer,
        signer_slot,
        tracker,
        "trade",
        tickers,
        sink,
    )
    .await?;
    Ok(out_stream)
}
