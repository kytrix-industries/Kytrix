use std::{borrow::Cow, fmt};

use ahash::AHashMap;
use data_core::{decimal::Decimal, time::UnixMillis};
use futures::future::try_join_all;
use market_model::{
    error::MarketError,
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionEventRef, PredictionLegRef, PredictionOrderBook, PredictionPricePoint,
        PredictionRange, PredictionSeries, PredictionTrade,
    },
};
use market_runtime::adapter::VenueContext;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use smol_str::{SmolStr, format_smolstr};
use url::Url;

use crate::{
    adapter::validate_predict_route,
    http_client::{
        WireId, WireNumber, WireTimestamp, extend_url, get_bytes, get_json, parse_raw_decimal,
        post_bytes,
    },
};

const MAX_HISTORY_BATCH_SIZE: usize = 20;
const MAX_TRADES_LIMIT: usize = 500;
const SECS_HOUR_1: i64 = 3_600;
const SECS_HOUR_6: i64 = 21_600;
const SECS_DAY_1: i64 = 86_400;
const SECS_WEEK_1: i64 = 604_800;

pub struct HistoryWindow {
    pub fidelity: u32,
    pub interval: Option<&'static str>,
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
}

pub fn history_window(range: PredictionRange, now_secs: i64) -> HistoryWindow {
    match range {
        PredictionRange::Hour1 => HistoryWindow {
            fidelity: 1,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_HOUR_1)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Hour6 => HistoryWindow {
            fidelity: 5,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_HOUR_6)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Day1 => HistoryWindow {
            fidelity: 10,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_DAY_1)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Week1 => HistoryWindow {
            fidelity: 60,
            interval: None,
            start_ts: Some(now_secs.saturating_sub(SECS_WEEK_1)),
            end_ts: Some(now_secs),
        },
        PredictionRange::Month1 => HistoryWindow {
            fidelity: 60,
            interval: Some("1m"),
            start_ts: None,
            end_ts: None,
        },
        PredictionRange::All => HistoryWindow {
            fidelity: 720,
            interval: Some("max"),
            start_ts: None,
            end_ts: None,
        },
    }
}

#[derive(Serialize)]
struct BatchPricesHistoryRequest<'a> {
    #[serde(rename = "markets")]
    markets: &'a [SmolStr],
    #[serde(rename = "fidelity")]
    fidelity: u32,
    #[serde(rename = "interval", skip_serializing_if = "Option::is_none")]
    interval: Option<&'static str>,
    #[serde(rename = "start_ts", skip_serializing_if = "Option::is_none")]
    start_ts: Option<i64>,
    #[serde(rename = "end_ts", skip_serializing_if = "Option::is_none")]
    end_ts: Option<i64>,
}

#[derive(Deserialize)]
struct PriceHistoryPointDto<'a> {
    #[serde(rename = "t")]
    timestamp_secs: i64,
    #[serde(borrow, rename = "p")]
    price: &'a RawValue,
}

struct HistoryPointsVisitor;

impl<'de> Visitor<'de> for HistoryPointsVisitor {
    type Value = Vec<PredictionPricePoint>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sequence of price history points")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut points = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        let mut is_sorted_unique = true;
        let mut prev_ts: Option<UnixMillis> = None;
        while let Some(pt) = seq.next_element::<PriceHistoryPointDto<'de>>()? {
            let Some(timestamp) = UnixMillis::from_secs(pt.timestamp_secs) else {
                continue;
            };
            let Some(probability) =
                parse_raw_decimal(pt.price).filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE)
            else {
                continue;
            };
            if let Some(prev) = prev_ts
                && timestamp <= prev
            {
                is_sorted_unique = false;
            }
            prev_ts = Some(timestamp);
            points.push(PredictionPricePoint {
                timestamp,
                probability,
            });
        }
        if !is_sorted_unique {
            points.sort_unstable_by_key(|pt| pt.timestamp);
            points.dedup_by_key(|pt| pt.timestamp);
        }
        Ok(points)
    }
}

struct HistoryPointsSeq(Vec<PredictionPricePoint>);

impl<'de> Deserialize<'de> for HistoryPointsSeq {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(HistoryPointsVisitor).map(Self)
    }
}

struct HistoryMapSeed<'a> {
    out: &'a mut AHashMap<SmolStr, Vec<PredictionPricePoint>>,
}

impl<'de> DeserializeSeed<'de> for HistoryMapSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct MapVisitor<'a> {
            out: &'a mut AHashMap<SmolStr, Vec<PredictionPricePoint>>,
        }

        impl<'de> Visitor<'de> for MapVisitor<'_> {
            type Value = ();

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of token id to price history points")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                if let Some(hint) = map.size_hint() {
                    self.out.reserve(hint);
                }
                while let Some((asset_id, HistoryPointsSeq(points))) =
                    map.next_entry::<SmolStr, HistoryPointsSeq>()?
                {
                    self.out.insert(asset_id, points);
                }
                Ok(())
            }
        }

        deserializer.deserialize_map(MapVisitor { out: self.out })
    }
}

struct BatchHistoryResponseSeed<'a> {
    out: &'a mut AHashMap<SmolStr, Vec<PredictionPricePoint>>,
}

impl<'de> DeserializeSeed<'de> for BatchHistoryResponseSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct RespVisitor<'a> {
            out: &'a mut AHashMap<SmolStr, Vec<PredictionPricePoint>>,
        }

        impl<'de> Visitor<'de> for RespVisitor<'_> {
            type Value = ();

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a batch prices history response object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key == "history" {
                        map.next_value_seed(HistoryMapSeed { out: self.out })?;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(())
            }
        }

        deserializer.deserialize_map(RespVisitor { out: self.out })
    }
}

#[derive(Deserialize)]
pub struct ClobBookLevelDto {
    #[serde(rename = "price")]
    pub price: WireNumber,
    #[serde(rename = "size")]
    pub size: WireNumber,
}

#[derive(Deserialize)]
struct ClobBookResponse {
    #[serde(default, rename = "timestamp")]
    timestamp: Option<WireTimestamp>,
    #[serde(default, rename = "bids")]
    bids: Vec<ClobBookLevelDto>,
    #[serde(default, rename = "asks")]
    asks: Vec<ClobBookLevelDto>,
    #[serde(default, rename = "tick_size")]
    tick_size: Option<WireNumber>,
    #[serde(default, rename = "last_trade_price")]
    last_trade_price: Option<WireNumber>,
}

#[derive(Deserialize)]
struct DataApiTradeDto<'a> {
    #[serde(default, rename = "id")]
    id: Option<WireId>,
    #[serde(default, borrow, rename = "transactionHash")]
    transaction_hash: Option<Cow<'a, str>>,
    #[serde(default, borrow, rename = "asset")]
    asset: Option<Cow<'a, str>>,
    #[serde(default, borrow, rename = "asset_id")]
    asset_id: Option<Cow<'a, str>>,
    #[serde(default, borrow, rename = "conditionId")]
    condition_id: Option<Cow<'a, str>>,
    #[serde(default, borrow, rename = "market")]
    market: Option<Cow<'a, str>>,
    #[serde(default, borrow, rename = "price")]
    price: Option<&'a RawValue>,
    #[serde(default, borrow, rename = "size")]
    size: Option<&'a RawValue>,
    #[serde(default, borrow, rename = "side")]
    side: Option<Cow<'a, str>>,
    #[serde(default, rename = "timestamp")]
    timestamp: Option<WireTimestamp>,
}

pub fn parse_trade_side(raw: Option<&str>) -> Option<TradeSide> {
    let trimmed = raw?.trim();
    if trimmed.eq_ignore_ascii_case("buy") {
        Some(TradeSide::Buy)
    } else if trimmed.eq_ignore_ascii_case("sell") {
        Some(TradeSide::Sell)
    } else {
        None
    }
}

pub fn validate_leg_token<'a>(
    event: &PredictionEventRef,
    leg: &'a PredictionLegRef,
) -> Result<&'a str, MarketError> {
    validate_predict_route(&event.route)?;
    validate_predict_route(&leg.market.event.route)?;
    let token = leg.leg_id.trim();
    if token.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("prediction leg id must not be empty"),
        });
    }
    Ok(token)
}

pub fn parse_snapshot_levels(raw: &[ClobBookLevelDto], descending: bool) -> Vec<OrderBookLevel> {
    let mut levels = Vec::with_capacity(raw.len());
    for entry in raw {
        let Some(price) = entry
            .price
            .to_decimal()
            .filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE)
        else {
            continue;
        };
        let Some(quantity) = entry.size.to_decimal().filter(|q| *q > Decimal::ZERO) else {
            continue;
        };
        levels.push(OrderBookLevel { price, quantity });
    }
    if descending {
        levels.sort_unstable_by_key(|level| std::cmp::Reverse(level.price));
    } else {
        levels.sort_unstable_by_key(|level| level.price);
    }
    levels
}

fn decode_batch_history_into(
    bytes: &[u8],
    points_by_token: &mut AHashMap<SmolStr, Vec<PredictionPricePoint>>,
) -> Result<(), MarketError> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    BatchHistoryResponseSeed {
        out: points_by_token,
    }
    .deserialize(&mut de)
    .map_err(|err| MarketError::Protocol {
        reason: SmolStr::new(err.to_string()),
    })?;
    de.end().map_err(|err| MarketError::Protocol {
        reason: SmolStr::new(err.to_string()),
    })
}

pub fn decode_batch_history_json(
    bytes: &[u8],
) -> Result<AHashMap<SmolStr, Vec<PredictionPricePoint>>, MarketError> {
    let mut out = AHashMap::new();
    decode_batch_history_into(bytes, &mut out)?;
    Ok(out)
}

pub(crate) async fn fetch_prediction_series(
    ctx: &VenueContext,
    clob_url: &Url,
    event: PredictionEventRef,
    legs: Vec<PredictionLegRef>,
    range: PredictionRange,
) -> Result<Vec<PredictionSeries>, MarketError> {
    validate_predict_route(&event.route)?;
    if legs.is_empty() {
        return Ok(Vec::new());
    }

    let mut token_uses: AHashMap<SmolStr, usize> = AHashMap::with_capacity(legs.len());
    let mut unique_tokens = Vec::with_capacity(legs.len());
    for leg in &legs {
        validate_predict_route(&leg.market.event.route)?;
        let token = leg.leg_id.trim();
        if token.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("prediction leg id must not be empty"),
            });
        }
        let token_id = SmolStr::new(token);
        let count = token_uses.entry(token_id.clone()).or_insert(0);
        if *count == 0 {
            unique_tokens.push(token_id);
        }
        *count += 1;
    }

    let now_secs = jiff::Timestamp::now().as_second();
    let window = history_window(range, now_secs);
    let url = extend_url(clob_url, &["batch-prices-history"], &[]);

    let mut points_by_token: AHashMap<SmolStr, Vec<PredictionPricePoint>> =
        AHashMap::with_capacity(unique_tokens.len());

    let futs = unique_tokens.chunks(MAX_HISTORY_BATCH_SIZE).map(|chunk| {
        let req_url = url.clone();
        let payload = BatchPricesHistoryRequest {
            markets: chunk,
            fidelity: window.fidelity,
            interval: window.interval,
            start_ts: window.start_ts,
            end_ts: window.end_ts,
        };
        async move { post_bytes(ctx, req_url, &payload).await }
    });
    let responses = try_join_all(futs).await?;
    for body in responses {
        decode_batch_history_into(&body, &mut points_by_token)?;
    }

    let series = legs
        .into_iter()
        .map(|leg| {
            let token = leg.leg_id.trim();
            let remaining = token_uses.get_mut(token).map(|c| {
                *c = c.saturating_sub(1);
                *c
            });
            let points = if remaining == Some(0) {
                points_by_token.remove(token).unwrap_or_default()
            } else {
                points_by_token.get(token).cloned().unwrap_or_default()
            };
            PredictionSeries { leg, points }
        })
        .collect();
    Ok(series)
}

pub(crate) async fn fetch_prediction_order_book(
    ctx: &VenueContext,
    clob_url: &Url,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<PredictionOrderBook, MarketError> {
    let token = validate_leg_token(&event, &leg)?;

    let url = extend_url(clob_url, &["book"], &[("token_id", token)]);
    let resp: ClobBookResponse = get_json(ctx, url, true).await?;

    let timestamp = resp
        .timestamp
        .and_then(WireTimestamp::to_unix_millis)
        .ok_or_else(|| MarketError::Protocol {
            reason: SmolStr::new_static("missing or invalid polymarket order book timestamp"),
        })?;
    let tick_size = match resp.tick_size {
        Some(raw) => raw
            .to_decimal()
            .filter(|d| *d > Decimal::ZERO && *d <= Decimal::ONE)
            .ok_or_else(|| MarketError::Protocol {
                reason: SmolStr::new_static("invalid polymarket order book tick size"),
            })?,
        None => Decimal::new(1, 2),
    };
    let last_trade_price = resp
        .last_trade_price
        .and_then(WireNumber::to_decimal)
        .filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE);
    let bids = parse_snapshot_levels(&resp.bids, true);
    let asks = parse_snapshot_levels(&resp.asks, false);

    Ok(PredictionOrderBook {
        leg,
        tick_size,
        bids,
        asks,
        last_trade_price,
        timestamp,
    })
}

fn decode_trades_dtos<'a>(
    raw: Vec<DataApiTradeDto<'a>>,
    token: &str,
    leg: &PredictionLegRef,
    effective_limit: usize,
) -> Vec<PredictionTrade> {
    let market_id = leg.market.market_id.trim();
    let check_condition_id = market_id
        .get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("0x"));

    let mut trades = Vec::with_capacity(raw.len());
    for item in raw {
        if let Some(trade_asset) = item
            .asset
            .as_deref()
            .or(item.asset_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && trade_asset != token
        {
            continue;
        }
        if check_condition_id
            && let Some(cid) = item
                .condition_id
                .as_deref()
                .or(item.market.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            && !cid.eq_ignore_ascii_case(market_id)
        {
            continue;
        }
        let Some(price) = item
            .price
            .and_then(parse_raw_decimal)
            .filter(|p| !p.is_sign_negative())
        else {
            continue;
        };
        let Some(size) = item
            .size
            .and_then(parse_raw_decimal)
            .filter(|s| *s > Decimal::ZERO)
        else {
            continue;
        };
        let Some(notional) = price.checked_mul(size) else {
            continue;
        };
        let Some(side) = parse_trade_side(item.side.as_deref()) else {
            continue;
        };
        let Some(timestamp) = item.timestamp.and_then(WireTimestamp::to_trade_unix_millis) else {
            continue;
        };
        let trade_id = item
            .transaction_hash
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .or_else(|| {
                item.id
                    .as_ref()
                    .map(WireId::to_smol_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| {
                format_smolstr!("{token}:{}:{}:{}", timestamp.as_i64(), price, size)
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
    }
    trades.sort_by_key(|t| std::cmp::Reverse(t.timestamp));
    trades.truncate(effective_limit);
    trades
}

pub fn decode_trades_json(
    bytes: &[u8],
    leg: &PredictionLegRef,
    limit: usize,
) -> Result<Vec<PredictionTrade>, MarketError> {
    let raw: Vec<DataApiTradeDto<'_>> =
        serde_json::from_slice(bytes).map_err(|err| MarketError::Protocol {
            reason: SmolStr::new(err.to_string()),
        })?;
    let effective_limit = limit.min(MAX_TRADES_LIMIT);
    Ok(decode_trades_dtos(
        raw,
        leg.leg_id.trim(),
        leg,
        effective_limit,
    ))
}

pub(crate) async fn fetch_prediction_trades(
    ctx: &VenueContext,
    data_url: &Url,
    event: PredictionEventRef,
    leg: PredictionLegRef,
    limit: usize,
) -> Result<Vec<PredictionTrade>, MarketError> {
    let token = validate_leg_token(&event, &leg)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let effective_limit = limit.min(MAX_TRADES_LIMIT);
    let limit_str = format_smolstr!("{effective_limit}");
    let url = extend_url(
        data_url,
        &["trades"],
        &[("asset", token), ("limit", limit_str.as_str())],
    );
    let body = get_bytes(ctx, url, false).await?;
    decode_trades_json(&body, &leg, effective_limit)
}
