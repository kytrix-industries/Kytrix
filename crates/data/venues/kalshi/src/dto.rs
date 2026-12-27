use std::{borrow::Cow, fmt};

use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    market::TradeSide,
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventDetail, PredictionEventRef,
        PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOptionSummary, PredictionTrade,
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

pub fn parse_kalshi_timestamp_iso(raw: &str) -> Option<UnixMillis> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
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
        let ts = if let Ok(num) = trimmed.parse::<i64>() {
            parse_kalshi_ts_auto(num)
        } else {
            parse_kalshi_timestamp_iso(trimmed)
        };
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

pub fn normalize_market_status(
    status: Option<&str>,
    result: Option<&str>,
) -> (bool, PredictionMarketStatus, Option<SmolStr>) {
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
            return (true, PredictionMarketStatus::Open, None);
        }
        if trimmed.eq_ignore_ascii_case("closed") {
            return (false, PredictionMarketStatus::Closed, None);
        }
        if trimmed.eq_ignore_ascii_case("settled")
            || trimmed.eq_ignore_ascii_case("finalized")
            || trimmed.eq_ignore_ascii_case("determined")
        {
            return (false, PredictionMarketStatus::Resolved, normalized_result);
        }
    }
    if normalized_result.is_some() {
        (false, PredictionMarketStatus::Resolved, normalized_result)
    } else {
        (true, PredictionMarketStatus::Open, None)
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
    pub strike_date: Option<SmolStr>,
    #[serde(default)]
    pub markets: Vec<KalshiMarketDto>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct KalshiMarketDto {
    pub ticker: SmolStr,
    #[serde(default)]
    pub event_ticker: Option<SmolStr>,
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
    pub yes_bid_dollars: Option<SmolStr>,
    #[serde(default)]
    pub yes_ask: Option<i64>,
    #[serde(default)]
    pub yes_ask_dollars: Option<SmolStr>,
    #[serde(default)]
    pub no_bid: Option<i64>,
    #[serde(default)]
    pub no_bid_dollars: Option<SmolStr>,
    #[serde(default)]
    pub no_ask: Option<i64>,
    #[serde(default)]
    pub no_ask_dollars: Option<SmolStr>,
    #[serde(default)]
    pub last_price: Option<i64>,
    #[serde(default)]
    pub last_price_dollars: Option<SmolStr>,
    #[serde(default)]
    pub volume: Option<i64>,
    #[serde(default)]
    pub volume_fp: Option<SmolStr>,
    #[serde(default)]
    pub volume_24h: Option<i64>,
    #[serde(default)]
    pub volume_24h_fp: Option<SmolStr>,
    #[serde(default)]
    pub liquidity: Option<i64>,
    #[serde(default)]
    pub liquidity_dollars: Option<SmolStr>,
    #[serde(default)]
    pub close_time: Option<SmolStr>,
    #[serde(default)]
    pub expiration_time: Option<SmolStr>,
    #[serde(default)]
    pub rules_primary: Option<SmolStr>,
    #[serde(default)]
    pub rules_secondary: Option<SmolStr>,
    #[serde(default)]
    pub tick_size: Option<i64>,
}

impl KalshiMarketDto {
    pub fn yes_probability(&self) -> Option<Decimal> {
        let bid = parse_dollars(self.yes_bid_dollars.as_deref(), self.yes_bid);
        let ask = parse_dollars(self.yes_ask_dollars.as_deref(), self.yes_ask);
        let last = parse_dollars(self.last_price_dollars.as_deref(), self.last_price);
        compute_yes_probability(bid, ask, last)
    }

    pub fn tick_size_decimal(&self) -> Decimal {
        match self.tick_size {
            Some(cents) if cents > 0 => Decimal::new(cents, 2),
            _ => Decimal::new(1, 2),
        }
    }

    pub fn end_time(&self) -> Option<UnixMillis> {
        self.close_time
            .as_deref()
            .and_then(parse_kalshi_timestamp_iso)
            .or_else(|| {
                self.expiration_time
                    .as_deref()
                    .and_then(parse_kalshi_timestamp_iso)
            })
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
    let ticker = raw.event_ticker.trim();
    if ticker.is_empty() {
        return None;
    }
    let title = raw
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SmolStr::new)
        .unwrap_or_else(|| SmolStr::new(ticker));
    let category = classify_category(raw.category.as_deref());

    let mut total_vol = Decimal::ZERO;
    let mut has_vol = false;
    let mut total_liq = Decimal::ZERO;
    let mut has_liq = false;
    let mut end_time: Option<UnixMillis> = None;

    let mut open_markets: Vec<&KalshiMarketDto> = raw
        .markets
        .iter()
        .filter(|m| normalize_market_status(m.status.as_deref(), m.result.as_deref()).0)
        .collect();
    if open_markets.is_empty() {
        open_markets = raw.markets.iter().collect();
    }

    for market in &raw.markets {
        if let Some(v) = parse_fp(market.volume_fp.as_deref(), market.volume)
            .or_else(|| parse_fp(market.volume_24h_fp.as_deref(), market.volume_24h))
        {
            total_vol = total_vol.saturating_add(v);
            has_vol = true;
        }
        if let Some(l) = parse_dollars(market.liquidity_dollars.as_deref(), market.liquidity) {
            total_liq = total_liq.saturating_add(l);
            has_liq = true;
        }
        if let Some(t) = market.end_time() {
            end_time = Some(match end_time {
                Some(prev) => prev.max(t),
                None => t,
            });
        }
    }
    if end_time.is_none() {
        end_time = raw
            .strike_date
            .as_deref()
            .and_then(parse_kalshi_timestamp_iso);
    }

    let options = if open_markets.len() == 1 {
        let single = open_markets[0];
        let yes_prob = single.yes_probability();
        let no_prob = yes_prob.map(|p| Decimal::ONE - p);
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
        vec![
            PredictionOptionSummary {
                label: yes_label,
                probability: yes_prob,
            },
            PredictionOptionSummary {
                label: no_label,
                probability: no_prob,
            },
        ]
    } else {
        let mut list: Vec<PredictionOptionSummary> = open_markets
            .iter()
            .map(|market| {
                let label = market
                    .yes_sub_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        market
                            .subtitle
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .or_else(|| {
                        market
                            .title
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .map(SmolStr::new)
                    .unwrap_or_else(|| market.ticker.clone());
                PredictionOptionSummary {
                    label,
                    probability: market.yes_probability(),
                }
            })
            .collect();
        list.sort_by_key(|opt| std::cmp::Reverse(opt.probability));
        list
    };

    Some(PredictionEventCard {
        event: PredictionEventRef {
            route: route.clone(),
            event_id: SmolStr::new(ticker),
        },
        title,
        category,
        options,
        volume: has_vol.then_some(total_vol),
        liquidity: has_liq.then_some(total_liq),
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

    let mut total_vol = Decimal::ZERO;
    let mut has_vol = false;
    let mut total_vol_24h = Decimal::ZERO;
    let mut has_vol_24h = false;
    let mut total_liq = Decimal::ZERO;
    let mut has_liq = false;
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
        let yes_prob = m.yes_probability();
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

        let (_, status, resolved_outcome) =
            normalize_market_status(m.status.as_deref(), m.result.as_deref());
        let volume = parse_fp(m.volume_fp.as_deref(), m.volume);
        let volume_24h = parse_fp(m.volume_24h_fp.as_deref(), m.volume_24h);
        let liquidity = parse_dollars(m.liquidity_dollars.as_deref(), m.liquidity);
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
            resolved_outcome,
            headline: is_headline,
            volume,
            volume_24h,
            liquidity,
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

    PredictionEventDetail {
        event: event_ref,
        title,
        description,
        resolution_source: None,
        mutually_exclusive: raw_event.mutually_exclusive,
        volume: has_vol.then_some(total_vol),
        volume_24h: has_vol_24h.then_some(total_vol_24h),
        liquidity: has_liq.then_some(total_liq),
        end_time: max_end.or_else(|| {
            raw_event
                .strike_date
                .as_deref()
                .and_then(parse_kalshi_timestamp_iso)
        }),
        markets,
    }
}

#[derive(Debug, Deserialize)]
pub struct KalshiCandleOhlcDto {
    #[serde(default)]
    pub close: Option<i64>,
    #[serde(default)]
    pub close_dollars: Option<SmolStr>,
    #[serde(default)]
    pub mean: Option<i64>,
    #[serde(default)]
    pub mean_dollars: Option<SmolStr>,
}

#[derive(Debug, Deserialize)]
pub struct KalshiCandlestickDto {
    pub end_period_ts: i64,
    #[serde(default)]
    pub price: Option<KalshiCandleOhlcDto>,
    #[serde(default)]
    pub yes_bid: Option<KalshiCandleOhlcDto>,
    #[serde(default)]
    pub yes_ask: Option<KalshiCandleOhlcDto>,
}

impl KalshiCandlestickDto {
    pub fn yes_probability(&self) -> Option<Decimal> {
        let price_prob = self.price.as_ref().and_then(|p| {
            parse_dollars(p.close_dollars.as_deref(), p.close)
                .or_else(|| parse_dollars(p.mean_dollars.as_deref(), p.mean))
        });
        if let Some(prob) = price_prob {
            return Some(prob.clamp(Decimal::ZERO, Decimal::ONE));
        }
        let bid = self
            .yes_bid
            .as_ref()
            .and_then(|b| parse_dollars(b.close_dollars.as_deref(), b.close))
            .map(|d| d.clamp(Decimal::ZERO, Decimal::ONE));
        let ask = self
            .yes_ask
            .as_ref()
            .and_then(|a| parse_dollars(a.close_dollars.as_deref(), a.close))
            .map(|d| d.clamp(Decimal::ZERO, Decimal::ONE));
        match (bid, ask) {
            (Some(b), Some(a)) => Some((b + a) / Decimal::TWO),
            (Some(b), None) => Some(b),
            (None, Some(a)) => Some(a),
            (None, None) => None,
        }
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
