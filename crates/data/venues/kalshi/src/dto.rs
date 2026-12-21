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
use serde::{Deserialize, Serialize};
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

pub fn parse_kalshi_ts_auto(raw: i64) -> Option<UnixMillis> {
    if raw >= 1_000_000_000_000 {
        UnixMillis::new(raw)
    } else {
        UnixMillis::from_secs(raw)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum WireScalar {
    Str(SmolStr),
    Int(i64),
    Float(f64),
}

impl WireScalar {
    pub fn to_decimal(&self) -> Option<Decimal> {
        match self {
            Self::Str(raw) => parse_decimal(raw),
            Self::Int(n) => Some(Decimal::from(*n)),
            Self::Float(v) => v
                .is_finite()
                .then(|| parse_decimal(&format_smolstr!("{v}")))
                .flatten(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum WireTimestamp {
    Str(SmolStr),
    Int(i64),
}

impl WireTimestamp {
    pub fn to_unix_millis(&self) -> Option<UnixMillis> {
        match self {
            Self::Str(raw) => {
                let trimmed = raw.trim();
                if let Ok(num) = trimmed.parse::<i64>() {
                    parse_kalshi_ts_auto(num)
                } else {
                    parse_kalshi_timestamp_iso(trimmed)
                }
            }
            Self::Int(n) => parse_kalshi_ts_auto(*n),
        }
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

    match status
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("open") | Some("active") => (true, PredictionMarketStatus::Open, None),
        Some("closed") => (false, PredictionMarketStatus::Closed, None),
        Some("settled") | Some("finalized") | Some("determined") => {
            (false, PredictionMarketStatus::Resolved, normalized_result)
        }
        _ if normalized_result.is_some() => {
            (false, PredictionMarketStatus::Resolved, normalized_result)
        }
        _ => (true, PredictionMarketStatus::Open, None),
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
    let lower = trimmed.to_ascii_lowercase();
    for cat in KALSHI_CATEGORIES {
        if lower == cat.key || lower == cat.label.to_ascii_lowercase() {
            return PredictionCategory {
                key: SmolStr::new_static(cat.key),
                label: SmolStr::new_static(cat.label),
            };
        }
    }
    if lower.contains("climate") || lower.contains("weather") {
        return PredictionCategory {
            key: SmolStr::new_static("climate"),
            label: SmolStr::new_static("Climate and Weather"),
        };
    }
    if lower.contains("tech") || lower.contains("science") {
        return PredictionCategory {
            key: SmolStr::new_static("tech"),
            label: SmolStr::new_static("Tech and Science"),
        };
    }
    if lower.contains("elect") || lower.contains("politic") {
        return PredictionCategory {
            key: SmolStr::new_static("politics"),
            label: SmolStr::new_static("Politics"),
        };
    }
    if lower.contains("econ") {
        return PredictionCategory {
            key: SmolStr::new_static("economics"),
            label: SmolStr::new_static("Economics"),
        };
    }
    if lower.contains("financ") {
        return PredictionCategory {
            key: SmolStr::new_static("financials"),
            label: SmolStr::new_static("Financials"),
        };
    }
    PredictionCategory {
        key: SmolStr::new(lower),
        label: SmolStr::new(trimmed),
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
        let mid = match (bid, ask) {
            (Some(b), Some(a)) if b > Decimal::ZERO || a < Decimal::ONE => {
                Some((b + a) / Decimal::TWO)
            }
            _ => None,
        };
        let last = parse_dollars(self.last_price_dollars.as_deref(), self.last_price);
        mid.or(last).map(|p| p.clamp(Decimal::ZERO, Decimal::ONE))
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
            total_vol += v;
            has_vol = true;
        }
        if let Some(l) = parse_dollars(market.liquidity_dollars.as_deref(), market.liquidity) {
            total_liq += l;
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

    let group_key = raw_event.event_ticker.clone();
    let group_label = title.clone();

    let mut total_vol = Decimal::ZERO;
    let mut has_vol = false;
    let mut total_vol_24h = Decimal::ZERO;
    let mut has_vol_24h = false;
    let mut total_liq = Decimal::ZERO;
    let mut has_liq = false;
    let mut max_end: Option<UnixMillis> = None;

    let mut markets = Vec::with_capacity(raw_markets.len());
    for (idx, m) in raw_markets.iter().enumerate() {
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

        let (open, status, resolved_outcome) =
            normalize_market_status(m.status.as_deref(), m.result.as_deref());
        let volume = parse_fp(m.volume_fp.as_deref(), m.volume);
        let volume_24h = parse_fp(m.volume_24h_fp.as_deref(), m.volume_24h);
        let liquidity = parse_dollars(m.liquidity_dollars.as_deref(), m.liquidity);
        let end_time = m.end_time();

        if let Some(v) = volume {
            total_vol += v;
            has_vol = true;
        }
        if let Some(v24) = volume_24h {
            total_vol_24h += v24;
            has_vol_24h = true;
        }
        if let Some(l) = liquidity {
            total_liq += l;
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

        markets.push(PredictionMarket {
            market: market_ref,
            label: market_label,
            group_key: group_key.clone(),
            group_label: group_label.clone(),
            open,
            status,
            resolved_outcome,
            headline: idx == 0,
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
            .and_then(|b| parse_dollars(b.close_dollars.as_deref(), b.close));
        let ask = self
            .yes_ask
            .as_ref()
            .and_then(|a| parse_dollars(a.close_dollars.as_deref(), a.close));
        match (bid, ask) {
            (Some(b), Some(a)) => Some(((b + a) / Decimal::TWO).clamp(Decimal::ZERO, Decimal::ONE)),
            (Some(b), None) => Some(b.clamp(Decimal::ZERO, Decimal::ONE)),
            (None, Some(a)) => Some(a.clamp(Decimal::ZERO, Decimal::ONE)),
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

pub fn decode_trade_for_leg(
    dto: &KalshiTradeDto,
    leg: &PredictionLegRef,
    side: KalshiLegSide,
) -> Option<PredictionTrade> {
    let yes_price = parse_dollars(dto.yes_price_dollars.as_deref(), dto.yes_price);
    let no_price = parse_dollars(dto.no_price_dollars.as_deref(), dto.no_price);
    let price = match side {
        KalshiLegSide::Yes => yes_price.or_else(|| no_price.map(|p| Decimal::ONE - p)),
        KalshiLegSide::No => no_price.or_else(|| yes_price.map(|p| Decimal::ONE - p)),
    }?
    .clamp(Decimal::ZERO, Decimal::ONE);

    let size = parse_fp(dto.count_fp.as_deref(), dto.count).filter(|q| *q > Decimal::ZERO)?;
    let taker_is_yes = match dto.taker_side.as_deref().map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("yes") => true,
        Some(s) if s.eq_ignore_ascii_case("no") => false,
        _ => return None,
    };
    let trade_side = match (side, taker_is_yes) {
        (KalshiLegSide::Yes, true) | (KalshiLegSide::No, false) => TradeSide::Buy,
        (KalshiLegSide::Yes, false) | (KalshiLegSide::No, true) => TradeSide::Sell,
    };
    let timestamp = dto
        .ts
        .as_ref()
        .and_then(WireTimestamp::to_unix_millis)
        .or_else(|| {
            dto.created_time
                .as_deref()
                .and_then(parse_kalshi_timestamp_iso)
        })?;
    let trade_id = dto
        .trade_id
        .as_deref()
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
pub struct WsFrameEnvelope {
    #[serde(default, rename = "type")]
    pub frame_type: SmolStr,
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub sid: Option<u64>,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub msg: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct WsSubscribedMsg {
    #[serde(default)]
    pub channel: SmolStr,
    #[serde(default)]
    pub sid: u64,
}

#[derive(Debug, Deserialize)]
pub struct WsErrorMsg {
    #[serde(default)]
    pub code: Option<i64>,
    #[serde(default)]
    pub msg: Option<SmolStr>,
}

#[derive(Debug, Deserialize)]
pub struct WsTickerMsg {
    #[serde(default)]
    pub market_ticker: SmolStr,
    #[serde(default)]
    pub price: Option<i64>,
    #[serde(default)]
    pub price_dollars: Option<SmolStr>,
    #[serde(default)]
    pub yes_bid: Option<i64>,
    #[serde(default)]
    pub yes_bid_dollars: Option<SmolStr>,
    #[serde(default)]
    pub yes_ask: Option<i64>,
    #[serde(default)]
    pub yes_ask_dollars: Option<SmolStr>,
    #[serde(default)]
    pub ts: Option<WireTimestamp>,
}

impl WsTickerMsg {
    pub fn yes_probability(&self) -> Option<Decimal> {
        let price = parse_dollars(self.price_dollars.as_deref(), self.price);
        let bid = parse_dollars(self.yes_bid_dollars.as_deref(), self.yes_bid);
        let ask = parse_dollars(self.yes_ask_dollars.as_deref(), self.yes_ask);
        let mid = match (bid, ask) {
            (Some(b), Some(a)) if b > Decimal::ZERO || a < Decimal::ONE => {
                Some((b + a) / Decimal::TWO)
            }
            _ => None,
        };
        mid.or(price).map(|p| p.clamp(Decimal::ZERO, Decimal::ONE))
    }
}

#[derive(Debug, Deserialize)]
pub struct WsOrderbookSnapshotMsg {
    #[serde(default)]
    pub market_ticker: SmolStr,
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
pub struct WsOrderbookDeltaMsg {
    #[serde(default)]
    pub market_ticker: SmolStr,
    #[serde(default)]
    pub price: Option<i64>,
    #[serde(default)]
    pub price_dollars: Option<SmolStr>,
    #[serde(default)]
    pub delta: Option<i64>,
    #[serde(default)]
    pub delta_fp: Option<SmolStr>,
    #[serde(default)]
    pub side: SmolStr,
    #[serde(default)]
    pub ts: Option<WireTimestamp>,
}
