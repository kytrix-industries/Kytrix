use std::{borrow::Cow, fmt, sync::Arc, time::Duration};

use ahash::AHashMap;
use data_core::{
    decimal::Decimal,
    stream::{
        DataStream, PushOutcome, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
        data_stream_channel,
    },
};
use http::HeaderMap;
use market_model::{
    error::MarketError,
    market::OrderBookLevel,
    prediction::{
        PredictionEventRef, PredictionLegRef, PredictionOrderBookUpdate, PredictionPricePoint,
        PredictionSeries, PredictionTrade,
    },
    venue::{POLYMARKET_PREDICT, VenueId},
};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{KeepaliveSpec, WsConnKey, WsMessageFilter, WsSession, WsSubscribeOptions},
};
use parking_lot::Mutex;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeSeed, SeqAccess, Visitor},
};
use smol_str::{SmolStr, format_smolstr};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use transport::ws::{Utf8Bytes, WsMessage};

use crate::{
    adapter::validate_predict_route,
    clob::{ClobBookLevelDto, parse_trade_side, validate_leg_token},
    http_client::{POLYMARKET_ROUTE_KEY, WireNumber, WireTimestamp},
};

pub const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const WS_STREAM_CAPACITY: usize = 256;
const RESYNC_COOLDOWN: Duration = Duration::from_secs(1);

#[derive(Default)]
struct TrackerState {
    epoch: u64,
    counts: AHashMap<SmolStr, usize>,
}

#[derive(Default)]
pub struct AssetRefTracker {
    state: Mutex<TrackerState>,
}

impl AssetRefTracker {
    pub fn acquire(&self, assets: &[SmolStr]) -> u64 {
        let mut state = self.state.lock();
        for asset in assets {
            *state.counts.entry(asset.clone()).or_insert(0) += 1;
        }
        state.epoch
    }

    pub fn release(&self, epoch: u64, assets: &[SmolStr]) -> Vec<SmolStr> {
        let mut state = self.state.lock();
        if state.epoch != epoch {
            return Vec::new();
        }
        let mut unsub = Vec::new();
        for asset in assets {
            if let Some(count) = state.counts.get_mut(asset) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    state.counts.remove(asset);
                    unsub.push(asset.clone());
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

#[derive(Serialize)]
struct WsSubscribePayload<'a> {
    #[serde(rename = "assets_ids")]
    assets_ids: &'a [SmolStr],
    #[serde(rename = "type")]
    channel_type: &'static str,
    #[serde(rename = "operation")]
    operation: &'static str,
    #[serde(rename = "custom_feature_enabled")]
    custom_feature_enabled: bool,
}

#[derive(Serialize)]
struct WsUnsubscribePayload<'a> {
    #[serde(rename = "assets_ids")]
    assets_ids: &'a [SmolStr],
    #[serde(rename = "operation")]
    operation: &'static str,
}

pub fn encode_subscribe(assets_ids: &[SmolStr]) -> WsMessage {
    let payload = WsSubscribePayload {
        assets_ids,
        channel_type: "market",
        operation: "subscribe",
        custom_feature_enabled: true,
    };
    let text = serde_json::to_string(&payload).expect("ws subscribe serialization is infallible");
    WsMessage::Text(Utf8Bytes::from(text))
}

pub fn encode_unsubscribe(assets_ids: &[SmolStr]) -> WsMessage {
    let payload = WsUnsubscribePayload {
        assets_ids,
        operation: "unsubscribe",
    };
    let text = serde_json::to_string(&payload).expect("ws unsubscribe serialization is infallible");
    WsMessage::Text(Utf8Bytes::from(text))
}

pub fn midpoint_probability(
    best_bid: Option<Decimal>,
    best_ask: Option<Decimal>,
) -> Option<Decimal> {
    match (best_bid, best_ask) {
        (Some(bid), Some(ask)) => Some(
            bid.checked_add(ask)
                .map(|sum| sum / Decimal::TWO)
                .unwrap_or_else(|| {
                    let (lo, hi) = if bid <= ask { (bid, ask) } else { (ask, bid) };
                    hi.checked_sub(lo)
                        .and_then(|diff| lo.checked_add(diff / Decimal::TWO))
                        .unwrap_or_else(|| (lo / Decimal::TWO).saturating_add(hi / Decimal::TWO))
                }),
        ),
        (Some(bid), None) => Some(bid),
        (None, Some(ask)) => Some(ask),
        (None, None) => None,
    }
}

fn unit_prob_wire(field: Option<WireNumber>) -> Option<Decimal> {
    field
        .and_then(WireNumber::to_decimal)
        .filter(|d| *d >= Decimal::ZERO && *d <= Decimal::ONE)
}

fn non_negative_wire(field: Option<WireNumber>) -> Option<Decimal> {
    field
        .and_then(WireNumber::to_decimal)
        .filter(|d| !d.is_sign_negative())
}

fn positive_wire(field: Option<WireNumber>) -> Option<Decimal> {
    field
        .and_then(WireNumber::to_decimal)
        .filter(|d| *d > Decimal::ZERO)
}

struct StreamOneOrMany<T, F> {
    handler: F,
    _marker: std::marker::PhantomData<fn(T)>,
}

impl<'de, T, F> Visitor<'de> for StreamOneOrMany<T, F>
where
    T: Deserialize<'de>,
    F: FnMut(T),
{
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array of events")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self::Value, A::Error> {
        while let Some(item) = seq.next_element::<T>()? {
            (self.handler)(item);
        }
        Ok(())
    }
}

impl<'de, T, F> DeserializeSeed<'de> for StreamOneOrMany<T, F>
where
    T: Deserialize<'de>,
    F: FnMut(T),
{
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

fn stream_ws_events<'de, T, F>(text: &'de str, mut on_event: F)
where
    T: Deserialize<'de>,
    F: FnMut(T),
{
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == "PONG" {
        return;
    }
    match trimmed.as_bytes()[0] {
        b'{' => {
            if let Ok(ev) = serde_json::from_str::<T>(trimmed) {
                on_event(ev);
            }
        }
        b'[' => {
            let mut de = serde_json::Deserializer::from_str(trimmed);
            let seed = StreamOneOrMany {
                handler: on_event,
                _marker: std::marker::PhantomData,
            };
            let _ = seed.deserialize(&mut de);
        }
        _ => {}
    }
}

#[derive(Deserialize)]
struct WsBookPriceChangeDto<'a> {
    #[serde(borrow, default, rename = "asset_id")]
    asset_id: Cow<'a, str>,
    #[serde(default, rename = "price")]
    price: Option<WireNumber>,
    #[serde(default, rename = "size")]
    size: Option<WireNumber>,
    #[serde(borrow, default, rename = "side")]
    side: Cow<'a, str>,
}

#[derive(Default)]
struct FilteredBookLevels(Vec<OrderBookLevel>);

struct FilteredBookLevelsVisitor;

impl<'de> Visitor<'de> for FilteredBookLevelsVisitor {
    type Value = FilteredBookLevels;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an orderbook level array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut levels = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(entry) = seq.next_element::<ClobBookLevelDto>()? {
            if let Some(price) = entry
                .price
                .to_decimal()
                .filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE)
                && let Some(quantity) = entry.size.to_decimal().filter(|q| *q > Decimal::ZERO)
            {
                levels.push(OrderBookLevel { price, quantity });
            }
        }
        Ok(FilteredBookLevels(levels))
    }
}

impl<'de> Deserialize<'de> for FilteredBookLevels {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(FilteredBookLevelsVisitor)
    }
}

#[derive(Deserialize)]
struct WsBookEventDto<'a> {
    #[serde(borrow, default, rename = "event_type")]
    event_type: Cow<'a, str>,
    #[serde(borrow, default, rename = "asset_id")]
    asset_id: Option<Cow<'a, str>>,
    #[serde(default, rename = "timestamp")]
    timestamp: Option<WireTimestamp>,
    #[serde(default, rename = "bids")]
    bids: FilteredBookLevels,
    #[serde(default, rename = "asks")]
    asks: FilteredBookLevels,
    #[serde(borrow, default, rename = "price_changes")]
    price_changes: Vec<WsBookPriceChangeDto<'a>>,
    #[serde(default, rename = "new_tick_size")]
    new_tick_size: Option<WireNumber>,
    #[serde(default, rename = "price")]
    price: Option<WireNumber>,
    #[serde(default, rename = "last_trade_price")]
    last_trade_price: Option<WireNumber>,
}

pub fn decode_order_book_updates(text: &str, target_asset: &str) -> Vec<PredictionOrderBookUpdate> {
    let mut updates = Vec::new();
    stream_ws_events::<WsBookEventDto<'_>, _>(text, |event| {
        let Some(timestamp) = event.timestamp.and_then(WireTimestamp::to_unix_millis) else {
            return;
        };
        match event.event_type.as_ref() {
            "book" => {
                if event.asset_id.as_deref().map(str::trim) != Some(target_asset) {
                    return;
                }
                let mut bids = event.bids.0;
                bids.sort_unstable_by_key(|lvl| std::cmp::Reverse(lvl.price));
                let mut asks = event.asks.0;
                asks.sort_unstable_by_key(|lvl| lvl.price);
                updates.push(PredictionOrderBookUpdate::Replace {
                    bids,
                    asks,
                    timestamp,
                });
                if let Some(price) = unit_prob_wire(event.last_trade_price) {
                    updates.push(PredictionOrderBookUpdate::LastTrade { price, timestamp });
                }
            }
            "price_change" => {
                let mut bids = Vec::new();
                let mut asks = Vec::new();
                for change in &event.price_changes {
                    if change.asset_id.trim() != target_asset {
                        continue;
                    }
                    let Some(price) = unit_prob_wire(change.price) else {
                        continue;
                    };
                    let Some(quantity) = non_negative_wire(change.size) else {
                        continue;
                    };
                    let level = OrderBookLevel { price, quantity };
                    let side = change.side.trim();
                    if side.eq_ignore_ascii_case("buy") {
                        bids.push(level);
                    } else if side.eq_ignore_ascii_case("sell") {
                        asks.push(level);
                    }
                }
                if !bids.is_empty() || !asks.is_empty() {
                    updates.push(PredictionOrderBookUpdate::Levels {
                        bids,
                        asks,
                        timestamp,
                    });
                }
            }
            "tick_size_change" => {
                if event.asset_id.as_deref().map(str::trim) != Some(target_asset) {
                    return;
                }
                if let Some(tick_size) = event
                    .new_tick_size
                    .and_then(WireNumber::to_decimal)
                    .filter(|d| *d > Decimal::ZERO && *d <= Decimal::ONE)
                {
                    updates.push(PredictionOrderBookUpdate::TickSize {
                        tick_size,
                        timestamp,
                    });
                }
            }
            "last_trade_price" => {
                if event.asset_id.as_deref().map(str::trim) != Some(target_asset) {
                    return;
                }
                if let Some(price) = unit_prob_wire(event.price) {
                    updates.push(PredictionOrderBookUpdate::LastTrade { price, timestamp });
                }
            }
            _ => {}
        }
    });
    updates
}

#[derive(Default)]
struct BestBidScan(Option<Decimal>);

struct BestBidScanVisitor;

impl<'de> Visitor<'de> for BestBidScanVisitor {
    type Value = BestBidScan;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an orderbook bid level array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut best: Option<Decimal> = None;
        while let Some(entry) = seq.next_element::<ClobBookLevelDto>()? {
            if let Some(price) = entry
                .price
                .to_decimal()
                .filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE)
                && entry.size.to_decimal().is_some_and(|q| q > Decimal::ZERO)
            {
                best = Some(match best {
                    Some(prev) => prev.max(price),
                    None => price,
                });
            }
        }
        Ok(BestBidScan(best))
    }
}

impl<'de> Deserialize<'de> for BestBidScan {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(BestBidScanVisitor)
    }
}

#[derive(Default)]
struct BestAskScan(Option<Decimal>);

struct BestAskScanVisitor;

impl<'de> Visitor<'de> for BestAskScanVisitor {
    type Value = BestAskScan;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an orderbook ask level array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut best: Option<Decimal> = None;
        while let Some(entry) = seq.next_element::<ClobBookLevelDto>()? {
            if let Some(price) = entry
                .price
                .to_decimal()
                .filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE)
                && entry.size.to_decimal().is_some_and(|q| q > Decimal::ZERO)
            {
                best = Some(match best {
                    Some(prev) => prev.min(price),
                    None => price,
                });
            }
        }
        Ok(BestAskScan(best))
    }
}

impl<'de> Deserialize<'de> for BestAskScan {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(BestAskScanVisitor)
    }
}

#[derive(Deserialize)]
struct WsSeriesPriceChangeDto<'a> {
    #[serde(borrow, default, rename = "asset_id")]
    asset_id: Cow<'a, str>,
    #[serde(default, rename = "best_bid")]
    best_bid: Option<WireNumber>,
    #[serde(default, rename = "best_ask")]
    best_ask: Option<WireNumber>,
}

#[derive(Deserialize)]
struct WsSeriesEventDto<'a> {
    #[serde(borrow, default, rename = "event_type")]
    event_type: Cow<'a, str>,
    #[serde(borrow, default, rename = "asset_id")]
    asset_id: Option<Cow<'a, str>>,
    #[serde(default, rename = "timestamp")]
    timestamp: Option<WireTimestamp>,
    #[serde(default, rename = "bids")]
    bids: BestBidScan,
    #[serde(default, rename = "asks")]
    asks: BestAskScan,
    #[serde(borrow, default, rename = "price_changes")]
    price_changes: Vec<WsSeriesPriceChangeDto<'a>>,
    #[serde(default, rename = "best_bid")]
    best_bid: Option<WireNumber>,
    #[serde(default, rename = "best_ask")]
    best_ask: Option<WireNumber>,
    #[serde(default, rename = "price")]
    price: Option<WireNumber>,
    #[serde(default, rename = "last_trade_price")]
    last_trade_price: Option<WireNumber>,
}

pub fn decode_series_updates(
    text: &str,
    legs: &[PredictionLegRef],
    leg_index: &AHashMap<SmolStr, usize>,
) -> Vec<PredictionSeries> {
    if legs.is_empty() {
        return Vec::new();
    }
    let mut per_leg: Option<Vec<Vec<PredictionPricePoint>>> = None;
    let mut push_point = |idx: usize, point: PredictionPricePoint| {
        let slots = per_leg.get_or_insert_with(|| vec![Vec::new(); legs.len()]);
        slots[idx].push(point);
    };

    stream_ws_events::<WsSeriesEventDto<'_>, _>(text, |event| {
        let Some(timestamp) = event.timestamp.and_then(WireTimestamp::to_unix_millis) else {
            return;
        };
        match event.event_type.as_ref() {
            "best_bid_ask" => {
                let Some(&idx) = event
                    .asset_id
                    .as_deref()
                    .map(str::trim)
                    .and_then(|id| leg_index.get(id))
                else {
                    return;
                };
                let bid = unit_prob_wire(event.best_bid);
                let ask = unit_prob_wire(event.best_ask);
                if let Some(probability) = midpoint_probability(bid, ask) {
                    push_point(
                        idx,
                        PredictionPricePoint {
                            timestamp,
                            probability,
                        },
                    );
                }
            }
            "price_change" => {
                for change in &event.price_changes {
                    let Some(&idx) = leg_index.get(change.asset_id.trim()) else {
                        continue;
                    };
                    let bid = unit_prob_wire(change.best_bid);
                    let ask = unit_prob_wire(change.best_ask);
                    if let Some(probability) = midpoint_probability(bid, ask) {
                        push_point(
                            idx,
                            PredictionPricePoint {
                                timestamp,
                                probability,
                            },
                        );
                    }
                }
            }
            "last_trade_price" => {
                let Some(&idx) = event
                    .asset_id
                    .as_deref()
                    .map(str::trim)
                    .and_then(|id| leg_index.get(id))
                else {
                    return;
                };
                if let Some(probability) = unit_prob_wire(event.price) {
                    push_point(
                        idx,
                        PredictionPricePoint {
                            timestamp,
                            probability,
                        },
                    );
                }
            }
            "book" => {
                let Some(&idx) = event
                    .asset_id
                    .as_deref()
                    .map(str::trim)
                    .and_then(|id| leg_index.get(id))
                else {
                    return;
                };
                let prob = midpoint_probability(event.bids.0, event.asks.0)
                    .or_else(|| unit_prob_wire(event.last_trade_price));
                if let Some(probability) = prob {
                    push_point(
                        idx,
                        PredictionPricePoint {
                            timestamp,
                            probability,
                        },
                    );
                }
            }
            _ => {}
        }
    });

    let Some(slots) = per_leg else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, points) in slots.into_iter().enumerate() {
        if !points.is_empty() {
            out.push(PredictionSeries {
                leg: legs[idx].clone(),
                points,
            });
        }
    }
    out
}

#[derive(Deserialize)]
struct WsTradeEventDto<'a> {
    #[serde(borrow, default, rename = "event_type")]
    event_type: Cow<'a, str>,
    #[serde(borrow, default, rename = "asset_id")]
    asset_id: Option<Cow<'a, str>>,
    #[serde(default, rename = "timestamp")]
    timestamp: Option<WireTimestamp>,
    #[serde(default, rename = "price")]
    price: Option<WireNumber>,
    #[serde(default, rename = "size")]
    size: Option<WireNumber>,
    #[serde(borrow, default, rename = "side")]
    side: Option<Cow<'a, str>>,
    #[serde(
        borrow,
        default,
        rename = "transaction_hash",
        alias = "transactionHash"
    )]
    transaction_hash: Option<Cow<'a, str>>,
}

pub fn decode_trade_updates(
    text: &str,
    target_asset: &str,
    leg: &PredictionLegRef,
) -> Vec<PredictionTrade> {
    let mut trades = Vec::new();
    stream_ws_events::<WsTradeEventDto<'_>, _>(text, |event| {
        if event.event_type.as_ref() != "last_trade_price" {
            return;
        }
        if event.asset_id.as_deref().map(str::trim) != Some(target_asset) {
            return;
        }
        let Some(timestamp) = event.timestamp.and_then(WireTimestamp::to_unix_millis) else {
            return;
        };
        let Some(price) = non_negative_wire(event.price) else {
            return;
        };
        let Some(size) = positive_wire(event.size) else {
            return;
        };
        let Some(notional) = price.checked_mul(size) else {
            return;
        };
        let Some(side) = parse_trade_side(event.side.as_deref()) else {
            return;
        };
        let trade_id = event
            .transaction_hash
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .unwrap_or_else(|| {
                format_smolstr!("{target_asset}:{}:{}:{}", timestamp.as_i64(), price, size)
            });
        trades.push(PredictionTrade {
            trade_id,
            leg: leg.clone(),
            price,
            size,
            notional,
            side,
            timestamp,
        });
    });
    trades
}

pub enum WsStreamSink {
    Series {
        legs: Vec<PredictionLegRef>,
        leg_index: AHashMap<SmolStr, usize>,
        producer: StreamProducer<Vec<PredictionSeries>>,
    },
    OrderBook {
        target_asset: SmolStr,
        producer: StreamProducer<Vec<PredictionOrderBookUpdate>>,
    },
    Trades {
        target_asset: SmolStr,
        leg: PredictionLegRef,
        producer: StreamProducer<Vec<PredictionTrade>>,
    },
}

enum PushResult {
    Continue,
    NeedsOrderBookResync(SmolStr),
    ConsumerClosed,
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

    fn order_book_asset(&self) -> Option<&SmolStr> {
        match self {
            Self::OrderBook { target_asset, .. } => Some(target_asset),
            Self::Series { .. } | Self::Trades { .. } => None,
        }
    }

    fn push_text(&self, text: &str) -> PushResult {
        match self {
            Self::Series {
                legs,
                leg_index,
                producer,
            } => {
                let items = decode_series_updates(text, legs, leg_index);
                if !items.is_empty() && producer.try_push(items) == PushOutcome::Closed {
                    return PushResult::ConsumerClosed;
                }
            }
            Self::OrderBook {
                target_asset,
                producer,
            } => {
                let items = decode_order_book_updates(text, target_asset.as_str());
                if !items.is_empty() {
                    match producer.try_push(items) {
                        PushOutcome::Delivered => {}
                        PushOutcome::BackpressureGap => {
                            return PushResult::NeedsOrderBookResync(target_asset.clone());
                        }
                        PushOutcome::Closed => return PushResult::ConsumerClosed,
                    }
                }
            }
            Self::Trades {
                target_asset,
                leg,
                producer,
            } => {
                let items = decode_trade_updates(text, target_asset.as_str(), leg);
                if !items.is_empty() && producer.try_push(items) == PushOutcome::Closed {
                    return PushResult::ConsumerClosed;
                }
            }
        }
        PushResult::Continue
    }
}

async fn maybe_resync_order_book(
    session: Option<&WsSession>,
    asset: &SmolStr,
    last_resync: &mut Option<tokio::time::Instant>,
) {
    let Some(ws_session) = session else {
        return;
    };
    if ws_session.is_closed() {
        return;
    }
    let now = tokio::time::Instant::now();
    if last_resync.is_some_and(|prev| now.saturating_duration_since(prev) < RESYNC_COOLDOWN) {
        return;
    }
    *last_resync = Some(now);
    let _ = ws_session
        .send(encode_subscribe(std::slice::from_ref(asset)))
        .await;
}

pub async fn drive_ws_bridge(
    mut raw_stream: DataStream<WsMessage>,
    sink: WsStreamSink,
    session: Option<&WsSession>,
) {
    let out_cancel = sink.cancel_token();
    let mut last_resync: Option<tokio::time::Instant> = None;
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
            Some(StreamEvent::Item(WsMessage::Text(text))) => match sink.push_text(text.as_str()) {
                PushResult::Continue => {}
                PushResult::ConsumerClosed => return,
                PushResult::NeedsOrderBookResync(asset) => {
                    maybe_resync_order_book(session, &asset, &mut last_resync).await;
                }
            },
            Some(StreamEvent::Item(_)) => {}
            Some(StreamEvent::GapDetected) => {
                sink.mark_gap();
                if let Some(asset) = sink.order_book_asset().cloned() {
                    maybe_resync_order_book(session, &asset, &mut last_resync).await;
                }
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

struct AssetReleaseGuard {
    runtime: Handle,
    session: Arc<WsSession>,
    tracker: Arc<AssetRefTracker>,
    epoch: u64,
    asset_ids: Vec<SmolStr>,
}

impl Drop for AssetReleaseGuard {
    fn drop(&mut self) {
        let to_unsub = self.tracker.release(self.epoch, &self.asset_ids);
        if !to_unsub.is_empty() && !self.session.is_closed() {
            let unsub_msg = encode_unsubscribe(&to_unsub);
            let session = Arc::clone(&self.session);
            self.runtime.spawn(async move {
                let _ = session.send(unsub_msg).await;
            });
        }
    }
}

fn make_ws_filter(sink: &WsStreamSink, asset_ids: &[SmolStr]) -> WsMessageFilter {
    match sink {
        WsStreamSink::Trades { target_asset, .. } => {
            let asset = target_asset.clone();
            Arc::new(move |msg: &WsMessage| {
                let WsMessage::Text(text) = msg else {
                    return false;
                };
                let s = text.as_str();
                s != "PONG" && s.contains("\"last_trade_price\"") && s.contains(asset.as_str())
            })
        }
        WsStreamSink::OrderBook { target_asset, .. } => {
            let asset = target_asset.clone();
            Arc::new(move |msg: &WsMessage| {
                let WsMessage::Text(text) = msg else {
                    return false;
                };
                let s = text.as_str();
                s != "PONG" && s.contains(asset.as_str())
            })
        }
        WsStreamSink::Series { .. } => {
            let assets: Vec<SmolStr> = asset_ids.to_vec();
            Arc::new(move |msg: &WsMessage| {
                let WsMessage::Text(text) = msg else {
                    return false;
                };
                let s = text.as_str();
                if s == "PONG" {
                    return false;
                }
                assets.is_empty()
                    || assets.len() > 8
                    || assets.iter().any(|a| s.contains(a.as_str()))
            })
        }
    }
}

pub fn attach_ws_session(
    runtime: &Handle,
    session: Arc<WsSession>,
    tracker: Arc<AssetRefTracker>,
    asset_ids: Vec<SmolStr>,
    sink: WsStreamSink,
) -> Result<(), MarketError> {
    let filter = make_ws_filter(&sink, &asset_ids);
    let sub_msg = encode_subscribe(&asset_ids);
    let mut options = WsSubscribeOptions::new(WS_STREAM_CAPACITY).with_filter(filter);
    options.subscribe_payload = Some(sub_msg);
    let raw_sub = session.subscribe_with_options(options)?;
    let tracker_epoch = tracker.acquire(&asset_ids);
    let (raw_stream, sub_guard) = raw_sub.into_parts();
    let rt_clone = runtime.clone();
    runtime.spawn(async move {
        let _release_guard = AssetReleaseGuard {
            runtime: rt_clone,
            session: Arc::clone(&session),
            tracker: Arc::clone(&tracker),
            epoch: tracker_epoch,
            asset_ids,
        };
        drive_ws_bridge(raw_stream, sink, Some(session.as_ref())).await;
        drop(sub_guard);
    });
    Ok(())
}

async fn open_ws_stream(
    ctx: &VenueContext,
    ws_url: SmolStr,
    keepalive: KeepaliveSpec,
    tracker: Arc<AssetRefTracker>,
    asset_ids: Vec<SmolStr>,
    sink: WsStreamSink,
) -> Result<(), MarketError> {
    let cancel = ctx.transport.lifecycle().token();
    let key = WsConnKey {
        venue: VenueId::Polymarket,
        scope: SmolStr::new_static(POLYMARKET_PREDICT),
        url: ws_url,
    };
    let session = ctx
        .ws_pool
        .get_or_connect(
            key,
            POLYMARKET_ROUTE_KEY,
            HeaderMap::new(),
            Some(keepalive),
            &cancel,
        )
        .await?;
    attach_ws_session(&ctx.runtime, session, tracker, asset_ids, sink)
}

pub(crate) async fn subscribe_series(
    ctx: &VenueContext,
    ws_url: SmolStr,
    keepalive: KeepaliveSpec,
    tracker: Arc<AssetRefTracker>,
    event: PredictionEventRef,
    legs: Vec<PredictionLegRef>,
) -> Result<DataStream<Vec<PredictionSeries>>, MarketError> {
    validate_predict_route(&event.route)?;
    if legs.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("at least one prediction leg is required"),
        });
    }

    let mut asset_ids = Vec::with_capacity(legs.len());
    let mut leg_index = AHashMap::with_capacity(legs.len());
    for (idx, leg) in legs.iter().enumerate() {
        validate_predict_route(&leg.market.event.route)?;
        let token = leg.leg_id.trim();
        if token.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("prediction leg id must not be empty"),
            });
        }
        if !leg_index.contains_key(token) {
            let token_id = SmolStr::new(token);
            asset_ids.push(token_id.clone());
            leg_index.insert(token_id, idx);
        }
    }

    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::Series {
        legs,
        leg_index,
        producer,
    };
    open_ws_stream(ctx, ws_url, keepalive, tracker, asset_ids, sink).await?;
    Ok(out_stream)
}

pub(crate) async fn subscribe_order_book(
    ctx: &VenueContext,
    ws_url: SmolStr,
    keepalive: KeepaliveSpec,
    tracker: Arc<AssetRefTracker>,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError> {
    let target_asset = SmolStr::new(validate_leg_token(&event, &leg)?);
    let asset_ids = vec![target_asset.clone()];
    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::OrderBook {
        target_asset,
        producer,
    };
    open_ws_stream(ctx, ws_url, keepalive, tracker, asset_ids, sink).await?;
    Ok(out_stream)
}

pub(crate) async fn subscribe_trades(
    ctx: &VenueContext,
    ws_url: SmolStr,
    keepalive: KeepaliveSpec,
    tracker: Arc<AssetRefTracker>,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<DataStream<Vec<PredictionTrade>>, MarketError> {
    let target_asset = SmolStr::new(validate_leg_token(&event, &leg)?);
    let asset_ids = vec![target_asset.clone()];
    let (producer, out_stream) = data_stream_channel(WS_STREAM_CAPACITY);
    let sink = WsStreamSink::Trades {
        target_asset,
        leg,
        producer,
    };
    open_ws_stream(ctx, ws_url, keepalive, tracker, asset_ids, sink).await?;
    Ok(out_stream)
}
