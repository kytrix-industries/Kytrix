use std::cmp::Ordering;

use data_core::{decimal::Decimal, time::UnixMillis};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::{
    market::{OrderBookLevel, TradeSide},
    venue::{VenueId, VenueRoute},
};

const _: () = assert!(std::mem::size_of::<PredictionOracleStatus>() == 1);
const _: () = assert!(std::mem::size_of::<PredictionEventsSort>() == 1);
const _: () = assert!(std::mem::size_of::<PredictionCandle>() <= 112);

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum PredictionRange {
    #[serde(rename = "1h")]
    Hour1,
    #[serde(rename = "6h")]
    Hour6,
    #[serde(rename = "1d")]
    Day1,
    #[serde(rename = "1w")]
    Week1,
    #[serde(rename = "1m")]
    Month1,
    #[default]
    #[serde(rename = "all")]
    All,
}

impl PredictionRange {
    pub const ALL: [Self; 6] = [
        Self::Hour1,
        Self::Hour6,
        Self::Day1,
        Self::Week1,
        Self::Month1,
        Self::All,
    ];
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[repr(u8)]
pub enum PredictionOracleStatus {
    #[default]
    #[serde(rename = "active")]
    Active = 0,
    #[serde(rename = "proposed")]
    Proposed = 1,
    #[serde(rename = "disputed")]
    Disputed = 2,
    #[serde(rename = "resolved")]
    Resolved = 3,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[repr(u8)]
pub enum PredictionEventsSort {
    #[default]
    #[serde(rename = "volume_24h")]
    Volume24h = 0,
    #[serde(rename = "change_24h")]
    Change24h = 1,
    #[serde(rename = "liquidity")]
    Liquidity = 2,
    #[serde(rename = "end_time")]
    EndTime = 3,
    #[serde(rename = "implied_apy")]
    ImpliedApy = 4,
    #[serde(rename = "spread")]
    Spread = 5,
    #[serde(rename = "open_interest")]
    OpenInterest = 6,
}

impl PredictionEventsSort {
    pub const ALL: [Self; 7] = [
        Self::Volume24h,
        Self::Change24h,
        Self::Liquidity,
        Self::EndTime,
        Self::ImpliedApy,
        Self::Spread,
        Self::OpenInterest,
    ];
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct PredictionEventRef {
    pub route: VenueRoute,
    pub event_id: SmolStr,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct PredictionMarketRef {
    pub event: PredictionEventRef,
    pub market_id: SmolStr,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct PredictionLegRef {
    pub market: PredictionMarketRef,
    pub leg_id: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionCategory {
    pub key: SmolStr,
    pub label: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionOptionSummary {
    pub label: SmolStr,
    pub probability: Option<Decimal>,
    pub change_24h: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventCard {
    pub event: PredictionEventRef,
    pub title: SmolStr,
    pub category: PredictionCategory,
    pub tags: Vec<SmolStr>,
    pub oracle_status: PredictionOracleStatus,
    pub options: Vec<PredictionOptionSummary>,
    pub volume: Option<Decimal>,
    pub volume_24h: Option<Decimal>,
    pub change_24h: Option<Decimal>,
    pub best_bid: Option<Decimal>,
    pub best_ask: Option<Decimal>,
    pub spread: Option<Decimal>,
    pub liquidity: Option<Decimal>,
    pub open_interest: Option<Decimal>,
    pub end_time: Option<UnixMillis>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventsQuery {
    pub venue: VenueId,
    pub category: Option<SmolStr>,
    pub search: Option<SmolStr>,
    pub sort: PredictionEventsSort,
    pub cursor: Option<SmolStr>,
    pub page_size: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventsPage {
    pub events: Vec<PredictionEventCard>,
    pub categories: Vec<PredictionCategory>,
    pub next_cursor: Option<SmolStr>,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum PredictionMarketStatus {
    #[default]
    #[serde(rename = "open")]
    Open,
    #[serde(rename = "closed")]
    Closed,
    #[serde(rename = "resolved")]
    Resolved,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionLeg {
    pub leg: PredictionLegRef,
    pub label: SmolStr,
    pub probability: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionMarket {
    pub market: PredictionMarketRef,
    pub label: SmolStr,
    pub group_key: SmolStr,
    pub group_label: SmolStr,
    pub status: PredictionMarketStatus,
    pub oracle_status: PredictionOracleStatus,
    pub resolved_outcome: Option<SmolStr>,
    pub headline: bool,
    pub volume: Option<Decimal>,
    pub volume_24h: Option<Decimal>,
    pub liquidity: Option<Decimal>,
    pub open_interest: Option<Decimal>,
    pub change_24h: Option<Decimal>,
    pub best_bid: Option<Decimal>,
    pub best_ask: Option<Decimal>,
    pub tick_size: Option<Decimal>,
    pub close_time: Option<UnixMillis>,
    pub end_time: Option<UnixMillis>,
    pub description: Option<SmolStr>,
    pub condition_id: Option<SmolStr>,
    pub legs: Vec<PredictionLeg>,
    pub default_leg: Option<PredictionLegRef>,
}

impl PredictionMarket {
    pub const fn is_open(&self) -> bool {
        matches!(self.status, PredictionMarketStatus::Open)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionEventDetail {
    pub event: PredictionEventRef,
    pub title: SmolStr,
    pub description: Option<SmolStr>,
    pub resolution_source: Option<SmolStr>,
    pub external_url: Option<SmolStr>,
    pub oracle_status: PredictionOracleStatus,
    pub tags: Vec<SmolStr>,
    pub mutually_exclusive: Option<bool>,
    pub volume: Option<Decimal>,
    pub volume_24h: Option<Decimal>,
    pub liquidity: Option<Decimal>,
    pub open_interest: Option<Decimal>,
    pub close_time: Option<UnixMillis>,
    pub end_time: Option<UnixMillis>,
    pub markets: Vec<PredictionMarket>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionTrade {
    pub trade_id: SmolStr,
    pub leg: PredictionLegRef,
    pub price: Decimal,
    pub size: Decimal,
    pub notional: Decimal,
    pub side: TradeSide,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PredictionPricePoint {
    pub timestamp: UnixMillis,
    pub probability: Decimal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PredictionCandle {
    pub timestamp: UnixMillis,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    pub open_interest: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionSeries {
    pub leg: PredictionLegRef,
    pub points: Vec<PredictionPricePoint>,
    pub candles: Vec<PredictionCandle>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PredictionOrderBook {
    pub leg: PredictionLegRef,
    pub tick_size: Decimal,
    pub bids: Vec<OrderBookLevel>,
    pub asks: Vec<OrderBookLevel>,
    pub last_trade_price: Option<Decimal>,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PredictionOrderBookUpdate {
    Replace {
        bids: Vec<OrderBookLevel>,
        asks: Vec<OrderBookLevel>,
        timestamp: UnixMillis,
    },
    Levels {
        bids: Vec<OrderBookLevel>,
        asks: Vec<OrderBookLevel>,
        timestamp: UnixMillis,
    },
    TickSize {
        tick_size: Decimal,
        timestamp: UnixMillis,
    },
    LastTrade {
        price: Decimal,
        timestamp: UnixMillis,
    },
}

pub fn aggregate_oracle_status(
    statuses: impl IntoIterator<Item = PredictionOracleStatus>,
) -> PredictionOracleStatus {
    let mut saw_any = false;
    let mut saw_active = false;
    let mut saw_proposed = false;
    for status in statuses {
        saw_any = true;
        match status {
            PredictionOracleStatus::Disputed => return PredictionOracleStatus::Disputed,
            PredictionOracleStatus::Proposed => saw_proposed = true,
            PredictionOracleStatus::Active => saw_active = true,
            PredictionOracleStatus::Resolved => {}
        }
    }
    if saw_proposed {
        PredictionOracleStatus::Proposed
    } else if saw_active || !saw_any {
        PredictionOracleStatus::Active
    } else {
        PredictionOracleStatus::Resolved
    }
}

fn compare_opt_desc<T: Ord>(a: Option<T>, b: Option<T>) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => vb.cmp(&va),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_opt_asc<T: Ord>(a: Option<T>, b: Option<T>) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => va.cmp(&vb),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_opt_f64_desc(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => vb.total_cmp(&va),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn end_time_rank(end_time: Option<UnixMillis>, now_ms: i64) -> (u8, i64) {
    match end_time {
        Some(ts) => {
            let ms = ts.as_i64();
            if ms > now_ms { (0, ms) } else { (1, ms) }
        }
        None => (2, i64::MAX),
    }
}

fn implied_apy_rank_score(card: &PredictionEventCard, now_ms: i64) -> Option<f64> {
    let rem_ms = card.end_time?.as_i64().checked_sub(now_ms)?;
    if rem_ms <= 0 {
        return None;
    }
    let best_prob = card
        .options
        .iter()
        .filter_map(|opt| opt.probability)
        .filter(|&p| p > Decimal::ZERO && p < Decimal::ONE)
        .max()?;
    let p = f64::try_from(best_prob).ok()?;
    if !(p.is_finite() && p > 0.0 && p < 1.0) {
        return None;
    }
    let score = -p.ln() / (rem_ms as f64);
    (score.is_finite() && score > 0.0).then_some(score)
}

pub fn sort_prediction_event_cards(
    cards: &mut [PredictionEventCard],
    sort: PredictionEventsSort,
    now_ms: i64,
) {
    match sort {
        PredictionEventsSort::Volume24h => {
            cards.sort_by(|a, b| {
                compare_opt_desc(a.volume_24h.or(a.volume), b.volume_24h.or(b.volume))
            });
        }
        PredictionEventsSort::Change24h => {
            cards.sort_by(|a, b| {
                compare_opt_desc(a.change_24h.map(|d| d.abs()), b.change_24h.map(|d| d.abs()))
            });
        }
        PredictionEventsSort::Liquidity => {
            cards.sort_by(|a, b| compare_opt_desc(a.liquidity, b.liquidity));
        }
        PredictionEventsSort::EndTime => {
            cards.sort_by_key(|card| end_time_rank(card.end_time, now_ms));
        }
        PredictionEventsSort::ImpliedApy => {
            cards.sort_by(|a, b| {
                compare_opt_f64_desc(
                    implied_apy_rank_score(a, now_ms),
                    implied_apy_rank_score(b, now_ms),
                )
            });
        }
        PredictionEventsSort::Spread => {
            cards.sort_by(|a, b| compare_opt_asc(a.spread, b.spread));
        }
        PredictionEventsSort::OpenInterest => {
            cards.sort_by(|a, b| compare_opt_desc(a.open_interest, b.open_interest));
        }
    }
}
