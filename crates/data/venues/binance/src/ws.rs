use std::{
    collections::VecDeque,
    fmt::Write as _,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use data_core::{
    decimal::Decimal,
    stream::{
        DataStream, PushOutcome, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
        data_stream_channel,
    },
    time::UnixMillis,
};
use http::HeaderMap;
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, ForceOrder, MarketTrade, OrderBookSnapshot, OrderBookUpdate,
        PositionSide, Ticker, TimeFrame, TradeSide,
    },
    venue::{CapabilityId, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::VenueContext,
    ws_pool::{WsConnKey, WsMessageFilter, WsSubscribeOptions, WsSubscription},
};
use serde::{Deserialize, de::DeserializeSeed};
use smol_str::{SmolStr, format_smolstr};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use transport::ws::{Utf8Bytes, WsMessage};

use crate::{
    dto::{
        CombinedStreamSeed, WsAggTradeEventDto, WsDepthEventDto, WsErrorFrame,
        WsForceOrderEventDto, WsKlineEventDto, WsTickerEventDto,
    },
    endpoints::{
        BINANCE_ROUTE_KEY, BinanceEndpoints, BinanceScope, CatalogIndex, WsChannelKind,
        binance_interval, depth_request_limit, lowercase_symbol, resolve_listing,
        resolve_ws_endpoint,
    },
    http::BinanceRateLimits,
    rest::fetch_order_book,
};

const STREAM_CAPACITY: usize = 256;
pub(crate) const MAX_SYNC_BUFFER: usize = 2_048;
const MAX_RESYNC_ATTEMPTS: usize = 3;
const SPOT_PACE_INTERVAL_MS: u64 = 250;
const SPOT_PACE_BURST_MS: u64 = 750;
const PERP_PACE_INTERVAL_MS: u64 = 125;
const PERP_PACE_BURST_MS: u64 = 875;

#[derive(Default)]
pub(crate) struct BinanceWsControlPacer {
    spot_next_ms: AtomicU64,
    perp_next_ms: AtomicU64,
}

impl BinanceWsControlPacer {
    fn slot(&self, scope: BinanceScope) -> (&AtomicU64, u64, u64) {
        match scope {
            BinanceScope::Spot => (
                &self.spot_next_ms,
                SPOT_PACE_INTERVAL_MS,
                SPOT_PACE_BURST_MS,
            ),
            BinanceScope::UsdMPerp => (
                &self.perp_next_ms,
                PERP_PACE_INTERVAL_MS,
                PERP_PACE_BURST_MS,
            ),
        }
    }

    pub(crate) fn compute_wait_ms(&self, scope: BinanceScope, now_ms: u64) -> u64 {
        let (slot, interval, burst) = self.slot(scope);
        let floor = now_ms.saturating_sub(burst);
        loop {
            let cur = slot.load(Ordering::Acquire);
            let effective = cur.max(floor);
            let next = effective.saturating_add(interval);
            if slot
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return effective.saturating_sub(now_ms);
            }
        }
    }

    pub(crate) async fn acquire(
        &self,
        scope: BinanceScope,
        cancel: &CancellationToken,
    ) -> Result<(), MarketError> {
        let now_ms = UnixMillis::now().as_i64() as u64;
        let wait_ms = self.compute_wait_ms(scope, now_ms);
        if wait_ms == 0 {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(MarketError::Cancelled),
            _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => Ok(()),
        }
    }

    pub(crate) fn reset(&self) {
        self.spot_next_ms.store(0, Ordering::Release);
        self.perp_next_ms.store(0, Ordering::Release);
    }
}

pub fn build_ws_batch_command(method: &'static str, streams: &[&str], id: u64) -> WsMessage {
    let extra_bytes: usize = streams.iter().map(|s| s.len() + 3).sum();
    let mut out = String::with_capacity(48 + method.len() + extra_bytes);
    out.push_str("{\"method\":\"");
    out.push_str(method);
    out.push_str("\",\"params\":[");
    for (idx, stream) in streams.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('"');
        for ch in stream.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c => out.push(c),
            }
        }
        out.push('"');
    }
    let _ = write!(out, "],\"id\":{id}}}");
    WsMessage::Text(Utf8Bytes::from(out))
}

pub fn build_ws_command(method: &'static str, stream: &str, id: u64) -> WsMessage {
    build_ws_batch_command(method, &[stream], id)
}

#[derive(Clone)]
pub struct BinanceWsFilterSpec {
    pub scope: BinanceScope,
    pub stream_name: SmolStr,
    pub event_type: &'static str,
    pub symbol_upper: Option<SmolStr>,
    pub sub_id: u64,
}

impl BinanceWsFilterSpec {
    pub fn matches_text(&self, text: &str) -> bool {
        binance_ws_matches_filter(
            self.scope,
            text,
            self.stream_name.as_str(),
            self.event_type,
            self.symbol_upper.as_deref(),
            self.sub_id,
        )
    }

    fn into_filter(self) -> WsMessageFilter {
        Arc::new(move |msg| match msg {
            WsMessage::Text(text) => self.matches_text(text.as_str()),
            _ => false,
        })
    }
}

pub fn binance_ws_matches_filter(
    scope: BinanceScope,
    text: &str,
    expected_stream: &str,
    expected_event: &str,
    expected_symbol_upper: Option<&str>,
    sub_id: u64,
) -> bool {
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return false;
    }
    i += 1;

    let mut matched_event = false;
    let mut matched_symbol = false;
    let mut saw_error = false;
    let mut saw_result = false;
    let mut frame_id: Option<u64> = None;

    loop {
        i = skip_ws(bytes, i);
        match bytes.get(i) {
            Some(&b'}') | None => break,
            Some(&b',') => {
                i += 1;
                continue;
            }
            Some(&b'"') => {}
            _ => return true,
        }
        let Some((key, next_i, key_escaped)) = scan_json_str(bytes, i) else {
            return true;
        };
        if key_escaped {
            return true;
        }
        i = skip_ws(bytes, next_i);
        if bytes.get(i) != Some(&b':') {
            return true;
        }
        i = skip_ws(bytes, i + 1);

        match (scope, key) {
            (BinanceScope::UsdMPerp, "stream") => {
                let Some((val, _, val_escaped)) = scan_json_str(bytes, i) else {
                    return true;
                };
                if val_escaped {
                    return true;
                }
                return val.eq_ignore_ascii_case(expected_stream);
            }
            (BinanceScope::Spot, "e") => {
                let Some((val, next_v, val_escaped)) = scan_json_str(bytes, i) else {
                    return true;
                };
                if val_escaped {
                    return true;
                }
                if val != expected_event {
                    return false;
                }
                matched_event = true;
                if expected_symbol_upper.is_none() || expected_event == "kline" || matched_symbol {
                    return true;
                }
                i = next_v;
                continue;
            }
            (BinanceScope::Spot, "s") => {
                let Some((val, next_v, val_escaped)) = scan_json_str(bytes, i) else {
                    return true;
                };
                if val_escaped {
                    return true;
                }
                if let Some(expected_sym) = expected_symbol_upper
                    && !val.eq_ignore_ascii_case(expected_sym)
                {
                    return false;
                }
                matched_symbol = true;
                if matched_event {
                    return true;
                }
                i = next_v;
                continue;
            }
            (_, "code" | "error") => {
                saw_error = true;
                let Some(next_v) = skip_json_value(bytes, i) else {
                    return true;
                };
                i = next_v;
                continue;
            }
            (_, "result") => {
                saw_result = true;
                let Some(next_v) = skip_json_value(bytes, i) else {
                    return true;
                };
                i = next_v;
                continue;
            }
            (_, "id") => {
                let (parsed, next_v) = scan_json_u64(bytes, i);
                frame_id = parsed;
                let Some(end_v) = next_v else {
                    return true;
                };
                i = end_v;
                continue;
            }
            _ => {
                let Some(next_v) = skip_json_value(bytes, i) else {
                    return true;
                };
                i = next_v;
            }
        }
    }

    if saw_error {
        return frame_id == Some(sub_id);
    }
    if saw_result {
        return false;
    }
    false
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while let Some(&b) = bytes.get(i) {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn scan_json_str(bytes: &[u8], start: usize) -> Option<(&str, usize, bool)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    let mut escaped = false;
    while let Some(&b) = bytes.get(i) {
        if b == b'\\' {
            escaped = true;
            i = i.checked_add(2)?;
            continue;
        }
        if b == b'"' {
            let slice = std::str::from_utf8(&bytes[start + 1..i]).ok()?;
            return Some((slice, i + 1, escaped));
        }
        i += 1;
    }
    None
}

fn scan_json_u64(bytes: &[u8], start: usize) -> (Option<u64>, Option<usize>) {
    let mut i = start;
    let mut val = 0u64;
    let mut digits = 0usize;
    let mut overflow = false;
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_digit() {
            digits += 1;
            if let Some(next) = val
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(b - b'0')))
            {
                val = next;
            } else {
                overflow = true;
            }
            i += 1;
        } else {
            break;
        }
    }
    if digits > 0 {
        return ((!overflow).then_some(val), Some(i));
    }
    (None, skip_json_value(bytes, start))
}

fn skip_json_value(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start)?;
    match first {
        b'"' => scan_json_str(bytes, start).map(|(_, next, _)| next),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = start;
            while let Some(&b) = bytes.get(i) {
                match b {
                    b'"' => {
                        let (_, next, _) = scan_json_str(bytes, i)?;
                        i = next;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth = depth.checked_sub(1)?;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = start;
            while let Some(&b) = bytes.get(i) {
                if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                    break;
                }
                i += 1;
            }
            (i > start).then_some(i)
        }
    }
}

pub(crate) fn is_ws_error_for_sub(text: &str, sub_id: u64) -> bool {
    let Ok(err) = serde_json::from_str::<WsErrorFrame>(text) else {
        return false;
    };
    let has_err = err.code.is_some() || err.error.is_some_and(|nested| nested.code != 0);
    has_err && err.id == Some(sub_id)
}

async fn open_ws_subscription(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    scope: BinanceScope,
    channel: WsChannelKind,
    stream_name: SmolStr,
    event_type: &'static str,
    symbol_upper: Option<SmolStr>,
    next_ws_id: &AtomicU64,
    ws_pacer: &BinanceWsControlPacer,
) -> Result<(WsSubscription, u64), MarketError> {
    let (pool_scope, url) = resolve_ws_endpoint(endpoints, ctx, scope, channel)?;
    let key = WsConnKey {
        venue: VenueId::Binance,
        scope: pool_scope,
        url,
    };
    let cancel = ctx.transport.lifecycle().token();
    ws_pacer.acquire(scope, &cancel).await?;
    let session = ctx
        .ws_pool
        .get_or_connect(key, BINANCE_ROUTE_KEY, HeaderMap::new(), None, &cancel)
        .await?;
    let sub_id = next_ws_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let unsub_id = next_ws_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let sub_msg = build_ws_command("SUBSCRIBE", stream_name.as_str(), sub_id);
    let unsub_msg = build_ws_command("UNSUBSCRIBE", stream_name.as_str(), unsub_id);
    let filter = BinanceWsFilterSpec {
        scope,
        stream_name: stream_name.clone(),
        event_type,
        symbol_upper,
        sub_id,
    }
    .into_filter();
    let options = WsSubscribeOptions::new(STREAM_CAPACITY)
        .with_topic(stream_name, sub_msg, Some(unsub_msg))
        .with_filter(filter);
    let sub = session.subscribe_with_options(options)?;
    Ok((sub, sub_id))
}

fn decode_ws_payload<'a, T: Deserialize<'a>>(
    scope: BinanceScope,
    text: &'a str,
    expected_stream: Option<&str>,
) -> Option<T> {
    match scope {
        BinanceScope::Spot => serde_json::from_str::<T>(text).ok(),
        BinanceScope::UsdMPerp => {
            let mut de = serde_json::Deserializer::from_str(text);
            let value = CombinedStreamSeed::<T>::new(expected_stream)
                .deserialize(&mut de)
                .ok()??;
            de.end().ok()?;
            Some(value)
        }
    }
}

pub fn parse_ws_kline(
    scope: BinanceScope,
    text: &str,
    symbol_upper: &str,
    interval: &str,
) -> Option<Candle> {
    let dto: WsKlineEventDto<'_> = decode_ws_payload(scope, text, None)?;
    if dto.event_type != "kline"
        || !dto.kline.symbol.eq_ignore_ascii_case(symbol_upper)
        || dto.kline.interval != interval
    {
        return None;
    }
    Some(Candle {
        open_time: dto.kline.open_time,
        open: dto.kline.open.0,
        high: dto.kline.high.0,
        low: dto.kline.low.0,
        close: dto.kline.close.0,
        volume: dto.kline.volume.0,
        quote_volume: dto.kline.quote_volume.0.unwrap_or(Decimal::ZERO),
        is_closed: dto.kline.is_closed,
    })
}

pub fn parse_ws_trade(scope: BinanceScope, text: &str, symbol_upper: &str) -> Option<MarketTrade> {
    let dto: WsAggTradeEventDto<'_> = decode_ws_payload(scope, text, None)?;
    if dto.event_type != "aggTrade" || !dto.symbol.eq_ignore_ascii_case(symbol_upper) {
        return None;
    }
    let side = if dto.is_buyer_maker {
        TradeSide::Sell
    } else {
        TradeSide::Buy
    };
    Some(MarketTrade {
        id: dto.agg_id,
        timestamp: dto.trade_time,
        side,
        price: dto.price.0,
        quantity: dto.qty.0,
    })
}

pub fn parse_ws_ticker(
    scope: BinanceScope,
    text: &str,
    symbol_upper: &str,
    listing: &ListingKey,
) -> Option<Ticker> {
    let dto: WsTickerEventDto<'_> = decode_ws_payload(scope, text, None)?;
    if dto.event_type != "24hrTicker" || !dto.symbol.eq_ignore_ascii_case(symbol_upper) {
        return None;
    }
    Some(Ticker {
        listing: listing.clone(),
        timestamp: dto.event_time.unwrap_or(UnixMillis::ZERO),
        monotonic_id: None,
        open: dto.open.0,
        high: dto.high.0,
        low: dto.low.0,
        last: dto.close.0,
        volume: dto.volume.0,
        quote_volume: dto.quote_volume.0,
        mark_price: None,
        index_price: None,
    })
}

pub fn parse_ws_force_order(text: &str, catalog: &CatalogIndex) -> Option<ForceOrder> {
    let dto: WsForceOrderEventDto<'_> =
        decode_ws_payload(BinanceScope::UsdMPerp, text, Some("!forceOrder@arr"))?;
    if dto.event_type != "forceOrder" {
        return None;
    }
    let position_side = match dto.order.side.as_ref() {
        "SELL" => PositionSide::Long,
        "BUY" => PositionSide::Short,
        _ => return None,
    };
    let price = dto
        .order
        .avg_price
        .0
        .filter(|d| *d > Decimal::ZERO)
        .or_else(|| dto.order.price.0.filter(|d| *d > Decimal::ZERO))?;
    let quantity = dto
        .order
        .filled_qty
        .0
        .filter(|d| *d > Decimal::ZERO)
        .or_else(|| dto.order.last_filled_qty.0.filter(|d| *d > Decimal::ZERO))
        .or_else(|| dto.order.orig_qty.0.filter(|d| *d > Decimal::ZERO))?;
    let listing = catalog
        .resolve_native_ref(BinanceScope::UsdMPerp, dto.order.symbol.as_ref())?
        .clone();
    Some(ForceOrder {
        listing,
        position_side,
        price,
        quantity,
        timestamp: dto.order.trade_time,
    })
}

pub fn parse_ws_depth(
    scope: BinanceScope,
    text: &str,
    symbol_upper: &str,
    listing: &ListingKey,
) -> Option<OrderBookUpdate> {
    let dto: WsDepthEventDto<'_> = decode_ws_payload(scope, text, None)?;
    if dto.event_type != "depthUpdate" || !dto.symbol.eq_ignore_ascii_case(symbol_upper) {
        return None;
    }
    Some(OrderBookUpdate {
        listing: listing.clone(),
        is_snapshot: false,
        first_sequence: dto.first_update_id,
        last_sequence: dto.final_update_id,
        previous_sequence: dto.prev_final_update_id,
        timestamp: dto.event_time,
        bids: dto.bids.0,
        asks: dto.asks.0,
    })
}

enum WsStreamSink {
    Candle {
        scope: BinanceScope,
        symbol_upper: SmolStr,
        interval: &'static str,
        producer: StreamProducer<Candle>,
    },
    Trade {
        scope: BinanceScope,
        symbol_upper: SmolStr,
        producer: StreamProducer<MarketTrade>,
    },
    Ticker {
        scope: BinanceScope,
        symbol_upper: SmolStr,
        listing: ListingKey,
        producer: StreamProducer<Ticker>,
    },
    ForceOrder {
        catalog: Arc<ArcSwap<CatalogIndex>>,
        producer: StreamProducer<ForceOrder>,
    },
}

enum SinkPush {
    Continue,
    Closed,
}

impl WsStreamSink {
    fn cancel_token(&self) -> CancellationToken {
        match self {
            Self::Candle { producer, .. } => producer.cancel_token(),
            Self::Trade { producer, .. } => producer.cancel_token(),
            Self::Ticker { producer, .. } => producer.cancel_token(),
            Self::ForceOrder { producer, .. } => producer.cancel_token(),
        }
    }

    fn set_state(&self, state: StreamState) {
        match self {
            Self::Candle { producer, .. } => producer.set_state(state),
            Self::Trade { producer, .. } => producer.set_state(state),
            Self::Ticker { producer, .. } => producer.set_state(state),
            Self::ForceOrder { producer, .. } => producer.set_state(state),
        }
    }

    fn mark_gap(&self) {
        match self {
            Self::Candle { producer, .. } => producer.mark_gap(),
            Self::Trade { producer, .. } => producer.mark_gap(),
            Self::Ticker { producer, .. } => producer.mark_gap(),
            Self::ForceOrder { producer, .. } => producer.mark_gap(),
        }
    }

    fn push_text(&self, text: &str, in_gap: &mut bool) -> SinkPush {
        let outcome = match self {
            Self::Candle {
                scope,
                symbol_upper,
                interval,
                producer,
            } => match parse_ws_kline(*scope, text, symbol_upper.as_str(), interval) {
                Some(item) => producer.try_push(item),
                None => return SinkPush::Continue,
            },
            Self::Trade {
                scope,
                symbol_upper,
                producer,
            } => match parse_ws_trade(*scope, text, symbol_upper.as_str()) {
                Some(item) => producer.try_push(item),
                None => return SinkPush::Continue,
            },
            Self::Ticker {
                scope,
                symbol_upper,
                listing,
                producer,
            } => match parse_ws_ticker(*scope, text, symbol_upper.as_str(), listing) {
                Some(item) => producer.try_push(item),
                None => return SinkPush::Continue,
            },
            Self::ForceOrder { catalog, producer } => {
                let guard = catalog.load();
                match parse_ws_force_order(text, &guard) {
                    Some(item) => producer.try_push(item),
                    None => return SinkPush::Continue,
                }
            }
        };
        match outcome {
            PushOutcome::Delivered => {
                if *in_gap {
                    *in_gap = false;
                    self.set_state(StreamState::Live);
                }
                SinkPush::Continue
            }
            PushOutcome::BackpressureGap => {
                *in_gap = true;
                SinkPush::Continue
            }
            PushOutcome::Closed => SinkPush::Closed,
        }
    }

    fn close(self, reason: StreamCloseReason) {
        match self {
            Self::Candle { producer, .. } => producer.close(reason),
            Self::Trade { producer, .. } => producer.close(reason),
            Self::Ticker { producer, .. } => producer.close(reason),
            Self::ForceOrder { producer, .. } => producer.close(reason),
        }
    }
}

fn spawn_ws_sink(runtime: &Handle, ws_sub: WsSubscription, sub_id: u64, sink: WsStreamSink) {
    let cancel = sink.cancel_token();
    let (mut raw_stream, guard) = ws_sub.into_parts();
    runtime.spawn(async move {
        let mut close_reason = StreamCloseReason::Disconnected;
        let mut in_gap = false;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    close_reason = StreamCloseReason::Cancelled;
                    break;
                }
                event = raw_stream.recv() => {
                    match event {
                        None => break,
                        Some(StreamEvent::Status(state)) => {
                            if let StreamState::Closed(reason) = state {
                                close_reason = reason;
                            }
                            if matches!(state, StreamState::Live) {
                                in_gap = false;
                            }
                            sink.set_state(state);
                        }
                        Some(StreamEvent::GapDetected) => {
                            in_gap = true;
                            sink.mark_gap();
                        }
                        Some(StreamEvent::Item(WsMessage::Text(text))) => {
                            if is_ws_error_for_sub(text.as_str(), sub_id) {
                                close_reason = StreamCloseReason::Protocol;
                                break;
                            }
                            if matches!(sink.push_text(text.as_str(), &mut in_gap), SinkPush::Closed) {
                                close_reason = StreamCloseReason::Cancelled;
                                break;
                            }
                        }
                        Some(StreamEvent::Item(_)) => {}
                    }
                }
            }
        }
        sink.close(close_reason);
        drop(guard);
    });
}

pub(crate) async fn subscribe_candles(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    timeframe: TimeFrame,
    adjustment: Adjustment,
    next_ws_id: &AtomicU64,
    catalog: &ArcSwap<CatalogIndex>,
    ws_pacer: &BinanceWsControlPacer,
) -> Result<DataStream<Candle>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    if adjustment != Adjustment::None {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("binance does not support price adjustments"),
        });
    }
    let interval = binance_interval(scope, timeframe)?;
    let stream_name = format_smolstr!(
        "{}@kline_{}",
        lowercase_symbol(symbol_upper.as_str()),
        interval
    );
    let (ws_sub, sub_id) = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Market,
        stream_name,
        "kline",
        Some(symbol_upper.clone()),
        next_ws_id,
        ws_pacer,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        sub_id,
        WsStreamSink::Candle {
            scope,
            symbol_upper,
            interval,
            producer,
        },
    );
    Ok(stream)
}

pub(crate) async fn subscribe_trades(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    next_ws_id: &AtomicU64,
    catalog: &ArcSwap<CatalogIndex>,
    ws_pacer: &BinanceWsControlPacer,
) -> Result<DataStream<MarketTrade>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    let stream_name = format_smolstr!("{}@aggTrade", lowercase_symbol(symbol_upper.as_str()));
    let (ws_sub, sub_id) = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Market,
        stream_name,
        "aggTrade",
        Some(symbol_upper.clone()),
        next_ws_id,
        ws_pacer,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        sub_id,
        WsStreamSink::Trade {
            scope,
            symbol_upper,
            producer,
        },
    );
    Ok(stream)
}

pub(crate) async fn subscribe_ticker(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    next_ws_id: &AtomicU64,
    catalog: &ArcSwap<CatalogIndex>,
    ws_pacer: &BinanceWsControlPacer,
) -> Result<DataStream<Ticker>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    let stream_name = format_smolstr!("{}@ticker", lowercase_symbol(symbol_upper.as_str()));
    let (ws_sub, sub_id) = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Market,
        stream_name,
        "24hrTicker",
        Some(symbol_upper.clone()),
        next_ws_id,
        ws_pacer,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        sub_id,
        WsStreamSink::Ticker {
            scope,
            symbol_upper,
            listing,
            producer,
        },
    );
    Ok(stream)
}

pub(crate) async fn subscribe_force_orders(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    route: VenueRoute,
    next_ws_id: &AtomicU64,
    catalog: Arc<ArcSwap<CatalogIndex>>,
    ws_pacer: &BinanceWsControlPacer,
) -> Result<DataStream<ForceOrder>, MarketError> {
    BinanceScope::require_perp(&route, CapabilityId::ForceOrder)?;
    let (ws_sub, sub_id) = open_ws_subscription(
        endpoints,
        ctx,
        BinanceScope::UsdMPerp,
        WsChannelKind::Market,
        SmolStr::new_static("!forceOrder@arr"),
        "forceOrder",
        None,
        next_ws_id,
        ws_pacer,
    )
    .await?;
    let (producer, stream) = data_stream_channel(STREAM_CAPACITY);
    spawn_ws_sink(
        &ctx.runtime,
        ws_sub,
        sub_id,
        WsStreamSink::ForceOrder { catalog, producer },
    );
    Ok(stream)
}

#[derive(Clone, Copy)]
enum DepthSyncState {
    AwaitBridge { snapshot_id: u64 },
    Synced { last_u: u64 },
}

pub enum DepthAction {
    Ignore,
    Emit(OrderBookUpdate),
    Resync(OrderBookUpdate),
}

pub struct DepthSyncEngine {
    scope: BinanceScope,
    state: DepthSyncState,
}

impl DepthSyncEngine {
    pub const fn new(scope: BinanceScope, snapshot_id: u64) -> Self {
        Self {
            scope,
            state: DepthSyncState::AwaitBridge { snapshot_id },
        }
    }

    pub fn apply(&mut self, update: OrderBookUpdate) -> DepthAction {
        if update.first_sequence > update.last_sequence {
            return DepthAction::Resync(update);
        }
        match self.state {
            DepthSyncState::AwaitBridge { snapshot_id } => match self.scope {
                BinanceScope::Spot => {
                    if update.last_sequence <= snapshot_id {
                        DepthAction::Ignore
                    } else if let Some(next_id) = snapshot_id.checked_add(1)
                        && update.first_sequence <= next_id
                    {
                        self.state = DepthSyncState::Synced {
                            last_u: update.last_sequence,
                        };
                        DepthAction::Emit(update)
                    } else {
                        DepthAction::Resync(update)
                    }
                }
                BinanceScope::UsdMPerp => {
                    if update.last_sequence < snapshot_id {
                        DepthAction::Ignore
                    } else if update.first_sequence <= snapshot_id
                        || update.previous_sequence == Some(snapshot_id)
                    {
                        self.state = DepthSyncState::Synced {
                            last_u: update.last_sequence,
                        };
                        DepthAction::Emit(update)
                    } else {
                        DepthAction::Resync(update)
                    }
                }
            },
            DepthSyncState::Synced { last_u } => {
                if update.last_sequence <= last_u {
                    return DepthAction::Ignore;
                }
                let contiguous = match self.scope {
                    BinanceScope::Spot => last_u.checked_add(1) == Some(update.first_sequence),
                    BinanceScope::UsdMPerp => update.previous_sequence == Some(last_u),
                };
                if contiguous {
                    self.state = DepthSyncState::Synced {
                        last_u: update.last_sequence,
                    };
                    DepthAction::Emit(update)
                } else {
                    DepthAction::Resync(update)
                }
            }
        }
    }
}

fn snapshot_to_update(snapshot: OrderBookSnapshot) -> OrderBookUpdate {
    OrderBookUpdate {
        listing: snapshot.listing,
        is_snapshot: true,
        first_sequence: snapshot.sequence,
        last_sequence: snapshot.sequence,
        previous_sequence: None,
        timestamp: snapshot.timestamp,
        bids: snapshot.bids,
        asks: snapshot.asks,
    }
}

struct OrderBookTaskConfig {
    endpoints: Option<BinanceEndpoints>,
    ctx: VenueContext,
    scope: BinanceScope,
    listing: ListingKey,
    symbol_upper: SmolStr,
    depth: u16,
    sub_id: u64,
    catalog: Arc<ArcSwap<CatalogIndex>>,
    rate_limits: Arc<BinanceRateLimits>,
}

enum BufferOutcome {
    Synced(DepthSyncEngine),
    Closed(StreamCloseReason),
    ResyncFailed,
}

pub(crate) fn push_sync_buffer(
    buffer: &mut VecDeque<OrderBookUpdate>,
    update: OrderBookUpdate,
) -> bool {
    if buffer.len() >= MAX_SYNC_BUFFER {
        buffer.clear();
        return false;
    }
    buffer.push_back(update);
    true
}

async fn resync_snapshot(
    cfg: &OrderBookTaskConfig,
    raw_stream: &mut DataStream<WsMessage>,
    cancel: &CancellationToken,
    producer: &StreamProducer<OrderBookUpdate>,
    buffer: &mut VecDeque<OrderBookUpdate>,
) -> BufferOutcome {
    let mut backoff_ms = 50u64;
    for attempt in 0..MAX_RESYNC_ATTEMPTS {
        if cancel.is_cancelled() {
            return BufferOutcome::Closed(StreamCloseReason::Cancelled);
        }

        let fetch_fut = fetch_order_book(
            cfg.endpoints.as_ref(),
            &cfg.ctx,
            cfg.listing.clone(),
            cfg.depth,
            cancel,
            &cfg.catalog,
            &cfg.rate_limits,
        );
        tokio::pin!(fetch_fut);

        let mut raw_gap_during_fetch = false;
        let snapshot_res = loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return BufferOutcome::Closed(StreamCloseReason::Cancelled);
                }
                res = &mut fetch_fut => break res,
                event = raw_stream.recv() => match event {
                    None => return BufferOutcome::Closed(StreamCloseReason::Disconnected),
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        return BufferOutcome::Closed(reason);
                    }
                    Some(StreamEvent::Status(_)) => {}
                    Some(StreamEvent::GapDetected) => {
                        buffer.clear();
                        raw_gap_during_fetch = true;
                    }
                    Some(StreamEvent::Item(WsMessage::Text(text))) => {
                        if is_ws_error_for_sub(text.as_str(), cfg.sub_id) {
                            return BufferOutcome::Closed(StreamCloseReason::Protocol);
                        }
                        if let Some(update) = parse_ws_depth(
                            cfg.scope,
                            text.as_str(),
                            cfg.symbol_upper.as_str(),
                            &cfg.listing,
                        ) && !push_sync_buffer(buffer, update)
                        {
                            raw_gap_during_fetch = true;
                        }
                    }
                    Some(StreamEvent::Item(_)) => {}
                },
            }
        };

        let snapshot = match snapshot_res {
            Ok(snap) => snap,
            Err(MarketError::Cancelled) => {
                return BufferOutcome::Closed(StreamCloseReason::Cancelled);
            }
            Err(err) if err.is_retryable() && attempt + 1 < MAX_RESYNC_ATTEMPTS => {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        return BufferOutcome::Closed(StreamCloseReason::Cancelled);
                    }
                    _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                }
                backoff_ms = backoff_ms.saturating_mul(2);
                continue;
            }
            Err(_) => return BufferOutcome::ResyncFailed,
        };

        if raw_gap_during_fetch {
            buffer.clear();
        }

        let mut next_engine = DepthSyncEngine::new(cfg.scope, snapshot.sequence);
        let mut to_emit = Vec::with_capacity(buffer.len());
        let mut snapshot_behind = false;
        let mut internal_gap = false;

        while let Some(front) = buffer.pop_front() {
            match next_engine.apply(front) {
                DepthAction::Ignore => {}
                DepthAction::Emit(delta) => to_emit.push(delta),
                DepthAction::Resync(pending) => {
                    if to_emit.is_empty() {
                        buffer.push_front(pending);
                        snapshot_behind = true;
                    } else {
                        buffer.clear();
                        buffer.push_back(pending);
                        internal_gap = true;
                    }
                    break;
                }
            }
        }

        if snapshot_behind || internal_gap {
            if attempt + 1 < MAX_RESYNC_ATTEMPTS {
                continue;
            }
            return BufferOutcome::ResyncFailed;
        }

        match producer.try_push(snapshot_to_update(snapshot)) {
            PushOutcome::Delivered => {}
            PushOutcome::BackpressureGap => {
                buffer.clear();
                continue;
            }
            PushOutcome::Closed => return BufferOutcome::Closed(StreamCloseReason::Cancelled),
        }

        let mut backpressure = false;
        for delta in to_emit {
            match producer.try_push(delta) {
                PushOutcome::Delivered => {}
                PushOutcome::BackpressureGap => {
                    buffer.clear();
                    backpressure = true;
                    break;
                }
                PushOutcome::Closed => return BufferOutcome::Closed(StreamCloseReason::Cancelled),
            }
        }
        if backpressure {
            continue;
        }

        producer.set_state(StreamState::Live);
        return BufferOutcome::Synced(next_engine);
    }

    BufferOutcome::ResyncFailed
}

pub(crate) async fn subscribe_order_book(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    depth: u16,
    next_ws_id: &AtomicU64,
    catalog: &Arc<ArcSwap<CatalogIndex>>,
    rate_limits: &Arc<BinanceRateLimits>,
    ws_pacer: &BinanceWsControlPacer,
) -> Result<DataStream<OrderBookUpdate>, MarketError> {
    let (scope, symbol_upper) = resolve_listing(&listing, catalog)?;
    let _ = depth_request_limit(scope, depth)?;
    let stream_name = format_smolstr!("{}@depth@100ms", lowercase_symbol(symbol_upper.as_str()));
    let (ws_sub, sub_id) = open_ws_subscription(
        endpoints,
        ctx,
        scope,
        WsChannelKind::Depth,
        stream_name,
        "depthUpdate",
        Some(symbol_upper.clone()),
        next_ws_id,
        ws_pacer,
    )
    .await?;
    let (mut raw_stream, guard) = ws_sub.into_parts();

    let req_cancel = ctx.transport.lifecycle().token();
    let mut initial_buffer = VecDeque::with_capacity(16);
    let fetch_fut = fetch_order_book(
        endpoints,
        ctx,
        listing.clone(),
        depth,
        &req_cancel,
        catalog,
        rate_limits,
    );
    tokio::pin!(fetch_fut);

    let initial = loop {
        tokio::select! {
            biased;
            res = &mut fetch_fut => break res?,
            event = raw_stream.recv() => match event {
                Some(StreamEvent::Item(WsMessage::Text(text))) => {
                    if is_ws_error_for_sub(text.as_str(), sub_id) {
                        return Err(MarketError::Protocol {
                            reason: SmolStr::new_static("binance depth subscription rejected"),
                        });
                    }
                    if let Some(update) = parse_ws_depth(
                        scope,
                        text.as_str(),
                        symbol_upper.as_str(),
                        &listing,
                    ) {
                        let _ = push_sync_buffer(&mut initial_buffer, update);
                    }
                }
                Some(StreamEvent::GapDetected) => initial_buffer.clear(),
                _ => {}
            },
        }
    };
    let initial_seq = initial.sequence;

    let (producer, out_stream) = data_stream_channel(STREAM_CAPACITY);
    let _ = producer.try_push(snapshot_to_update(initial));
    producer.set_state(StreamState::Live);

    let cfg = OrderBookTaskConfig {
        endpoints: endpoints.cloned(),
        ctx: ctx.clone(),
        scope,
        listing,
        symbol_upper,
        depth,
        sub_id,
        catalog: Arc::clone(catalog),
        rate_limits: Arc::clone(rate_limits),
    };
    ctx.runtime.spawn(async move {
        run_order_book_task(
            cfg,
            raw_stream,
            guard,
            producer,
            initial_seq,
            initial_buffer,
        )
        .await;
    });
    Ok(out_stream)
}

async fn run_order_book_task(
    cfg: OrderBookTaskConfig,
    mut raw_stream: DataStream<WsMessage>,
    guard: market_runtime::ws_pool::WsSubscriptionGuard,
    producer: StreamProducer<OrderBookUpdate>,
    initial_seq: u64,
    mut buffer: VecDeque<OrderBookUpdate>,
) {
    let cancel = producer.cancel_token();
    let mut engine = DepthSyncEngine::new(cfg.scope, initial_seq);
    let mut close_reason = StreamCloseReason::Disconnected;

    let mut need_initial_resync = false;
    while let Some(update) = buffer.pop_front() {
        match engine.apply(update) {
            DepthAction::Ignore => {}
            DepthAction::Emit(delta) => match producer.try_push(delta) {
                PushOutcome::Delivered => {}
                PushOutcome::BackpressureGap => {
                    buffer.clear();
                    need_initial_resync = true;
                    break;
                }
                PushOutcome::Closed => {
                    producer.close(StreamCloseReason::Cancelled);
                    drop(guard);
                    return;
                }
            },
            DepthAction::Resync(pending) => {
                buffer.push_front(pending);
                need_initial_resync = true;
                break;
            }
        }
    }

    if need_initial_resync {
        producer.mark_gap();
        match resync_snapshot(&cfg, &mut raw_stream, &cancel, &producer, &mut buffer).await {
            BufferOutcome::Synced(next_engine) => engine = next_engine,
            BufferOutcome::Closed(reason) => {
                producer.close(reason);
                drop(guard);
                return;
            }
            BufferOutcome::ResyncFailed => {
                producer.close(StreamCloseReason::ResyncFailed);
                drop(guard);
                return;
            }
        }
    }

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                close_reason = StreamCloseReason::Cancelled;
                break;
            }
            event = raw_stream.recv() => {
                let mut trigger_resync = false;
                match event {
                    None => break,
                    Some(StreamEvent::Status(state)) => {
                        if let StreamState::Closed(reason) = state {
                            close_reason = reason;
                        }
                        producer.set_state(state);
                    }
                    Some(StreamEvent::GapDetected) => {
                        buffer.clear();
                        trigger_resync = true;
                    }
                    Some(StreamEvent::Item(WsMessage::Text(text))) => {
                        if is_ws_error_for_sub(text.as_str(), cfg.sub_id) {
                            close_reason = StreamCloseReason::Protocol;
                            break;
                        }
                        if let Some(update) = parse_ws_depth(
                            cfg.scope,
                            text.as_str(),
                            cfg.symbol_upper.as_str(),
                            &cfg.listing,
                        ) {
                            match engine.apply(update) {
                                DepthAction::Ignore => {}
                                DepthAction::Emit(delta) => match producer.try_push(delta) {
                                    PushOutcome::Delivered => {}
                                    PushOutcome::BackpressureGap => {
                                        buffer.clear();
                                        trigger_resync = true;
                                    }
                                    PushOutcome::Closed => {
                                        close_reason = StreamCloseReason::Cancelled;
                                        break;
                                    }
                                },
                                DepthAction::Resync(pending) => {
                                    buffer.clear();
                                    buffer.push_back(pending);
                                    trigger_resync = true;
                                }
                            }
                        }
                    }
                    Some(StreamEvent::Item(_)) => {}
                }
                if trigger_resync {
                    producer.mark_gap();
                    match resync_snapshot(&cfg, &mut raw_stream, &cancel, &producer, &mut buffer).await {
                        BufferOutcome::Synced(next_engine) => engine = next_engine,
                        BufferOutcome::Closed(reason) => {
                            close_reason = reason;
                            break;
                        }
                        BufferOutcome::ResyncFailed => {
                            close_reason = StreamCloseReason::ResyncFailed;
                            break;
                        }
                    }
                }
            }
        }
    }

    producer.close(close_reason);
    drop(guard);
}
