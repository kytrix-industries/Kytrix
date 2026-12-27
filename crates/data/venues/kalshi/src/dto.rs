use std::{borrow::Cow, fmt};

use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    market::TradeSide,
    prediction::{
        PredictionCandle, PredictionCategory, PredictionEventCard, PredictionEventDetail,
        PredictionEventRef, PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOptionSummary, PredictionOracleStatus, PredictionTrade,
        aggregate_oracle_status,
    },
    venue::{KALSHI_PREDICT, VenueId, VenueRoute},
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};
use serde_json::value::RawValue;
use smol_str::{SmolStr, format_smolstr};
use transport::proxy::router::RouteKey;

pub const KALSHI_DEFAULT_HTTP: &str = "https://api.elections.kalshi.com/trade-api/v2";
pub const KALSHI_DEFAULT_WS: &str = "wss://api.elections.kalshi.com/trade-api/ws/v2";
pub const KALSHI_ROUTE_KEY: RouteKey = RouteKey::new_static("venue:kalshi");
const MAX_SETTLEMENT_SOURCES: usize = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KalshiLegSide {
    Yes,
    No,
}

impl KalshiLegSide {
    pub const fn as_leg_id(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
        }
    }

    pub fn from_leg_id(raw: &str) -> Result<Self, MarketError> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("yes") {
            Ok(Self::Yes)
        } else if trimmed.eq_ignore_ascii_case("no") {
            Ok(Self::No)
        } else {
            Err(MarketError::InvalidRequest {
                reason: format_smolstr!("unsupported kalshi leg id `{trimmed}`"),
            })
        }
    }
}

pub fn kalshi_predict_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT)
}

pub fn validate_kalshi_route(route: &VenueRoute) -> Result<(), MarketError> {
    if route.venue == VenueId::Kalshi && route.scope.as_str() == KALSHI_PREDICT {
        Ok(())
    } else {
        Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported kalshi route"),
        })
    }
}

pub fn parse_dollars(dollars: Option<&str>, legacy_cents: Option<i64>) -> Option<Decimal> {
    if let Some(raw) = dollars.map(str::trim).filter(|s| !s.is_empty())
        && let Some(dec) = parse_decimal(raw)
    {
        return Some(dec);
    }
    legacy_cents.map(|cents| Decimal::new(cents, 2))
}

pub fn parse_fp(fp: Option<&str>, legacy_int: Option<i64>) -> Option<Decimal> {
    if let Some(raw) = fp.map(str::trim).filter(|s| !s.is_empty())
        && let Some(dec) = parse_decimal(raw)
    {
        return Some(dec);
    }
    legacy_int.map(Decimal::from)
}

const DAYS_IN_MONTH: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn parse_ascii_digits(bytes: &[u8]) -> Option<u32> {
    let mut acc = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + u32::from(b - b'0');
    }
    Some(acc)
}

fn parse_rfc3339_utc_fast(raw: &str) -> Option<UnixMillis> {
    let b = raw.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
        || !matches!(b[19], b'Z' | b'z')
    {
        return None;
    }
    let year = i64::from(parse_ascii_digits(&b[0..4])?);
    let month = parse_ascii_digits(&b[5..7])?;
    let day = parse_ascii_digits(&b[8..10])?;
    let hour = parse_ascii_digits(&b[11..13])?;
    let min = parse_ascii_digits(&b[14..16])?;
    let sec = parse_ascii_digits(&b[17..19])?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = DAYS_IN_MONTH[(month - 1) as usize] + u32::from(month == 2 && leap);
    if day == 0 || day > max_day || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m_adj = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * m_adj + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + i64::from(hour) * 3_600 + i64::from(min) * 60 + i64::from(sec);
    UnixMillis::new(secs.checked_mul(1_000)?)
}

pub fn parse_kalshi_timestamp_iso(raw: &str) -> Option<UnixMillis> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ts) = parse_rfc3339_utc_fast(trimmed) {
        return Some(ts);
    }
    let ts = trimmed
        .parse::<jiff::Timestamp>()
        .or_else(|_| format_smolstr!("{trimmed}T00:00:00Z").parse::<jiff::Timestamp>())
        .ok()?;
    UnixMillis::new(ts.as_millisecond())
}

pub const fn parse_kalshi_ts_auto(raw: i64) -> Option<UnixMillis> {
    if raw >= 1_000_000_000_000 {
        UnixMillis::new(raw)
    } else {
        UnixMillis::from_secs(raw)
    }
}

pub(crate) fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

pub fn f64_to_decimal(value: f64) -> Option<Decimal> {
    if !value.is_finite() {
        return None;
    }
    Decimal::try_from(value).ok()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WireScalar(Option<Decimal>);

impl WireScalar {
    pub const fn from_decimal(value: Option<Decimal>) -> Self {
        Self(value)
    }

    pub const fn from_i64(value: i64) -> Self {
        Self(Some(Decimal::from_parts(
            value.unsigned_abs() as u32,
            (value.unsigned_abs() >> 32) as u32,
            0,
            value < 0,
            0,
        )))
    }

    pub fn from_f64(value: f64) -> Self {
        Self(f64_to_decimal(value))
    }

    pub const fn to_decimal(self) -> Option<Decimal> {
        self.0
    }
}

struct WireScalarVisitor;

impl Visitor<'_> for WireScalarVisitor {
    type Value = WireScalar;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a decimal string, integer, or finite float")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(WireScalar(parse_decimal(v)))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(WireScalar(Some(Decimal::from(v))))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(WireScalar(Some(Decimal::from(v))))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(WireScalar(f64_to_decimal(v)))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireScalar(None))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireScalar(None))
    }
}

impl<'de> Deserialize<'de> for WireScalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WireScalarVisitor)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WireTimestamp(Option<UnixMillis>);

impl WireTimestamp {
    pub const fn from_i64(value: i64) -> Self {
        Self(parse_kalshi_ts_auto(value))
    }

    pub fn from_str_raw(raw: &str) -> Self {
        let trimmed = raw.trim();
        let ts = parse_rfc3339_utc_fast(trimmed)
            .or_else(|| trimmed.parse::<i64>().ok().and_then(parse_kalshi_ts_auto))
            .or_else(|| parse_kalshi_timestamp_iso(trimmed));
        Self(ts)
    }

    pub const fn to_unix_millis(self) -> Option<UnixMillis> {
        self.0
    }
}

struct WireTimestampVisitor;

impl Visitor<'_> for WireTimestampVisitor {
    type Value = WireTimestamp;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a unix timestamp or ISO-8601 timestamp string")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(WireTimestamp::from_str_raw(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(WireTimestamp::from_i64(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(WireTimestamp(
            i64::try_from(v).ok().and_then(parse_kalshi_ts_auto),
        ))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireTimestamp(None))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireTimestamp(None))
    }
}

impl<'de> Deserialize<'de> for WireTimestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WireTimestampVisitor)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KalshiPriceRange {
    pub start: Decimal,
    pub end: Decimal,
    pub step: Decimal,
}

#[derive(Clone, Debug, Deserialize)]
pub struct KalshiPriceRangeDto {
    #[serde(default)]
    pub start: WireScalar,
    #[serde(default)]
    pub end: WireScalar,
    #[serde(default)]
    pub step: WireScalar,
}

pub fn resolve_tick_size(
    ranges: &[KalshiPriceRange],
    legacy_tick_size: Option<Decimal>,
    ref_yes_price: Option<Decimal>,
) -> Option<Decimal> {
    let mut min_step: Option<Decimal> = None;
    let clamped_ref = ref_yes_price.map(|p| p.clamp(Decimal::ZERO, Decimal::ONE));
    let mut matched_step: Option<Decimal> = None;
    for range in ranges {
        if range.step <= Decimal::ZERO
            || range.step > Decimal::ONE
            || range.start < Decimal::ZERO
            || range.end > Decimal::ONE
            || range.start > range.end
        {
            continue;
        }
        min_step = Some(match min_step {
            Some(prev) => prev.min(range.step),
            None => range.step,
        });
        if matched_step.is_none()
            && let Some(px) = clamped_ref
            && px >= range.start
            && (px < range.end || (px == Decimal::ONE && range.end == Decimal::ONE))
        {
            matched_step = Some(range.step);
        }
    }
    matched_step
        .or(min_step)
        .or_else(|| legacy_tick_size.filter(|t| *t > Decimal::ZERO && *t <= Decimal::ONE))
}

pub fn normalize_market_status(
    status: Option<&str>,
    result: Option<&str>,
) -> (
    bool,
    PredictionMarketStatus,
    PredictionOracleStatus,
    Option<SmolStr>,
) {
    let normalized_result = result.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        if s.eq_ignore_ascii_case("yes") {
            SmolStr::new_static("Yes")
        } else if s.eq_ignore_ascii_case("no") {
            SmolStr::new_static("No")
        } else {
            SmolStr::new(s)
        }
    });

    if let Some(trimmed) = status.map(str::trim) {
        if trimmed.eq_ignore_ascii_case("open") || trimmed.eq_ignore_ascii_case("active") {
            return (
                true,
                PredictionMarketStatus::Open,
                PredictionOracleStatus::Active,
                None,
            );
        }
        if trimmed.eq_ignore_ascii_case("closed")
            || trimmed.eq_ignore_ascii_case("inactive")
            || trimmed.eq_ignore_ascii_case("initialized")
        {
            return (
                false,
                PredictionMarketStatus::Closed,
                PredictionOracleStatus::Active,
                None,
            );
        }
        if trimmed.eq_ignore_ascii_case("disputed") {
            return (
                false,
                PredictionMarketStatus::Closed,
                PredictionOracleStatus::Disputed,
                normalized_result,
            );
        }
        if trimmed.eq_ignore_ascii_case("determined") || trimmed.eq_ignore_ascii_case("amended") {
            return (
                false,
                PredictionMarketStatus::Closed,
                PredictionOracleStatus::Proposed,
                normalized_result,
            );
        }
        if trimmed.eq_ignore_ascii_case("settled") || trimmed.eq_ignore_ascii_case("finalized") {
            return (
                false,
                PredictionMarketStatus::Resolved,
                PredictionOracleStatus::Resolved,
                normalized_result,
            );
        }
    }
    if normalized_result.is_some() {
        (
            false,
            PredictionMarketStatus::Resolved,
            PredictionOracleStatus::Resolved,
            normalized_result,
        )
    } else {
        (
            true,
            PredictionMarketStatus::Open,
            PredictionOracleStatus::Active,
            None,
        )
    }
}

struct CategoryDef {
    key: &'static str,
    label: &'static str,
}

const KALSHI_CATEGORIES: [CategoryDef; 10] = [
    CategoryDef {
        key: "politics",
        label: "Politics",
    },
    CategoryDef {
        key: "economics",
        label: "Economics",
    },
    CategoryDef {
        key: "financials",
        label: "Financials",
    },
    CategoryDef {
        key: "climate",
        label: "Climate and Weather",
    },
    CategoryDef {
        key: "tech",
        label: "Tech and Science",
    },
    CategoryDef {
        key: "culture",
        label: "Culture",
    },
    CategoryDef {
        key: "sports",
        label: "Sports",
    },
    CategoryDef {
        key: "crypto",
        label: "Crypto",
    },
    CategoryDef {
        key: "companies",
        label: "Companies",
    },
    CategoryDef {
        key: "world",
        label: "World",
    },
];

pub fn all_categories() -> Vec<PredictionCategory> {
    KALSHI_CATEGORIES
        .iter()
        .map(|cat| PredictionCategory {
            key: SmolStr::new_static(cat.key),
            label: SmolStr::new_static(cat.label),
        })
        .collect()
}

pub fn classify_category(raw: Option<&str>) -> PredictionCategory {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return PredictionCategory {
            key: SmolStr::new_static("other"),
            label: SmolStr::new_static("Other"),
        };
    };
    for cat in KALSHI_CATEGORIES {
        if trimmed.eq_ignore_ascii_case(cat.key) || trimmed.eq_ignore_ascii_case(cat.label) {
            return PredictionCategory {
                key: SmolStr::new_static(cat.key),
                label: SmolStr::new_static(cat.label),
            };
        }
    }
    if contains_ascii_ignore_case(trimmed, "climate")
        || contains_ascii_ignore_case(trimmed, "weather")
    {
        return PredictionCategory {
            key: SmolStr::new_static("climate"),
            label: SmolStr::new_static("Climate and Weather"),
        };
    }
    if contains_ascii_ignore_case(trimmed, "tech") || contains_ascii_ignore_case(trimmed, "science")
    {
        return PredictionCategory {
            key: SmolStr::new_static("tech"),
            label: SmolStr::new_static("Tech and Science"),
        };
    }
    if contains_ascii_ignore_case(trimmed, "elect")
        || contains_ascii_ignore_case(trimmed, "politic")
    {
        return PredictionCategory {
            key: SmolStr::new_static("politics"),
            label: SmolStr::new_static("Politics"),
        };
    }
    if contains_ascii_ignore_case(trimmed, "econ") {
        return PredictionCategory {
            key: SmolStr::new_static("economics"),
            label: SmolStr::new_static("Economics"),
        };
    }
    if contains_ascii_ignore_case(trimmed, "financ") {
        return PredictionCategory {
            key: SmolStr::new_static("financials"),
            label: SmolStr::new_static("Financials"),
        };
    }
    PredictionCategory {
        key: SmolStr::new(trimmed.to_ascii_lowercase()),
        label: SmolStr::new(trimmed),
    }
}

pub(crate) fn compute_yes_probability(
    bid: Option<Decimal>,
    ask: Option<Decimal>,
    last: Option<Decimal>,
) -> Option<Decimal> {
    let valid_two_sided = match (bid, ask) {
        (Some(b), Some(a))
            if b > Decimal::ZERO && a > Decimal::ZERO && a < Decimal::ONE && b <= a =>
        {
            Some((b + a) / Decimal::TWO)
        }
        _ => None,
    };
    if let Some(mid) = valid_two_sided {
        return Some(mid);
    }
    if let Some(l) = last {
        return Some(l.clamp(Decimal::ZERO, Decimal::ONE));
    }
    match (bid, ask) {
        (Some(b), Some(a))
            if b >= Decimal::ZERO
                && a > Decimal::ZERO
                && a <= Decimal::ONE
                && b <= a
                && !(b == Decimal::ZERO && a == Decimal::ONE) =>
        {
            Some((b + a) / Decimal::TWO)
        }
        (Some(b), _) if b > Decimal::ZERO && b <= Decimal::ONE => Some(b),
        (_, Some(a)) if a > Decimal::ZERO && a < Decimal::ONE => Some(a),
        _ => None,
    }
}

pub fn build_kalshi_external_url(event_ticker: &str) -> Option<SmolStr> {
    let trimmed = event_ticker.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && !matches!(b, b'/' | b'?' | b'#'))
    {
        return None;
    }
    Some(format_smolstr!("https://kalshi.com/events/{trimmed}"))
}

#[derive(Clone, Debug, Deserialize)]
pub struct KalshiSettlementSourceDto {
    #[serde(default)]
    pub name: Option<SmolStr>,
    #[serde(default)]
    pub url: Option<SmolStr>,
}

fn format_settlement_sources(sources: &[KalshiSettlementSourceDto]) -> Option<SmolStr> {
    let mut picked: Vec<&str> = Vec::with_capacity(MAX_SETTLEMENT_SOURCES);
    for src in sources {
        if picked.len() >= MAX_SETTLEMENT_SOURCES {
            break;
        }
        let label = src
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| src.url.as_deref().map(str::trim).filter(|s| !s.is_empty()));
        if let Some(val) = label
            && !picked.iter().any(|p| p.eq_ignore_ascii_case(val))
        {
            picked.push(val);
        }
    }
    (!picked.is_empty()).then(|| SmolStr::new(picked.join(", ")))
}

#[derive(Debug, Deserialize)]
pub struct KalshiPortfolioBalanceDto {
    #[serde(default)]
    pub balance: i64,
    #[serde(default)]
    pub portfolio_value: i64,
}

#[derive(Debug, Deserialize)]
pub struct KalshiEventsResponse {
    #[serde(default)]
    pub events: Vec<KalshiEventDto>,
    #[serde(default)]
    pub cursor: Option<SmolStr>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiEventDetailResponse {
    pub event: KalshiEventDto,
    #[serde(default)]
    pub markets: Vec<KalshiMarketDto>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiMarketsResponse {
    #[serde(default)]
    pub markets: Vec<KalshiMarketDto>,
    #[serde(default)]
    pub cursor: Option<SmolStr>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiMarketResponse {
    pub market: KalshiMarketDto,
}

#[derive(Debug, Deserialize)]
pub struct KalshiEventDto {
    pub event_ticker: SmolStr,
    #[serde(default)]
    pub series_ticker: Option<SmolStr>,
    #[serde(default)]
    pub title: Option<SmolStr>,
    #[serde(default)]
    pub sub_title: Option<SmolStr>,
    #[serde(default)]
    pub category: Option<SmolStr>,
    #[serde(default)]
    pub mutually_exclusive: Option<bool>,
    #[serde(default)]
    pub strike_date: WireTimestamp,
    #[serde(default)]
    pub settlement_sources: Vec<KalshiSettlementSourceDto>,
    #[serde(default)]
    pub markets: Vec<KalshiMarketDto>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct KalshiMarketDto {
    pub ticker: SmolStr,
    #[serde(default)]
    pub series_ticker: Option<SmolStr>,
    #[serde(default)]
    pub title: Option<SmolStr>,
    #[serde(default)]
    pub subtitle: Option<SmolStr>,
    #[serde(default)]
    pub yes_sub_title: Option<SmolStr>,
    #[serde(default)]
    pub no_sub_title: Option<SmolStr>,
    #[serde(default)]
    pub status: Option<SmolStr>,
    #[serde(default)]
    pub result: Option<SmolStr>,
    #[serde(default)]
    pub yes_bid: Option<i64>,
    #[serde(default)]
    pub yes_bid_dollars: WireScalar,
    #[serde(default)]
    pub yes_ask: Option<i64>,
    #[serde(default)]
    pub yes_ask_dollars: WireScalar,
    #[serde(default)]
    pub last_price: Option<i64>,
    #[serde(default)]
    pub last_price_dollars: WireScalar,
    #[serde(default)]
    pub previous_price: Option<i64>,
    #[serde(default)]
    pub previous_price_dollars: WireScalar,
    #[serde(default)]
    pub previous_yes_bid: Option<i64>,
    #[serde(default)]
    pub previous_yes_bid_dollars: WireScalar,
    #[serde(default)]
    pub previous_yes_ask: Option<i64>,
    #[serde(default)]
    pub previous_yes_ask_dollars: WireScalar,
    #[serde(default)]
    pub volume: Option<i64>,
    #[serde(default)]
    pub volume_fp: WireScalar,
    #[serde(default)]
    pub volume_24h: Option<i64>,
    #[serde(default)]
    pub volume_24h_fp: WireScalar,
    #[serde(default)]
    pub liquidity: Option<i64>,
    #[serde(default)]
    pub liquidity_dollars: WireScalar,
    #[serde(default)]
    pub open_interest: Option<i64>,
    #[serde(default)]
    pub open_interest_fp: WireScalar,
    #[serde(default)]
    pub close_time: WireTimestamp,
    #[serde(default)]
    pub expiration_time: WireTimestamp,
    #[serde(default)]
    pub expected_expiration_time: WireTimestamp,
    #[serde(default)]
    pub latest_expiration_time: WireTimestamp,
    #[serde(default)]
    pub rules_primary: Option<SmolStr>,
    #[serde(default)]
    pub rules_secondary: Option<SmolStr>,
    #[serde(default)]
    pub tick_size: Option<i64>,
    #[serde(default)]
    pub price_ranges: Vec<KalshiPriceRangeDto>,
}

fn wire_dollars(dollars: WireScalar, legacy_cents: Option<i64>) -> Option<Decimal> {
    dollars
        .to_decimal()
        .or_else(|| legacy_cents.map(|cents| Decimal::new(cents, 2)))
}

fn wire_fp(fp: WireScalar, legacy_int: Option<i64>) -> Option<Decimal> {
    fp.to_decimal().or_else(|| legacy_int.map(Decimal::from))
}

fn clone_trimmed_smol(opt: Option<&SmolStr>) -> Option<SmolStr> {
    let orig = opt?;
    let trimmed = orig.trim();
    if trimmed.is_empty() {
        None
    } else if trimmed.len() == orig.len() {
        Some(orig.clone())
    } else {
        Some(SmolStr::new(trimmed))
    }
}

fn best_bid_ask_spread_from(
    bid_raw: Option<Decimal>,
    ask_raw: Option<Decimal>,
) -> (Option<Decimal>, Option<Decimal>, Option<Decimal>) {
    let raw_bid = bid_raw.filter(|b| *b > Decimal::ZERO && *b <= Decimal::ONE);
    let raw_ask = ask_raw.filter(|a| {
        *a > Decimal::ZERO && (*a < Decimal::ONE || (*a == Decimal::ONE && raw_bid.is_some()))
    });
    let (bid, ask) = match (raw_bid, raw_ask) {
        (Some(b), Some(a)) if b > a => (None, None),
        pair => pair,
    };
    let spread = match (bid, ask) {
        (Some(b), Some(a)) => Some(a - b),
        _ => None,
    };
    (bid, ask, spread)
}

impl KalshiMarketDto {
    pub fn yes_probability(&self) -> Option<Decimal> {
        let bid = wire_dollars(self.yes_bid_dollars, self.yes_bid);
        let ask = wire_dollars(self.yes_ask_dollars, self.yes_ask);
        let last = wire_dollars(self.last_price_dollars, self.last_price);
        compute_yes_probability(bid, ask, last)
    }

    fn yes_bid_ask_and_prob(&self) -> (Option<Decimal>, Option<Decimal>, Option<Decimal>) {
        let bid = wire_dollars(self.yes_bid_dollars, self.yes_bid);
        let ask = wire_dollars(self.yes_ask_dollars, self.yes_ask);
        let last = wire_dollars(self.last_price_dollars, self.last_price);
        let prob = compute_yes_probability(bid, ask, last);
        (bid, ask, prob)
    }

    pub fn previous_yes_probability(&self) -> Option<Decimal> {
        let bid = wire_dollars(self.previous_yes_bid_dollars, self.previous_yes_bid);
        let ask = wire_dollars(self.previous_yes_ask_dollars, self.previous_yes_ask);
        let last = wire_dollars(self.previous_price_dollars, self.previous_price);
        if bid.is_none() && ask.is_none() && last.is_none() {
            return None;
        }
        compute_yes_probability(bid, ask, last)
    }

    fn change_24h_from(&self, cur: Option<Decimal>) -> Option<Decimal> {
        let prev = self.previous_yes_probability()?;
        Some(cur? - prev)
    }

    pub fn change_24h(&self) -> Option<Decimal> {
        let prev = self.previous_yes_probability()?;
        let cur = self.yes_probability()?;
        Some(cur - prev)
    }

    pub fn best_bid_ask_spread(&self) -> (Option<Decimal>, Option<Decimal>, Option<Decimal>) {
        let bid = wire_dollars(self.yes_bid_dollars, self.yes_bid);
        let ask = wire_dollars(self.yes_ask_dollars, self.yes_ask);
        best_bid_ask_spread_from(bid, ask)
    }

    pub fn parsed_price_ranges(&self) -> Vec<KalshiPriceRange> {
        let mut out = Vec::with_capacity(self.price_ranges.len());
        for entry in &self.price_ranges {
            if let (Some(start), Some(end), Some(step)) = (
                entry.start.to_decimal(),
                entry.end.to_decimal(),
                entry.step.to_decimal(),
            ) && step > Decimal::ZERO
                && step <= Decimal::ONE
                && start >= Decimal::ZERO
                && end <= Decimal::ONE
                && start <= end
            {
                out.push(KalshiPriceRange { start, end, step });
            }
        }
        out
    }

    pub fn legacy_tick_size(&self) -> Option<Decimal> {
        self.tick_size
            .filter(|&cents| cents > 0 && cents <= 100)
            .map(|cents| Decimal::new(cents, 2))
    }

    pub fn tick_size_decimal(&self, ref_yes_price: Option<Decimal>) -> Decimal {
        let ranges = self.parsed_price_ranges();
        resolve_tick_size(&ranges, self.legacy_tick_size(), ref_yes_price)
            .unwrap_or_else(|| Decimal::new(1, 2))
    }

    pub fn close_time_ms(&self) -> Option<UnixMillis> {
        self.close_time.to_unix_millis()
    }

    pub fn end_time(&self) -> Option<UnixMillis> {
        self.expected_expiration_time
            .to_unix_millis()
            .or_else(|| self.expiration_time.to_unix_millis())
            .or_else(|| self.latest_expiration_time.to_unix_millis())
            .or_else(|| self.close_time_ms())
    }

    pub fn combined_rules(&self) -> Option<SmolStr> {
        let primary = self
            .rules_primary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let secondary = self
            .rules_secondary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (primary, secondary) {
            (Some(p), Some(s)) => Some(format_smolstr!("{p}\n{s}")),
            (Some(p), None) => Some(SmolStr::new(p)),
            (None, Some(s)) => Some(SmolStr::new(s)),
            (None, None) => None,
        }
    }
}

pub fn map_event_card(route: &VenueRoute, raw: &KalshiEventDto) -> Option<PredictionEventCard> {
    let event_id = clone_trimmed_smol(Some(&raw.event_ticker))?;
    let title = clone_trimmed_smol(raw.title.as_ref()).unwrap_or_else(|| event_id.clone());
    let category = classify_category(raw.category.as_deref());

    let mut total_vol = Decimal::ZERO;
    let mut has_vol = false;
    let mut total_vol_24h = Decimal::ZERO;
    let mut has_vol_24h = false;
    let mut total_liq = Decimal::ZERO;
    let mut has_liq = false;
    let mut total_oi = Decimal::ZERO;
    let mut has_oi = false;
    let mut end_time: Option<UnixMillis> = None;

    let mut open_count = 0usize;
    let mut single_open_idx = 0usize;
    let mut saw_any_oracle = false;
    let mut saw_active_oracle = false;
    let mut saw_proposed_oracle = false;
    let mut saw_disputed_oracle = false;

    for (idx, market) in raw.markets.iter().enumerate() {
        let (is_open, _, oracle_status, _) =
            normalize_market_status(market.status.as_deref(), market.result.as_deref());
        saw_any_oracle = true;
        match oracle_status {
            PredictionOracleStatus::Disputed => saw_disputed_oracle = true,
            PredictionOracleStatus::Proposed => saw_proposed_oracle = true,
            PredictionOracleStatus::Active => saw_active_oracle = true,
            PredictionOracleStatus::Resolved => {}
        }
        if is_open {
            if open_count == 0 {
                single_open_idx = idx;
            }
            open_count += 1;
        }
        let m_vol_24h =
            wire_fp(market.volume_24h_fp, market.volume_24h).filter(|v| !v.is_sign_negative());
        if let Some(v24) = m_vol_24h {
            total_vol_24h = total_vol_24h.saturating_add(v24);
            has_vol_24h = true;
        }
        if let Some(v) = wire_fp(market.volume_fp, market.volume)
            .filter(|v| !v.is_sign_negative())
            .or(m_vol_24h)
        {
            total_vol = total_vol.saturating_add(v);
            has_vol = true;
        }
        if let Some(l) = wire_dollars(market.liquidity_dollars, market.liquidity)
            .filter(|v| !v.is_sign_negative())
        {
            total_liq = total_liq.saturating_add(l);
            has_liq = true;
        }
        if let Some(oi) =
            wire_fp(market.open_interest_fp, market.open_interest).filter(|v| !v.is_sign_negative())
        {
            total_oi = total_oi.saturating_add(oi);
            has_oi = true;
        }
        if let Some(t) = market.end_time() {
            end_time = Some(match end_time {
                Some(prev) => prev.max(t),
                None => t,
            });
        }
    }
    if end_time.is_none() {
        end_time = raw.strike_date.to_unix_millis();
    }

    let oracle_status = if saw_disputed_oracle {
        PredictionOracleStatus::Disputed
    } else if saw_proposed_oracle {
        PredictionOracleStatus::Proposed
    } else if saw_active_oracle || !saw_any_oracle {
        PredictionOracleStatus::Active
    } else {
        PredictionOracleStatus::Resolved
    };

    let only_open = open_count > 0 && open_count < raw.markets.len();
    let effective_count = if open_count > 0 {
        open_count
    } else {
        raw.markets.len()
    };

    let (options, best_bid, best_ask, spread, change_24h) = if effective_count == 1 {
        let single = if open_count == 1 {
            &raw.markets[single_open_idx]
        } else {
            &raw.markets[0]
        };
        let (bid_raw, ask_raw, yes_prob) = single.yes_bid_ask_and_prob();
        let no_prob = yes_prob.map(|p| Decimal::ONE - p);
        let delta = single.change_24h_from(yes_prob);
        let (best_bid, best_ask, spread) = best_bid_ask_spread_from(bid_raw, ask_raw);
        let yes_label = single
            .yes_sub_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .unwrap_or_else(|| SmolStr::new_static("Yes"));
        let no_label = single
            .no_sub_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .unwrap_or_else(|| SmolStr::new_static("No"));
        (
            vec![
                PredictionOptionSummary {
                    label: yes_label,
                    probability: yes_prob,
                    change_24h: delta,
                },
                PredictionOptionSummary {
                    label: no_label,
                    probability: no_prob,
                    change_24h: delta.map(|d| -d),
                },
            ],
            best_bid,
            best_ask,
            spread,
            delta,
        )
    } else {
        let mut opts = Vec::with_capacity(effective_count);
        let mut has_headline = false;
        let mut headline_prob: Option<Decimal> = None;
        let mut headline_bid_raw: Option<Decimal> = None;
        let mut headline_ask_raw: Option<Decimal> = None;
        let mut headline_change: Option<Decimal> = None;

        for market in &raw.markets {
            if only_open {
                let (is_open, _, _, _) =
                    normalize_market_status(market.status.as_deref(), market.result.as_deref());
                if !is_open {
                    continue;
                }
            }
            let label = clone_trimmed_smol(market.yes_sub_title.as_ref())
                .or_else(|| clone_trimmed_smol(market.subtitle.as_ref()))
                .or_else(|| clone_trimmed_smol(market.title.as_ref()))
                .unwrap_or_else(|| market.ticker.clone());
            let (bid_raw, ask_raw, prob) = market.yes_bid_ask_and_prob();
            let delta = market.change_24h_from(prob);
            if !has_headline || prob > headline_prob {
                has_headline = true;
                headline_prob = prob;
                headline_bid_raw = bid_raw;
                headline_ask_raw = ask_raw;
                headline_change = delta;
            }
            opts.push(PredictionOptionSummary {
                label,
                probability: prob,
                change_24h: delta,
            });
        }
        opts.sort_by_key(|opt| std::cmp::Reverse(opt.probability));
        let (best_bid, best_ask, spread) = if has_headline {
            best_bid_ask_spread_from(headline_bid_raw, headline_ask_raw)
        } else {
            (None, None, None)
        };
        (opts, best_bid, best_ask, spread, headline_change)
    };

    Some(PredictionEventCard {
        event: PredictionEventRef {
            route: route.clone(),
            event_id,
        },
        title,
        category,
        tags: Vec::new(),
        oracle_status,
        options,
        volume: has_vol.then_some(total_vol),
        volume_24h: has_vol_24h.then_some(total_vol_24h),
        change_24h,
        best_bid,
        best_ask,
        spread,
        liquidity: has_liq.then_some(total_liq),
        open_interest: has_oi.then_some(total_oi),
        end_time,
    })
}

pub fn map_event_detail(
    event_ref: PredictionEventRef,
    raw_event: &KalshiEventDto,
    raw_markets: &[KalshiMarketDto],
) -> PredictionEventDetail {
    let title = raw_event
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SmolStr::new)
        .unwrap_or_else(|| event_ref.event_id.clone());

    let group_key = {
        let trimmed = raw_event.event_ticker.trim();
        if trimmed.is_empty() {
            event_ref.event_id.clone()
        } else {
            SmolStr::new(trimmed)
        }
    };
    let group_label = title.clone();
    let external_url = build_kalshi_external_url(group_key.as_str());
    let resolution_source = format_settlement_sources(&raw_event.settlement_sources);

    let mut total_vol = Decimal::ZERO;
    let mut has_vol = false;
    let mut total_vol_24h = Decimal::ZERO;
    let mut has_vol_24h = false;
    let mut total_liq = Decimal::ZERO;
    let mut has_liq = false;
    let mut total_oi = Decimal::ZERO;
    let mut has_oi = false;
    let mut max_close: Option<UnixMillis> = None;
    let mut max_end: Option<UnixMillis> = None;

    let mut markets = Vec::with_capacity(raw_markets.len());
    for m in raw_markets {
        let ticker = m.ticker.trim();
        if ticker.is_empty() {
            continue;
        }
        let market_ref = PredictionMarketRef {
            event: event_ref.clone(),
            market_id: SmolStr::new(ticker),
        };
        let (bid_raw, ask_raw, yes_prob) = m.yes_bid_ask_and_prob();
        let no_prob = yes_prob.map(|p| Decimal::ONE - p);
        let yes_label = m
            .yes_sub_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .unwrap_or_else(|| SmolStr::new_static("Yes"));
        let no_label = m
            .no_sub_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .unwrap_or_else(|| SmolStr::new_static("No"));
        let yes_leg_ref = PredictionLegRef {
            market: market_ref.clone(),
            leg_id: SmolStr::new_static(KalshiLegSide::Yes.as_leg_id()),
        };
        let no_leg_ref = PredictionLegRef {
            market: market_ref.clone(),
            leg_id: SmolStr::new_static(KalshiLegSide::No.as_leg_id()),
        };
        let legs = vec![
            PredictionLeg {
                leg: yes_leg_ref.clone(),
                label: yes_label,
                probability: yes_prob,
            },
            PredictionLeg {
                leg: no_leg_ref,
                label: no_label,
                probability: no_prob,
            },
        ];

        let (_, status, oracle_status, resolved_outcome) =
            normalize_market_status(m.status.as_deref(), m.result.as_deref());
        let volume = wire_fp(m.volume_fp, m.volume).filter(|v| !v.is_sign_negative());
        let volume_24h = wire_fp(m.volume_24h_fp, m.volume_24h).filter(|v| !v.is_sign_negative());
        let liquidity =
            wire_dollars(m.liquidity_dollars, m.liquidity).filter(|v| !v.is_sign_negative());
        let open_interest =
            wire_fp(m.open_interest_fp, m.open_interest).filter(|v| !v.is_sign_negative());
        let (best_bid, best_ask, _) = best_bid_ask_spread_from(bid_raw, ask_raw);
        let change_24h = m.change_24h_from(yes_prob);
        let tick_size = Some(m.tick_size_decimal(yes_prob));
        let close_time = m.close_time_ms();
        let end_time = m.end_time();

        if let Some(v) = volume {
            total_vol = total_vol.saturating_add(v);
            has_vol = true;
        }
        if let Some(v24) = volume_24h {
            total_vol_24h = total_vol_24h.saturating_add(v24);
            has_vol_24h = true;
        }
        if let Some(l) = liquidity {
            total_liq = total_liq.saturating_add(l);
            has_liq = true;
        }
        if let Some(oi) = open_interest {
            total_oi = total_oi.saturating_add(oi);
            has_oi = true;
        }
        if let Some(t) = close_time {
            max_close = Some(match max_close {
                Some(prev) => prev.max(t),
                None => t,
            });
        }
        if let Some(t) = end_time {
            max_end = Some(match max_end {
                Some(prev) => prev.max(t),
                None => t,
            });
        }

        let market_label = m
            .yes_sub_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                m.subtitle
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| m.title.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .map(SmolStr::new)
            .unwrap_or_else(|| SmolStr::new(ticker));

        let is_headline = markets.is_empty();
        markets.push(PredictionMarket {
            market: market_ref,
            label: market_label,
            group_key: group_key.clone(),
            group_label: group_label.clone(),
            status,
            oracle_status,
            resolved_outcome,
            headline: is_headline,
            volume,
            volume_24h,
            liquidity,
            open_interest,
            change_24h,
            best_bid,
            best_ask,
            tick_size,
            close_time,
            end_time,
            description: m.combined_rules(),
            condition_id: Some(SmolStr::new(ticker)),
            legs,
            default_leg: Some(yes_leg_ref),
        });
    }

    let description = raw_event
        .sub_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SmolStr::new)
        .or_else(|| markets.first().and_then(|m| m.description.clone()));

    let oracle_status = aggregate_oracle_status(markets.iter().map(|m| m.oracle_status));

    PredictionEventDetail {
        event: event_ref,
        title,
        description,
        resolution_source,
        external_url,
        oracle_status,
        tags: Vec::new(),
        mutually_exclusive: raw_event.mutually_exclusive,
        volume: has_vol.then_some(total_vol),
        volume_24h: has_vol_24h.then_some(total_vol_24h),
        liquidity: has_liq.then_some(total_liq),
        open_interest: has_oi.then_some(total_oi),
        close_time: max_close,
        end_time: max_end.or_else(|| raw_event.strike_date.to_unix_millis()),
        markets,
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct KalshiCandleOhlcDto {
    #[serde(default)]
    pub open: Option<i64>,
    #[serde(default)]
    pub open_dollars: Option<SmolStr>,
    #[serde(default)]
    pub high: Option<i64>,
    #[serde(default)]
    pub high_dollars: Option<SmolStr>,
    #[serde(default)]
    pub low: Option<i64>,
    #[serde(default)]
    pub low_dollars: Option<SmolStr>,
    #[serde(default)]
    pub close: Option<i64>,
    #[serde(default)]
    pub close_dollars: Option<SmolStr>,
    #[serde(default)]
    pub mean: Option<i64>,
    #[serde(default)]
    pub mean_dollars: Option<SmolStr>,
    #[serde(default)]
    pub previous: Option<i64>,
    #[serde(default)]
    pub previous_dollars: Option<SmolStr>,
}

impl KalshiCandleOhlcDto {
    pub fn extract_ohlc(&self) -> Option<(Decimal, Decimal, Decimal, Decimal)> {
        let close = parse_dollars(self.close_dollars.as_deref(), self.close)
            .or_else(|| parse_dollars(self.mean_dollars.as_deref(), self.mean))?
            .clamp(Decimal::ZERO, Decimal::ONE);
        let open = parse_dollars(self.open_dollars.as_deref(), self.open)
            .map(|v| v.clamp(Decimal::ZERO, Decimal::ONE))
            .unwrap_or(close);
        let body_hi = open.max(close);
        let body_lo = open.min(close);
        let high = parse_dollars(self.high_dollars.as_deref(), self.high)
            .map(|v| v.clamp(Decimal::ZERO, Decimal::ONE).max(body_hi))
            .unwrap_or(body_hi);
        let low = parse_dollars(self.low_dollars.as_deref(), self.low)
            .map(|v| v.clamp(Decimal::ZERO, Decimal::ONE).min(body_lo))
            .unwrap_or(body_lo);
        Some((open, high, low, close))
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct KalshiCandlestickDto {
    pub end_period_ts: i64,
    #[serde(default)]
    pub price: Option<KalshiCandleOhlcDto>,
    #[serde(default)]
    pub yes_bid: Option<KalshiCandleOhlcDto>,
    #[serde(default)]
    pub yes_ask: Option<KalshiCandleOhlcDto>,
    #[serde(default)]
    pub volume: Option<i64>,
    #[serde(default)]
    pub volume_fp: Option<SmolStr>,
    #[serde(default)]
    pub open_interest: Option<i64>,
    #[serde(default)]
    pub open_interest_fp: Option<SmolStr>,
}

impl KalshiCandlestickDto {
    pub fn yes_probability(&self) -> Option<Decimal> {
        self.yes_candle().map(|c| c.close)
    }

    pub fn yes_candle(&self) -> Option<PredictionCandle> {
        let timestamp = parse_kalshi_ts_auto(self.end_period_ts)?;
        let (open, high, low, close) = if let Some(ohlc) = self
            .price
            .as_ref()
            .and_then(KalshiCandleOhlcDto::extract_ohlc)
        {
            ohlc
        } else {
            let bid = self
                .yes_bid
                .as_ref()
                .and_then(KalshiCandleOhlcDto::extract_ohlc);
            let ask = self
                .yes_ask
                .as_ref()
                .and_then(KalshiCandleOhlcDto::extract_ohlc);
            match (bid, ask) {
                (Some((bo, bh, bl, bc)), Some((ao, ah, al, ac))) => {
                    let o = (bo + ao) / Decimal::TWO;
                    let c = (bc + ac) / Decimal::TWO;
                    let h = ((bh + ah) / Decimal::TWO).max(o).max(c);
                    let l = ((bl + al) / Decimal::TWO).min(o).min(c);
                    (o, h, l, c)
                }
                (Some(b), None) => b,
                (None, Some(a)) => a,
                (None, None) => return None,
            }
        };
        let volume = parse_fp(self.volume_fp.as_deref(), self.volume)
            .filter(|v| !v.is_sign_negative())
            .unwrap_or(Decimal::ZERO);
        let open_interest = parse_fp(self.open_interest_fp.as_deref(), self.open_interest)
            .filter(|v| !v.is_sign_negative());
        Some(PredictionCandle {
            timestamp,
            open,
            high,
            low,
            close,
            volume,
            open_interest,
        })
    }
}

pub fn invert_candle_for_no(candle: PredictionCandle) -> PredictionCandle {
    PredictionCandle {
        timestamp: candle.timestamp,
        open: Decimal::ONE - candle.open,
        high: Decimal::ONE - candle.low,
        low: Decimal::ONE - candle.high,
        close: Decimal::ONE - candle.close,
        volume: candle.volume,
        open_interest: candle.open_interest,
    }
}

#[derive(Debug, Deserialize)]
pub struct KalshiCandlesticksResponse {
    #[serde(default)]
    pub ticker: Option<SmolStr>,
    #[serde(default)]
    pub candlesticks: Vec<KalshiCandlestickDto>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiMarketCandlesticksEntry {
    #[serde(default)]
    pub market_ticker: SmolStr,
    #[serde(default)]
    pub candlesticks: Vec<KalshiCandlestickDto>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiBatchCandlesticksResponse {
    #[serde(default)]
    pub markets: Vec<KalshiMarketCandlesticksEntry>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiOrderbookFpDto {
    #[serde(default)]
    pub yes_dollars: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub no_dollars: Vec<[WireScalar; 2]>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiLegacyOrderbookDto {
    #[serde(default)]
    pub yes: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub no: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub yes_dollars: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub no_dollars: Vec<[WireScalar; 2]>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiOrderbookResponse {
    #[serde(default)]
    pub orderbook_fp: Option<KalshiOrderbookFpDto>,
    #[serde(default)]
    pub orderbook: Option<KalshiLegacyOrderbookDto>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiTradeDto {
    #[serde(default)]
    pub trade_id: Option<SmolStr>,
    #[serde(default)]
    pub ticker: Option<SmolStr>,
    #[serde(default)]
    pub market_ticker: Option<SmolStr>,
    #[serde(default)]
    pub count: Option<i64>,
    #[serde(default)]
    pub count_fp: Option<SmolStr>,
    #[serde(default)]
    pub yes_price: Option<i64>,
    #[serde(default)]
    pub yes_price_dollars: Option<SmolStr>,
    #[serde(default)]
    pub no_price: Option<i64>,
    #[serde(default)]
    pub no_price_dollars: Option<SmolStr>,
    #[serde(default)]
    pub taker_side: Option<SmolStr>,
    #[serde(default)]
    pub created_time: Option<SmolStr>,
    #[serde(default)]
    pub ts: Option<WireTimestamp>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiTradesResponse {
    #[serde(default)]
    pub trades: Vec<KalshiTradeDto>,
    #[serde(default)]
    pub cursor: Option<SmolStr>,
}

#[derive(Debug, Deserialize)]
pub struct WsTradeMsg<'a> {
    #[serde(borrow, default)]
    pub trade_id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub ticker: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub market_ticker: Option<Cow<'a, str>>,
    #[serde(default)]
    pub count: Option<i64>,
    #[serde(borrow, default)]
    pub count_fp: Option<Cow<'a, str>>,
    #[serde(default)]
    pub yes_price: Option<i64>,
    #[serde(borrow, default)]
    pub yes_price_dollars: Option<Cow<'a, str>>,
    #[serde(default)]
    pub no_price: Option<i64>,
    #[serde(borrow, default)]
    pub no_price_dollars: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub taker_side: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub created_time: Option<Cow<'a, str>>,
    #[serde(default)]
    pub ts: Option<WireTimestamp>,
}

struct TradeFields<'a> {
    trade_id: Option<&'a str>,
    count: Option<i64>,
    count_fp: Option<&'a str>,
    yes_price: Option<i64>,
    yes_price_dollars: Option<&'a str>,
    no_price: Option<i64>,
    no_price_dollars: Option<&'a str>,
    taker_side: Option<&'a str>,
    created_time: Option<&'a str>,
    ts: Option<WireTimestamp>,
}

fn decode_trade_fields(
    fields: TradeFields<'_>,
    leg: &PredictionLegRef,
    side: KalshiLegSide,
) -> Option<PredictionTrade> {
    let yes_price = parse_dollars(fields.yes_price_dollars, fields.yes_price)
        .map(|p| p.clamp(Decimal::ZERO, Decimal::ONE));
    let no_price = parse_dollars(fields.no_price_dollars, fields.no_price)
        .map(|p| p.clamp(Decimal::ZERO, Decimal::ONE));
    let price = match side {
        KalshiLegSide::Yes => yes_price.or_else(|| no_price.map(|p| Decimal::ONE - p)),
        KalshiLegSide::No => no_price.or_else(|| yes_price.map(|p| Decimal::ONE - p)),
    }?;

    let size = parse_fp(fields.count_fp, fields.count).filter(|q| *q > Decimal::ZERO)?;
    let taker_is_yes = match fields.taker_side.map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("yes") => true,
        Some(s) if s.eq_ignore_ascii_case("no") => false,
        _ => return None,
    };
    let trade_side = match (side, taker_is_yes) {
        (KalshiLegSide::Yes, true) | (KalshiLegSide::No, false) => TradeSide::Buy,
        (KalshiLegSide::Yes, false) | (KalshiLegSide::No, true) => TradeSide::Sell,
    };
    let timestamp = fields
        .ts
        .and_then(WireTimestamp::to_unix_millis)
        .or_else(|| fields.created_time.and_then(parse_kalshi_timestamp_iso))?;
    let trade_id = fields
        .trade_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SmolStr::new)
        .unwrap_or_else(|| {
            format_smolstr!("{}:{}:{}", leg.market.market_id, timestamp.as_i64(), size)
        });

    let notional = price.checked_mul(size)?;

    Some(PredictionTrade {
        trade_id,
        leg: leg.clone(),
        price,
        size,
        notional,
        side: trade_side,
        timestamp,
    })
}

pub fn decode_trade_for_leg(
    dto: &KalshiTradeDto,
    leg: &PredictionLegRef,
    side: KalshiLegSide,
) -> Option<PredictionTrade> {
    decode_trade_fields(
        TradeFields {
            trade_id: dto.trade_id.as_deref(),
            count: dto.count,
            count_fp: dto.count_fp.as_deref(),
            yes_price: dto.yes_price,
            yes_price_dollars: dto.yes_price_dollars.as_deref(),
            no_price: dto.no_price,
            no_price_dollars: dto.no_price_dollars.as_deref(),
            taker_side: dto.taker_side.as_deref(),
            created_time: dto.created_time.as_deref(),
            ts: dto.ts,
        },
        leg,
        side,
    )
}

pub fn decode_ws_trade_for_leg(
    dto: &WsTradeMsg<'_>,
    leg: &PredictionLegRef,
    side: KalshiLegSide,
) -> Option<PredictionTrade> {
    decode_trade_fields(
        TradeFields {
            trade_id: dto.trade_id.as_deref(),
            count: dto.count,
            count_fp: dto.count_fp.as_deref(),
            yes_price: dto.yes_price,
            yes_price_dollars: dto.yes_price_dollars.as_deref(),
            no_price: dto.no_price,
            no_price_dollars: dto.no_price_dollars.as_deref(),
            taker_side: dto.taker_side.as_deref(),
            created_time: dto.created_time.as_deref(),
            ts: dto.ts,
        },
        leg,
        side,
    )
}

#[derive(Debug, Serialize)]
pub struct WsSubscribeParams<'a> {
    pub channels: &'a [&'static str],
    pub market_tickers: &'a [SmolStr],
}

#[derive(Debug, Serialize)]
pub struct WsSubscribeCommand<'a> {
    pub id: u64,
    pub cmd: &'static str,
    pub params: WsSubscribeParams<'a>,
}

#[derive(Debug, Serialize)]
pub struct WsUnsubscribeParams<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sids: Option<&'a [u64]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<&'a [&'static str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market_tickers: Option<&'a [SmolStr]>,
}

#[derive(Debug, Serialize)]
pub struct WsUnsubscribeCommand<'a> {
    pub id: u64,
    pub cmd: &'static str,
    pub params: WsUnsubscribeParams<'a>,
}

#[derive(Debug, Deserialize)]
pub struct WsFrameEnvelope<'a> {
    #[serde(borrow, default, rename = "type")]
    pub frame_type: Cow<'a, str>,
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub sid: Option<u64>,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(borrow, default)]
    pub msg: Option<&'a RawValue>,
}

#[derive(Debug, Deserialize)]
pub struct WsSubscribedMsg<'a> {
    #[serde(borrow, default)]
    pub channel: Cow<'a, str>,
    #[serde(default)]
    pub sid: u64,
}

#[derive(Debug, Deserialize)]
pub struct WsErrorMsg<'a> {
    #[serde(default)]
    pub code: Option<i64>,
    #[serde(borrow, default)]
    pub msg: Option<Cow<'a, str>>,
}

#[derive(Debug, Deserialize)]
pub struct WsTickerMsg<'a> {
    #[serde(borrow, default)]
    pub market_ticker: Cow<'a, str>,
    #[serde(default)]
    pub price: Option<i64>,
    #[serde(borrow, default)]
    pub price_dollars: Option<Cow<'a, str>>,
    #[serde(default)]
    pub yes_bid: Option<i64>,
    #[serde(borrow, default)]
    pub yes_bid_dollars: Option<Cow<'a, str>>,
    #[serde(default)]
    pub yes_ask: Option<i64>,
    #[serde(borrow, default)]
    pub yes_ask_dollars: Option<Cow<'a, str>>,
    #[serde(default)]
    pub ts: Option<WireTimestamp>,
}

impl WsTickerMsg<'_> {
    pub fn yes_probability(&self) -> Option<Decimal> {
        let price = parse_dollars(self.price_dollars.as_deref(), self.price);
        let bid = parse_dollars(self.yes_bid_dollars.as_deref(), self.yes_bid);
        let ask = parse_dollars(self.yes_ask_dollars.as_deref(), self.yes_ask);
        compute_yes_probability(bid, ask, price)
    }
}

#[derive(Debug, Deserialize)]
pub struct WsOrderbookSnapshotMsg<'a> {
    #[serde(borrow, default)]
    pub market_ticker: Cow<'a, str>,
    #[serde(default)]
    pub yes_dollars_fp: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub no_dollars_fp: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub yes_dollars: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub no_dollars: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub yes: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub no: Vec<[WireScalar; 2]>,
    #[serde(default)]
    pub ts: Option<WireTimestamp>,
}

#[derive(Debug, Deserialize)]
pub struct WsOrderbookDeltaMsg<'a> {
    #[serde(borrow, default)]
    pub market_ticker: Cow<'a, str>,
    #[serde(default)]
    pub price: Option<i64>,
    #[serde(borrow, default)]
    pub price_dollars: Option<Cow<'a, str>>,
    #[serde(default)]
    pub delta: Option<i64>,
    #[serde(borrow, default)]
    pub delta_fp: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub side: Cow<'a, str>,
    #[serde(default)]
    pub ts: Option<WireTimestamp>,
}
