use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicU64, Ordering},
};

use ahash::{AHashMap, AHashSet};
use data_core::{
    decimal::Decimal,
    stream::{
        DataStream, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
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
    ws_pool::{WsConnKey, WsConnectHeaders, WsHeaderFactory, WsSession},
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use transport::ws::WsMessage;
use url::Url;

use crate::{
    book::{
        DeltaApplyOutcome, KalshiReciprocalBook, apply_ws_delta, apply_ws_snapshot,
        project_delta_update,
    },
    credentials::KalshiSigner,
    dto::{
        KALSHI_ROUTE_KEY, KalshiLegSide, KalshiTradeDto, WireTimestamp, WsErrorMsg,
        WsFrameEnvelope, WsOrderbookDeltaMsg, WsOrderbookSnapshotMsg, WsSubscribeCommand,
        WsSubscribeParams, WsTickerMsg, WsUnsubscribeCommand, WsUnsubscribeParams,
        decode_trade_for_leg, validate_kalshi_route,
    },
};

const WS_STREAM_CAPACITY: usize = 256;

#[derive(Default)]
struct TrackerState {
    epoch: u64,
    counts: AHashMap<(&'static str, SmolStr), usize>,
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

    pub fn acquire(&self, channel: &'static str, tickers: &[SmolStr]) -> u64 {
        let mut state = self.state.lock();
        for ticker in tickers {
            *state.counts.entry((channel, ticker.clone())).or_insert(0) += 1;
        }
        state.epoch
    }

    pub fn release(&self, epoch: u64, channel: &'static str, tickers: &[SmolStr]) -> Vec<SmolStr> {
        let mut state = self.state.lock();
        if state.epoch != epoch {
            return Vec::new();
        }
        let mut unsub = Vec::new();
        for ticker in tickers {
            let key = (channel, ticker.clone());
            if let Some(count) = state.counts.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    state.counts.remove(&key);
                    unsub.push(ticker.clone());
                }
            }
        }
        unsub
    }

    pub fn clear(&self) {
        let mut state = self.state.lock();
        state.epoch = state.epoch.wrapping_add(1);
        state.counts.clear();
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
    WsMessage::Text(SmolStr::new(text))
}

pub fn encode_unsubscribe(cmd_id: u64, channel: &'static str, tickers: &[SmolStr]) -> WsMessage {
    let payload = WsUnsubscribeCommand {
        id: cmd_id,
        cmd: "unsubscribe",
        params: WsUnsubscribeParams {
            sids: None,
            channels: Some(&[channel]),
            market_tickers: Some(tickers),
        },
    };
    let text =
        serde_json::to_string(&payload).expect("kalshi ws unsubscribe serialization is infallible");
    WsMessage::Text(SmolStr::new(text))
}

pub fn build_ws_headers(
    signer: Arc<KalshiSigner>,
    ws_url: &str,
) -> Result<WsConnectHeaders, MarketError> {
    let parsed = Url::parse(ws_url).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid kalshi websocket url"),
    })?;
    let ws_path = if parsed.path().is_empty() || parsed.path() == "/" {
        "/trade-api/ws/v2".to_owned()
    } else {
        parsed.path().to_owned()
    };
    let last_ts = Arc::new(AtomicI64::new(0));
    let factory: WsHeaderFactory = Arc::new(move || {
        let now_ms = UnixMillis::now().as_i64();
        let mut ts = now_ms;
        let _ = last_ts.try_update(Ordering::SeqCst, Ordering::SeqCst, |prev| {
            let next = if now_ms > prev { now_ms } else { prev + 1 };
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
        legs: Vec<PredictionLegRef>,
        legs_by_ticker: AHashMap<SmolStr, Vec<usize>>,
        producer: StreamProducer<Vec<PredictionSeries>>,
    },
    OrderBook {
        target_ticker: SmolStr,
        target_side: KalshiLegSide,
        book: KalshiReciprocalBook,
        producer: StreamProducer<Vec<PredictionOrderBookUpdate>>,
    },
    Trades {
        target_ticker: SmolStr,
        leg: PredictionLegRef,
        side: KalshiLegSide,
        producer: StreamProducer<Vec<PredictionTrade>>,
    },
}

enum FrameAction {
    Continue,
    Close(StreamCloseReason),
    ResubscribeOrderBook(SmolStr),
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

    fn handle_text(&mut self, text: &str) -> FrameAction {
        let Ok(frame) = serde_json::from_str::<WsFrameEnvelope>(text) else {
            return FrameAction::Continue;
        };
        if frame.frame_type.as_str() == "error" {
            if let Some(msg_val) = frame.msg
                && let Ok(err) = serde_json::from_value::<WsErrorMsg>(msg_val)
            {
                let is_auth = err.code == Some(401)
                    || err
                        .msg
                        .as_deref()
                        .is_some_and(|m| m.to_ascii_lowercase().contains("unauthor"));
                if is_auth {
                    return FrameAction::Close(StreamCloseReason::Authentication);
                }
            }
            return FrameAction::Continue;
        }

        let Some(msg_val) = frame.msg else {
            return FrameAction::Continue;
        };

        match self {
            Self::Series {
                legs,
                legs_by_ticker,
                producer,
            } => {
                if frame.frame_type.as_str() != "ticker" {
                    return FrameAction::Continue;
                }
                let Ok(ticker_msg) = serde_json::from_value::<WsTickerMsg>(msg_val) else {
                    return FrameAction::Continue;
                };
                let Some(indices) = legs_by_ticker.get(ticker_msg.market_ticker.as_str()) else {
                    return FrameAction::Continue;
                };
                let Some(yes_prob) = ticker_msg.yes_probability() else {
                    return FrameAction::Continue;
                };
                let timestamp = ticker_msg
                    .ts
                    .as_ref()
                    .and_then(WireTimestamp::to_unix_millis)
                    .unwrap_or_else(UnixMillis::now);

                let mut batch = Vec::with_capacity(indices.len());
                for &idx in indices {
                    let leg = &legs[idx];
                    let side = match KalshiLegSide::from_leg_id(leg.leg_id.as_str()) {
                        Ok(side) => side,
                        Err(_) => continue,
                    };
                    let probability = match side {
                        KalshiLegSide::Yes => yes_prob,
                        KalshiLegSide::No => {
                            (Decimal::ONE - yes_prob).clamp(Decimal::ZERO, Decimal::ONE)
                        }
                    };
                    batch.push(PredictionSeries {
                        leg: leg.clone(),
                        points: vec![PredictionPricePoint {
                            timestamp,
                            probability,
                        }],
                    });
                }
                if !batch.is_empty() {
                    let _ = producer.try_push(batch);
                }
            }
            Self::OrderBook {
                target_ticker,
                target_side,
                book,
                producer,
            } => match frame.frame_type.as_str() {
                "orderbook_snapshot" => {
                    let Ok(snap) = serde_json::from_value::<WsOrderbookSnapshotMsg>(msg_val) else {
                        return FrameAction::Continue;
                    };
                    if snap.market_ticker != *target_ticker {
                        return FrameAction::Continue;
                    }
                    apply_ws_snapshot(book, &snap, frame.seq);
                    let ts = snap
                        .ts
                        .as_ref()
                        .and_then(WireTimestamp::to_unix_millis)
                        .unwrap_or_else(UnixMillis::now);
                    let update = book.project_replace_update(*target_side, ts);
                    let _ = producer.try_push(vec![update]);
                }
                "orderbook_delta" => {
                    let Ok(delta) = serde_json::from_value::<WsOrderbookDeltaMsg>(msg_val) else {
                        return FrameAction::Continue;
                    };
                    if delta.market_ticker != *target_ticker {
                        return FrameAction::Continue;
                    }
                    match apply_ws_delta(book, &delta, frame.seq) {
                        Some(DeltaApplyOutcome::Applied {
                            side,
                            price,
                            new_quantity,
                        }) => {
                            let ts = delta
                                .ts
                                .as_ref()
                                .and_then(WireTimestamp::to_unix_millis)
                                .unwrap_or_else(UnixMillis::now);
                            let update =
                                project_delta_update(*target_side, side, price, new_quantity, ts);
                            let _ = producer.try_push(vec![update]);
                        }
                        Some(DeltaApplyOutcome::GapDetected) => {
                            book.reset();
                            producer.mark_gap();
                            return FrameAction::ResubscribeOrderBook(target_ticker.clone());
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
                if frame.frame_type.as_str() != "trade" {
                    return FrameAction::Continue;
                }
                let Ok(dto) = serde_json::from_value::<KalshiTradeDto>(msg_val) else {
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
                if let Some(trade) = decode_trade_for_leg(&dto, leg, *side) {
                    let _ = producer.try_push(vec![trade]);
                }
            }
        }
        FrameAction::Continue
    }
}

pub async fn drive_ws_bridge(
    mut raw_stream: DataStream<WsMessage>,
    mut sink: WsStreamSink,
    session: Option<(&WsSession, &ChannelRefTracker)>,
) {
    let out_cancel = sink.cancel_token();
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
            Some(StreamEvent::Item(WsMessage::Text(text))) => match sink.handle_text(text.as_str())
            {
                FrameAction::Continue => {}
                FrameAction::Close(reason) => {
                    sink.close(reason);
                    return;
                }
                FrameAction::ResubscribeOrderBook(ticker) => {
                    if let Some((ws_session, tracker)) = session
                        && !ws_session.is_closed()
                    {
                        let tickers = [ticker];
                        let unsub =
                            encode_unsubscribe(tracker.next_cmd_id(), "orderbook_delta", &tickers);
                        let _ = ws_session.send(unsub).await;
                        let sub =
                            encode_subscribe(tracker.next_cmd_id(), "orderbook_delta", &tickers);
                        let _ = ws_session.send(sub).await;
                    }
                }
            },
            Some(StreamEvent::Item(_)) => {}
            Some(StreamEvent::GapDetected) => {
                if let WsStreamSink::OrderBook { book, .. } = &mut sink {
                    book.reset();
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

fn attach_ws_session(
    runtime: &Handle,
    session: Arc<WsSession>,
    tracker: Arc<ChannelRefTracker>,
    channel: &'static str,
    tickers: Vec<SmolStr>,
    sink: WsStreamSink,
) -> Result<(), MarketError> {
    let sub_msg = encode_subscribe(tracker.next_cmd_id(), channel, &tickers);
    let raw_sub = session.subscribe(WS_STREAM_CAPACITY, Some(sub_msg), None)?;
    let tracker_epoch = tracker.acquire(channel, &tickers);
    let (raw_stream, sub_guard) = raw_sub.into_parts();
    runtime.spawn(async move {
        drive_ws_bridge(raw_stream, sink, Some((session.as_ref(), tracker.as_ref()))).await;
        drop(sub_guard);
        let to_unsub = tracker.release(tracker_epoch, channel, &tickers);
        if !to_unsub.is_empty() && !session.is_closed() {
            let unsub_msg = encode_unsubscribe(tracker.next_cmd_id(), channel, &to_unsub);
            let _ = session.send(unsub_msg).await;
        }
    });
    Ok(())
}

async fn open_ws_stream(
    ctx: &VenueContext,
    ws_url: SmolStr,
    signer: Arc<KalshiSigner>,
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
    attach_ws_session(&ctx.runtime, session, tracker, channel, tickers, sink)
}

pub async fn subscribe_series(
    ctx: &VenueContext,
    ws_url: SmolStr,
    signer: Arc<KalshiSigner>,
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

    let mut seen = AHashSet::with_capacity(legs.len());
    let mut tickers = Vec::with_capacity(legs.len());
    let mut legs_by_ticker: AHashMap<SmolStr, Vec<usize>> = AHashMap::with_capacity(legs.len());

    for (idx, leg) in legs.iter().enumerate() {
        validate_kalshi_route(&leg.market.event.route)?;
        let ticker = leg.market.market_id.trim();
        if ticker.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("kalshi market ticker must not be empty"),
            });
        }
        let _ = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
        let ticker_key = SmolStr::new(ticker);
        if seen.insert(ticker_key.clone()) {
            tickers.push(ticker_key.clone());
        }
        legs_by_ticker.entry(ticker_key).or_default().push(idx);
    }

    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::Series {
        legs,
        legs_by_ticker,
        producer,
    };
    open_ws_stream(ctx, ws_url, signer, tracker, "ticker", tickers, sink).await?;
    Ok(out_stream)
}

pub async fn subscribe_order_book(
    ctx: &VenueContext,
    ws_url: SmolStr,
    signer: Arc<KalshiSigner>,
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
    let sink = WsStreamSink::OrderBook {
        target_ticker,
        target_side,
        book: KalshiReciprocalBook::new(),
        producer,
    };
    open_ws_stream(
        ctx,
        ws_url,
        signer,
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
    open_ws_stream(ctx, ws_url, signer, tracker, "trade", tickers, sink).await?;
    Ok(out_stream)
}
