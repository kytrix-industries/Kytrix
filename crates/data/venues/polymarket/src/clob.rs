use std::fmt;

use ahash::{AHashMap, AHashSet};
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
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use smol_str::{SmolStr, format_smolstr};
use url::Url;

use crate::{
    adapter::validate_predict_route,
    http_client::{
        ConditionIdCache, WireNumber, WireTimestamp, decode_json_error, extend_url, get_bytes,
        get_json, normalize_condition_id, parse_raw_decimal,
    },
};

const MAX_CONCURRENT_HISTORY_REQUESTS: usize = 8;
pub const MAX_HISTORY_PAGES: usize = 8;
const MAX_TRADES_LIMIT: usize = 1_000;
pub const MAX_TRADES_PAGES: usize = 4;

const POW10_U64: [u64; 19] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
];

#[inline(always)]
fn scan_u64_digits(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let mut acc: u64 = 0;
    let mut idx = 0usize;
    let limit = bytes.len().min(18);
    while idx < limit {
        let d = bytes[idx].wrapping_sub(b'0');
        if d >= 10 {
            break;
        }
        acc = acc * 10 + u64::from(d);
        idx += 1;
    }
    if idx == 0
        || (idx > 1 && bytes[0] == b'0')
        || (idx < bytes.len() && bytes[idx].is_ascii_digit())
    {
        return None;
    }
    Some((acc, &bytes[idx..]))
}

#[inline(always)]
fn scan_unit_prob_ascii(bytes: &[u8]) -> Option<(Decimal, &[u8])> {
    if !bytes.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut acc: u64 = 0;
    let mut scale: u32 = 0;
    let mut saw_dot = false;
    let mut digits = 0usize;
    let mut idx = 0usize;
    while idx < bytes.len() {
        let b = bytes[idx];
        let d = b.wrapping_sub(b'0');
        if d < 10 {
            digits += 1;
            if digits > 18 {
                return None;
            }
            acc = acc * 10 + u64::from(d);
            scale += u32::from(saw_dot);
        } else if b == b'.' && !saw_dot {
            saw_dot = true;
        } else {
            break;
        }
        idx += 1;
    }
    let int_digits = digits - (scale as usize);
    if (saw_dot && scale == 0)
        || (int_digits > 1 && bytes[0] == b'0')
        || acc > POW10_U64[scale as usize]
        || matches!(bytes.get(idx), Some(b'e' | b'E' | b'.'))
    {
        return None;
    }
    let dec = Decimal::from_parts(acc as u32, (acc >> 32) as u32, 0, false, scale);
    Some((dec, &bytes[idx..]))
}

#[inline(always)]
fn parse_fast_nonneg_parts(bytes: &[u8]) -> Option<(u64, u32)> {
    if bytes.is_empty() || bytes.len() > 19 {
        return None;
    }
    let mut acc: u64 = 0;
    let mut scale: u32 = 0;
    let mut saw_dot = false;
    let mut digits: usize = 0;
    for &b in bytes {
        let d = b.wrapping_sub(b'0');
        if d < 10 {
            digits += 1;
            if digits > 18 {
                return None;
            }
            acc = acc * 10 + u64::from(d);
            scale += u32::from(saw_dot);
        } else if b == b'.' && !saw_dot {
            saw_dot = true;
        } else {
            return None;
        }
    }
    (digits > 0).then_some((acc, scale))
}

#[inline(always)]
fn parse_unit_prob_raw(raw: &RawValue) -> Option<Decimal> {
    if let Some((acc, scale)) = parse_fast_nonneg_parts(raw.get().as_bytes()) {
        return (acc <= POW10_U64[scale as usize])
            .then(|| Decimal::from_parts(acc as u32, (acc >> 32) as u32, 0, false, scale));
    }
    parse_unit_prob_slow(raw)
}

#[cold]
#[inline(never)]
fn parse_unit_prob_slow(raw: &RawValue) -> Option<Decimal> {
    parse_raw_decimal(raw).filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE)
}

#[inline(always)]
fn parse_trade_amounts_raw(
    price_raw: &RawValue,
    size_raw: &RawValue,
) -> Option<(Decimal, Decimal, Decimal)> {
    if let (Some((p_acc, p_scale)), Some((s_acc, s_scale))) = (
        parse_fast_nonneg_parts(price_raw.get().as_bytes()),
        parse_fast_nonneg_parts(size_raw.get().as_bytes()),
    ) {
        if p_acc > POW10_U64[p_scale as usize] || s_acc == 0 {
            return None;
        }
        let price = Decimal::from_parts(p_acc as u32, (p_acc >> 32) as u32, 0, false, p_scale);
        let size = Decimal::from_parts(s_acc as u32, (s_acc >> 32) as u32, 0, false, s_scale);
        let total_scale = p_scale + s_scale;
        let prod = u128::from(p_acc) * u128::from(s_acc);
        let notional = if total_scale <= 28 && (prod >> 96) == 0 {
            Decimal::from_parts(
                prod as u32,
                (prod >> 32) as u32,
                (prod >> 64) as u32,
                false,
                total_scale,
            )
        } else {
            price.saturating_mul(size)
        };
        return Some((price, size, notional));
    }
    parse_trade_amounts_slow(price_raw, size_raw)
}

#[cold]
#[inline(never)]
fn parse_trade_amounts_slow(
    price_raw: &RawValue,
    size_raw: &RawValue,
) -> Option<(Decimal, Decimal, Decimal)> {
    let price =
        parse_raw_decimal(price_raw).filter(|p| *p >= Decimal::ZERO && *p <= Decimal::ONE)?;
    let size = parse_raw_decimal(size_raw).filter(|s| *s > Decimal::ZERO)?;
    Some((price, size, price.saturating_mul(size)))
}

pub const fn history_interval(range: PredictionRange) -> &'static str {
    match range {
        PredictionRange::Hour1 => "1h",
        PredictionRange::Hour6 => "6h",
        PredictionRange::Day1 => "1d",
        PredictionRange::Week1 => "1w",
        PredictionRange::Month1 => "1m",
        PredictionRange::All => "max",
    }
}

#[derive(Deserialize)]
struct DataApiPaginationDto {
    #[serde(default, rename = "has_more")]
    has_more: bool,
    #[serde(default, rename = "next_cursor")]
    next_cursor: Option<SmolStr>,
}

fn extract_next_cursor(pagination: Option<DataApiPaginationDto>) -> Option<SmolStr> {
    let page = pagination?;
    if !page.has_more {
        return None;
    }
    page.next_cursor
        .map(|c| {
            let trimmed = c.trim();
            if trimmed.len() == c.len() {
                c
            } else {
                SmolStr::new(trimmed)
            }
        })
        .filter(|c| !c.is_empty())
}

enum EnvelopeKey {
    Data,
    Pagination,
    Other,
}

struct EnvelopeKeyVisitor;

impl Visitor<'_> for EnvelopeKeyVisitor {
    type Value = EnvelopeKey;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Data API v2 envelope key")
    }

    #[inline(always)]
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(match v {
            "data" => EnvelopeKey::Data,
            "pagination" => EnvelopeKey::Pagination,
            _ => EnvelopeKey::Other,
        })
    }
}

impl<'de> Deserialize<'de> for EnvelopeKey {
    #[inline(always)]
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_identifier(EnvelopeKeyVisitor)
    }
}

enum HistoryPointKey {
    Timestamp,
    Price,
    Other,
}

struct HistoryPointKeyVisitor;

impl Visitor<'_> for HistoryPointKeyVisitor {
    type Value = HistoryPointKey;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a price history point field")
    }

    #[inline(always)]
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(match v {
            "timestamp" => HistoryPointKey::Timestamp,
            "price" => HistoryPointKey::Price,
            _ => HistoryPointKey::Other,
        })
    }
}

impl<'de> Deserialize<'de> for HistoryPointKey {
    #[inline(always)]
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_identifier(HistoryPointKeyVisitor)
    }
}

struct PriceHistoryPointItem(Option<PredictionPricePoint>);

struct PriceHistoryPointVisitor;

impl<'de> Visitor<'de> for PriceHistoryPointVisitor {
    type Value = PriceHistoryPointItem;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a price history point object")
    }

    #[inline(always)]
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut ts: Option<i64> = None;
        let mut price: Option<&'de RawValue> = None;
        while let Some(key) = map.next_key::<HistoryPointKey>()? {
            match key {
                HistoryPointKey::Timestamp => ts = Some(map.next_value::<i64>()?),
                HistoryPointKey::Price => price = Some(map.next_value::<&'de RawValue>()?),
                HistoryPointKey::Other => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let ts_secs = ts.ok_or_else(|| de::Error::missing_field("timestamp"))?;
        let price_raw = price.ok_or_else(|| de::Error::missing_field("price"))?;
        let point = UnixMillis::from_secs(ts_secs).and_then(|timestamp| {
            parse_unit_prob_raw(price_raw).map(|probability| PredictionPricePoint {
                timestamp,
                probability,
            })
        });
        Ok(PriceHistoryPointItem(point))
    }
}

impl<'de> Deserialize<'de> for PriceHistoryPointItem {
    #[inline(always)]
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PriceHistoryPointVisitor)
    }
}

struct HistoryPointsSeed<'a> {
    out: &'a mut Vec<PredictionPricePoint>,
    is_sorted_unique: &'a mut bool,
    prev_ts: &'a mut Option<UnixMillis>,
}

impl<'de> Visitor<'de> for HistoryPointsSeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sequence of price history points or null")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while let Some(PriceHistoryPointItem(item)) = seq.next_element::<PriceHistoryPointItem>()? {
            let Some(point) = item else {
                continue;
            };
            if let Some(prev) = *self.prev_ts
                && point.timestamp <= prev
            {
                *self.is_sorted_unique = false;
            }
            *self.prev_ts = Some(point.timestamp);
            self.out.push(point);
        }
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for HistoryPointsSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

struct PricesHistoryPageSeed<'a> {
    out: &'a mut Vec<PredictionPricePoint>,
    is_sorted_unique: &'a mut bool,
    prev_ts: &'a mut Option<UnixMillis>,
}

impl<'de> Visitor<'de> for PricesHistoryPageSeed<'_> {
    type Value = Option<SmolStr>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Data API v2 prices-history page object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut saw_data = false;
        let mut pagination: Option<DataApiPaginationDto> = None;
        while let Some(key) = map.next_key::<EnvelopeKey>()? {
            match key {
                EnvelopeKey::Data => {
                    saw_data = true;
                    map.next_value_seed(HistoryPointsSeed {
                        out: self.out,
                        is_sorted_unique: self.is_sorted_unique,
                        prev_ts: self.prev_ts,
                    })?;
                }
                EnvelopeKey::Pagination => {
                    pagination = map.next_value::<Option<DataApiPaginationDto>>()?;
                }
                EnvelopeKey::Other => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }
        if !saw_data {
            return Err(de::Error::missing_field("data"));
        }
        Ok(extract_next_cursor(pagination))
    }
}

impl<'de> DeserializeSeed<'de> for PricesHistoryPageSeed<'_> {
    type Value = Option<SmolStr>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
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
struct TokenRefDto {
    #[serde(default, rename = "token_id")]
    token_id: SmolStr,
    #[serde(rename = "condition_id")]
    condition_id: SmolStr,
    #[serde(default, rename = "opposite_token_id")]
    opposite_token_id: Option<SmolStr>,
}

struct TokenRefList(Vec<TokenRefDto>);

struct TokenRefListVisitor;

impl<'de> Visitor<'de> for TokenRefListVisitor {
    type Value = TokenRefList;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array of token refs or null")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element::<TokenRefDto>()? {
            out.push(item);
        }
        Ok(TokenRefList(out))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(TokenRefList(Vec::new()))
    }
}

impl<'de> Deserialize<'de> for TokenRefList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(TokenRefListVisitor)
    }
}

#[derive(Deserialize)]
struct DataApiTokensEnvelope {
    #[serde(rename = "data")]
    data: TokenRefList,
}

enum TradeFieldKey {
    TransactionHash,
    TokenId,
    ConditionId,
    Price,
    Size,
    Side,
    Timestamp,
    Other,
}

struct TradeFieldKeyVisitor;

impl Visitor<'_> for TradeFieldKeyVisitor {
    type Value = TradeFieldKey;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Data API v2 trade field")
    }

    #[inline(always)]
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(match v {
            "transaction_hash" => TradeFieldKey::TransactionHash,
            "token_id" => TradeFieldKey::TokenId,
            "condition_id" => TradeFieldKey::ConditionId,
            "price" => TradeFieldKey::Price,
            "size" => TradeFieldKey::Size,
            "side" => TradeFieldKey::Side,
            "timestamp" => TradeFieldKey::Timestamp,
            _ => TradeFieldKey::Other,
        })
    }
}

impl<'de> Deserialize<'de> for TradeFieldKey {
    #[inline(always)]
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_identifier(TradeFieldKeyVisitor)
    }
}

struct TradeItemSeed<'a> {
    token: &'a str,
    expected_condition: Option<&'a str>,
    leg: &'a PredictionLegRef,
    out: &'a mut Vec<PredictionTrade>,
    is_descending: &'a mut bool,
    is_ascending: &'a mut bool,
    prev_ts: &'a mut Option<UnixMillis>,
}

impl<'de> Visitor<'de> for TradeItemSeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Data API v2 trade object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut matched_token = false;
        let mut skip = false;
        let mut transaction_hash: Option<std::borrow::Cow<'de, str>> = None;
        let mut price_raw: Option<&'de RawValue> = None;
        let mut size_raw: Option<&'de RawValue> = None;
        let mut side: Option<TradeSide> = None;
        let mut timestamp: Option<UnixMillis> = None;

        while let Some(key) = map.next_key::<TradeFieldKey>()? {
            if skip {
                let _ = map.next_value::<IgnoredAny>()?;
                continue;
            }
            match key {
                TradeFieldKey::TokenId => {
                    let val: Option<std::borrow::Cow<'de, str>> = map.next_value()?;
                    if val.as_deref().map(str::trim) == Some(self.token) {
                        matched_token = true;
                    } else {
                        skip = true;
                    }
                }
                TradeFieldKey::ConditionId => {
                    if let Some(expected_cid) = self.expected_condition {
                        let val: Option<std::borrow::Cow<'de, str>> = map.next_value()?;
                        if let Some(cid) = val.as_deref().map(str::trim).filter(|s| !s.is_empty())
                            && !cid.eq_ignore_ascii_case(expected_cid)
                        {
                            skip = true;
                        }
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                TradeFieldKey::Price => {
                    price_raw = map.next_value()?;
                }
                TradeFieldKey::Size => {
                    size_raw = map.next_value()?;
                }
                TradeFieldKey::Side => {
                    let val: Option<std::borrow::Cow<'de, str>> = map.next_value()?;
                    side = parse_trade_side(val.as_deref());
                    if side.is_none() {
                        skip = true;
                    }
                }
                TradeFieldKey::Timestamp => {
                    let val: Option<WireTimestamp> = map.next_value()?;
                    timestamp = val.and_then(WireTimestamp::to_trade_unix_millis);
                    if timestamp.is_none() {
                        skip = true;
                    }
                }
                TradeFieldKey::TransactionHash => {
                    transaction_hash = map.next_value()?;
                }
                TradeFieldKey::Other => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }

        if skip || !matched_token {
            return Ok(());
        }
        let (Some(p_raw), Some(s_raw), Some(side), Some(timestamp)) =
            (price_raw, size_raw, side, timestamp)
        else {
            return Ok(());
        };
        let Some((price, size, notional)) = parse_trade_amounts_raw(p_raw, s_raw) else {
            return Ok(());
        };
        let trade_id = transaction_hash
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .unwrap_or_else(|| {
                format_smolstr!("{}:{}:{}:{}", self.token, timestamp.as_i64(), price, size)
            });
        if let Some(prev) = *self.prev_ts {
            if timestamp > prev {
                *self.is_descending = false;
            } else if timestamp < prev {
                *self.is_ascending = false;
            }
        }
        *self.prev_ts = Some(timestamp);
        self.out.push(PredictionTrade {
            trade_id,
            leg: self.leg.clone(),
            price,
            size,
            notional,
            side,
            timestamp,
        });
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for TradeItemSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

struct TradesSeqSeed<'a> {
    token: &'a str,
    expected_condition: Option<&'a str>,
    leg: &'a PredictionLegRef,
    out: &'a mut Vec<PredictionTrade>,
    is_descending: &'a mut bool,
    is_ascending: &'a mut bool,
    prev_ts: &'a mut Option<UnixMillis>,
}

impl<'de> Visitor<'de> for TradesSeqSeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sequence of trades or null")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq
            .next_element_seed(TradeItemSeed {
                token: self.token,
                expected_condition: self.expected_condition,
                leg: self.leg,
                out: self.out,
                is_descending: self.is_descending,
                is_ascending: self.is_ascending,
                prev_ts: self.prev_ts,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for TradesSeqSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

struct TradesPageSeed<'a> {
    token: &'a str,
    expected_condition: Option<&'a str>,
    leg: &'a PredictionLegRef,
    out: &'a mut Vec<PredictionTrade>,
    is_descending: &'a mut bool,
    is_ascending: &'a mut bool,
    prev_ts: &'a mut Option<UnixMillis>,
}

impl<'de> Visitor<'de> for TradesPageSeed<'_> {
    type Value = Option<SmolStr>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a Data API v2 trades page object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut saw_data = false;
        let mut pagination: Option<DataApiPaginationDto> = None;
        while let Some(key) = map.next_key::<EnvelopeKey>()? {
            match key {
                EnvelopeKey::Data => {
                    saw_data = true;
                    map.next_value_seed(TradesSeqSeed {
                        token: self.token,
                        expected_condition: self.expected_condition,
                        leg: self.leg,
                        out: self.out,
                        is_descending: self.is_descending,
                        is_ascending: self.is_ascending,
                        prev_ts: self.prev_ts,
                    })?;
                }
                EnvelopeKey::Pagination => {
                    pagination = map.next_value::<Option<DataApiPaginationDto>>()?;
                }
                EnvelopeKey::Other => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }
        if !saw_data {
            return Err(de::Error::missing_field("data"));
        }
        Ok(extract_next_cursor(pagination))
    }
}

impl<'de> DeserializeSeed<'de> for TradesPageSeed<'_> {
    type Value = Option<SmolStr>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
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

fn try_decode_price_history_fast(
    bytes: &[u8],
    out: &mut Vec<PredictionPricePoint>,
    is_sorted_unique: &mut bool,
    prev_ts: &mut Option<UnixMillis>,
) -> Option<Option<SmolStr>> {
    let mut rest = bytes.strip_prefix(br#"{"data":["#)?;
    let mut sorted = *is_sorted_unique;
    let mut prev = *prev_ts;

    if let Some(after_empty) = rest.strip_prefix(b"]") {
        rest = after_empty;
    } else {
        loop {
            let after_ts_key = rest.strip_prefix(br#"{"timestamp":"#)?;
            let (ts_u64, after_ts) = scan_u64_digits(after_ts_key)?;
            let timestamp = i64::try_from(ts_u64).ok().and_then(UnixMillis::from_secs)?;
            let after_price_key = after_ts.strip_prefix(br#","price":"#)?;
            let (probability, after_price) = scan_unit_prob_ascii(after_price_key)?;
            let after_res_key = after_price.strip_prefix(br#","resolution_seconds":"#)?;
            let (_, after_res) = scan_u64_digits(after_res_key)?;
            let after_obj = after_res.strip_prefix(b"}")?;

            if let Some(p) = prev
                && timestamp <= p
            {
                sorted = false;
            }
            prev = Some(timestamp);
            out.push(PredictionPricePoint {
                timestamp,
                probability,
            });

            if let Some(next_item) = after_obj.strip_prefix(b",") {
                rest = next_item;
            } else {
                rest = after_obj.strip_prefix(b"]")?;
                break;
            }
        }
    }

    let after_pag = rest.strip_prefix(br#","pagination":{"limit":"#)?;
    let (_, after_lim) = scan_u64_digits(after_pag)?;
    let after_off_key = after_lim.strip_prefix(br#","offset":"#)?;
    let (_, after_off) = scan_u64_digits(after_off_key)?;
    if after_off != br#","has_more":false,"next_cursor":null}}"# {
        return None;
    }
    *is_sorted_unique = sorted;
    *prev_ts = prev;
    Some(None)
}

#[cold]
#[inline(never)]
fn decode_price_history_page_serde(
    bytes: &[u8],
    out: &mut Vec<PredictionPricePoint>,
    is_sorted_unique: &mut bool,
    prev_ts: &mut Option<UnixMillis>,
) -> Result<Option<SmolStr>, MarketError> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let next_cursor = PricesHistoryPageSeed {
        out,
        is_sorted_unique,
        prev_ts,
    }
    .deserialize(&mut de)
    .map_err(|err| decode_json_error("GET /v2/prices-history", err))?;
    de.end()
        .map_err(|err| decode_json_error("GET /v2/prices-history", err))?;
    Ok(next_cursor)
}

fn decode_price_history_page_into(
    bytes: &[u8],
    out: &mut Vec<PredictionPricePoint>,
    is_sorted_unique: &mut bool,
    prev_ts: &mut Option<UnixMillis>,
) -> Result<Option<SmolStr>, MarketError> {
    out.reserve((bytes.len() / 54).min(10_000));
    let start_len = out.len();
    if let Some(next_cursor) = try_decode_price_history_fast(bytes, out, is_sorted_unique, prev_ts)
    {
        return Ok(next_cursor);
    }
    out.truncate(start_len);
    decode_price_history_page_serde(bytes, out, is_sorted_unique, prev_ts)
}

pub fn decode_price_history_json(bytes: &[u8]) -> Result<Vec<PredictionPricePoint>, MarketError> {
    let mut points = Vec::new();
    let mut is_sorted_unique = true;
    let mut prev_ts = None;
    let _ =
        decode_price_history_page_into(bytes, &mut points, &mut is_sorted_unique, &mut prev_ts)?;
    if !is_sorted_unique {
        points.sort_unstable_by_key(|pt| pt.timestamp);
        points.dedup_by_key(|pt| pt.timestamp);
    }
    Ok(points)
}

async fn fetch_token_history(
    ctx: &VenueContext,
    data_url: &Url,
    token: &str,
    interval: &'static str,
) -> Result<Vec<PredictionPricePoint>, MarketError> {
    let mut all_points = Vec::new();
    let mut is_sorted_unique = true;
    let mut prev_ts = None;
    let mut cursor: Option<SmolStr> = None;
    let mut seen_cursors: AHashSet<SmolStr> = AHashSet::new();
    let mut page_count = 0usize;

    loop {
        let url = match cursor.as_deref() {
            Some(c) => extend_url(
                data_url,
                &["v2", "prices-history"],
                &[("token_id", token), ("interval", interval), ("cursor", c)],
            ),
            None => extend_url(
                data_url,
                &["v2", "prices-history"],
                &[("token_id", token), ("interval", interval)],
            ),
        };
        let body = get_bytes(ctx, url, false).await?;
        let next_cursor = decode_price_history_page_into(
            &body,
            &mut all_points,
            &mut is_sorted_unique,
            &mut prev_ts,
        )?;
        page_count += 1;
        if page_count >= MAX_HISTORY_PAGES {
            break;
        }
        let Some(next) = next_cursor.filter(|c| seen_cursors.insert(c.clone())) else {
            break;
        };
        cursor = Some(next);
    }

    if !is_sorted_unique {
        all_points.sort_unstable_by_key(|pt| pt.timestamp);
        all_points.dedup_by_key(|pt| pt.timestamp);
    }
    Ok(all_points)
}

pub(crate) async fn fetch_prediction_series(
    ctx: &VenueContext,
    data_url: &Url,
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

    let interval = history_interval(range);
    let mut points_by_token: AHashMap<SmolStr, Vec<PredictionPricePoint>> =
        AHashMap::with_capacity(unique_tokens.len());

    for chunk in unique_tokens.chunks(MAX_CONCURRENT_HISTORY_REQUESTS) {
        let futs = chunk
            .iter()
            .map(|token| fetch_token_history(ctx, data_url, token.as_str(), interval));
        let results = try_join_all(futs).await?;
        for (token, points) in chunk.iter().zip(results) {
            points_by_token.insert(token.clone(), points);
        }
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
            PredictionSeries {
                leg,
                points,
                candles: Vec::new(),
            }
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

fn finalize_trades_order(
    trades: &mut Vec<PredictionTrade>,
    is_descending: bool,
    is_ascending: bool,
    effective_limit: usize,
) {
    if !is_descending {
        if is_ascending {
            trades.reverse();
        } else {
            trades.sort_unstable_by_key(|t| std::cmp::Reverse(t.timestamp));
        }
    }
    trades.truncate(effective_limit);
}

fn decode_trades_page_into(
    bytes: &[u8],
    token: &str,
    expected_condition: Option<&str>,
    leg: &PredictionLegRef,
    out: &mut Vec<PredictionTrade>,
    is_descending: &mut bool,
    is_ascending: &mut bool,
    prev_ts: &mut Option<UnixMillis>,
) -> Result<Option<SmolStr>, MarketError> {
    out.reserve((bytes.len() / 160).min(MAX_TRADES_LIMIT));
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let next_cursor = TradesPageSeed {
        token,
        expected_condition,
        leg,
        out,
        is_descending,
        is_ascending,
        prev_ts,
    }
    .deserialize(&mut de)
    .map_err(|err| decode_json_error("GET /v2/trades", err))?;
    de.end()
        .map_err(|err| decode_json_error("GET /v2/trades", err))?;
    Ok(next_cursor)
}

pub fn decode_trades_json(
    bytes: &[u8],
    leg: &PredictionLegRef,
    limit: usize,
) -> Result<Vec<PredictionTrade>, MarketError> {
    let effective_limit = limit.min(MAX_TRADES_LIMIT);
    let expected_condition = normalize_condition_id(leg.market.market_id.trim());
    let mut trades = Vec::new();
    let mut is_descending = true;
    let mut is_ascending = true;
    let mut prev_ts = None;
    let _ = decode_trades_page_into(
        bytes,
        leg.leg_id.trim(),
        expected_condition.as_deref(),
        leg,
        &mut trades,
        &mut is_descending,
        &mut is_ascending,
        &mut prev_ts,
    )?;
    finalize_trades_order(&mut trades, is_descending, is_ascending, effective_limit);
    Ok(trades)
}

async fn resolve_trade_condition_id(
    ctx: &VenueContext,
    data_url: &Url,
    condition_cache: &ConditionIdCache,
    leg: &PredictionLegRef,
    token: &str,
) -> Result<Option<SmolStr>, MarketError> {
    if let Some(cached) = condition_cache.get(token) {
        return Ok(Some(cached));
    }
    if let Some(direct) = normalize_condition_id(leg.market.market_id.trim()) {
        condition_cache.insert(token, direct.as_str());
        return Ok(Some(direct));
    }
    let url = extend_url(data_url, &["v2", "tokens"], &[("token_id", token)]);
    let envelope: DataApiTokensEnvelope = get_json(ctx, url, false).await?;
    let mut matched = None;
    for row in envelope.data.0 {
        let row_token = row.token_id.trim();
        let Some(cid) = normalize_condition_id(row.condition_id.as_str()) else {
            return Err(MarketError::Protocol {
                reason: format_smolstr!(
                    "GET /v2/tokens: invalid condition_id `{}` for token `{token}`",
                    row.condition_id
                ),
            });
        };
        if !row_token.is_empty() {
            condition_cache.insert(row_token, cid.as_str());
        }
        if let Some(opp) = row.opposite_token_id.as_deref() {
            condition_cache.insert(opp, cid.as_str());
        }
        if matched.is_none() && (row_token.is_empty() || row_token == token) {
            condition_cache.insert(token, cid.as_str());
            matched = Some(cid);
        }
    }
    Ok(matched)
}

pub(crate) async fn fetch_prediction_trades(
    ctx: &VenueContext,
    data_url: &Url,
    condition_cache: &ConditionIdCache,
    event: PredictionEventRef,
    leg: PredictionLegRef,
    limit: usize,
) -> Result<Vec<PredictionTrade>, MarketError> {
    let token = validate_leg_token(&event, &leg)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let effective_limit = limit.min(MAX_TRADES_LIMIT);
    let Some(condition_id) =
        resolve_trade_condition_id(ctx, data_url, condition_cache, &leg, token).await?
    else {
        return Ok(Vec::new());
    };

    let fetch_limit = effective_limit.saturating_mul(2).clamp(1, MAX_TRADES_LIMIT);
    let fetch_limit_str = format_smolstr!("{fetch_limit}");
    let mut trades = Vec::with_capacity(effective_limit);
    let mut is_descending = true;
    let mut is_ascending = true;
    let mut prev_ts = None;
    let mut cursor: Option<SmolStr> = None;
    let mut seen_cursors: AHashSet<SmolStr> = AHashSet::new();

    for _ in 0..MAX_TRADES_PAGES {
        let url = match cursor.as_deref() {
            Some(c) => extend_url(
                data_url,
                &["v2", "trades"],
                &[("condition", condition_id.as_str()), ("cursor", c)],
            ),
            None => extend_url(
                data_url,
                &["v2", "trades"],
                &[
                    ("condition", condition_id.as_str()),
                    ("limit", fetch_limit_str.as_str()),
                ],
            ),
        };
        let body = get_bytes(ctx, url, false).await?;
        let next_cursor = decode_trades_page_into(
            &body,
            token,
            Some(condition_id.as_str()),
            &leg,
            &mut trades,
            &mut is_descending,
            &mut is_ascending,
            &mut prev_ts,
        )?;
        if trades.len() >= effective_limit {
            break;
        }
        let Some(next) = next_cursor.filter(|c| seen_cursors.insert(c.clone())) else {
            break;
        };
        cursor = Some(next);
    }

    finalize_trades_order(&mut trades, is_descending, is_ascending, effective_limit);
    Ok(trades)
}
