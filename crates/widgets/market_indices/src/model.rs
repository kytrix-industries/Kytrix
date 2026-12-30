use std::sync::Arc;

use ahash::AHashMap;
use jiff::Timestamp;
use kytrix_model::{
    calendar::{
        CompiledMarketCalendar, DayOverrideKind, MarketCalendarState, MarketEvalSnapshot,
        MarketSessionKind,
    },
    domains::{
        AsciiCode16, FiniteF64, LocalizedLabel, MAX_INDEX_INTRADAY_POINTS,
        MAX_INDEX_PRICE_DECIMALS, MarketIndexAssetClass, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog,
    },
};
use smol_str::SmolStr;
use ui::{color::Color, controls::feedback::BadgeTone, math::clamp_f64, theme::TerminalPalette};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TopicIdx(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CategoryIdx(pub u16);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MoveDirection {
    Up,
    #[default]
    Flat,
    Down,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuotaStatus {
    #[default]
    Active,
    Overflow,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComputedQuote {
    pub last_price: f64,
    pub open_price: f64,
    pub high_price: f64,
    pub low_price: f64,
    pub prev_close_price: f64,
    pub delta: f64,
    pub change_pct: f64,
    pub open_gap: f64,
    pub amplitude: f64,
    pub range_pos: Option<f64>,
    pub normalized_move: f64,
    pub direction: MoveDirection,
    pub timestamp_ms: i64,
    pub is_trading: bool,
    pub version: u64,
}

impl ComputedQuote {
    pub fn from_quote(
        quote: &MarketIndexQuote,
        asset_class: MarketIndexAssetClass,
        version: u64,
    ) -> Option<Self> {
        let last = quote.last_price.get();
        let allow_non_positive = asset_class == MarketIndexAssetClass::BondYield;
        let valid_ref = |v: f64| allow_non_positive || v > 0.0;
        let prev_close_raw = quote.prev_close_price.get();
        let prev_close = if valid_ref(prev_close_raw) {
            prev_close_raw
        } else {
            last
        };
        let open_raw = quote.open_price.get();
        let open = if valid_ref(open_raw) { open_raw } else { last };
        let raw_high = quote.high_price.get().max(last);
        let low_raw = quote.low_price.get();
        let raw_low = if valid_ref(low_raw) {
            low_raw.min(last)
        } else {
            last
        };
        let high = raw_high.max(raw_low);
        let low = raw_low.min(raw_high);

        let delta = last - prev_close;
        let prev_abs = prev_close.abs();
        let change_pct = quote.change_pct.get();
        let open_gap = if allow_non_positive {
            (open - prev_close) * 100.0
        } else if prev_abs > 1e-12 {
            ((open - prev_close) / prev_abs) * 100.0
        } else {
            0.0
        };
        let amplitude = if allow_non_positive {
            (high - low) * 100.0
        } else if prev_abs > 1e-12 {
            ((high - low) / prev_abs) * 100.0
        } else {
            0.0
        };
        let span = high - low;
        let range_pos = if span.is_finite() && span > 1e-12 {
            Some(clamp_f64((last - low) / span, 0.0, 1.0))
        } else {
            None
        };
        let normalized_move = if asset_class == MarketIndexAssetClass::BondYield {
            delta * 100.0
        } else {
            change_pct
        };
        let direction = if normalized_move.abs() <= 1e-4 {
            MoveDirection::Flat
        } else if normalized_move > 0.0 {
            MoveDirection::Up
        } else {
            MoveDirection::Down
        };

        Some(Self {
            last_price: last,
            open_price: open,
            high_price: high,
            low_price: low,
            prev_close_price: prev_close,
            delta,
            change_pct,
            open_gap,
            amplitude,
            range_pos,
            normalized_move,
            direction,
            timestamp_ms: quote.timestamp_ms.as_i64(),
            is_trading: quote.is_trading,
            version,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntradayBuffer {
    pub points: Vec<MarketIndexIntradayPoint>,
    pub prices: Vec<f64>,
    pub prev_close_price: f64,
    pub is_previous_session: bool,
    pub min_price: f64,
    pub max_price: f64,
    pub version: u64,
}

impl Default for IntradayBuffer {
    fn default() -> Self {
        Self {
            points: Vec::new(),
            prices: Vec::new(),
            prev_close_price: 0.0,
            is_previous_session: false,
            min_price: f64::INFINITY,
            max_price: f64::NEG_INFINITY,
            version: 0,
        }
    }
}

impl IntradayBuffer {
    pub const fn bucket_interval_ms(asset_class: MarketIndexAssetClass) -> i64 {
        match asset_class {
            MarketIndexAssetClass::EquityIndex
            | MarketIndexAssetClass::Volatility
            | MarketIndexAssetClass::Other => 120_000,
            MarketIndexAssetClass::Forex
            | MarketIndexAssetClass::BondYield
            | MarketIndexAssetClass::Commodity
            | MarketIndexAssetClass::Crypto => 300_000,
        }
    }

    pub fn apply_series(&mut self, series: &MarketIndexIntradaySeries) {
        self.points.clear();
        self.prices.clear();
        self.min_price = f64::INFINITY;
        self.max_price = f64::NEG_INFINITY;
        self.prev_close_price = series.prev_close_price.get();
        self.is_previous_session = series.is_previous_session;

        let count = series.points.len();
        if count <= MAX_INDEX_INTRADAY_POINTS {
            self.points.reserve(count);
            self.prices.reserve(count);
            for pt in &series.points {
                let price = pt.price.get();
                self.min_price = self.min_price.min(price);
                self.max_price = self.max_price.max(price);
                self.points.push(*pt);
                self.prices.push(price);
            }
        } else {
            self.points.reserve(MAX_INDEX_INTRADAY_POINTS);
            self.prices.reserve(MAX_INDEX_INTRADAY_POINTS);
            let step = (count - 1) as f64 / (MAX_INDEX_INTRADAY_POINTS - 1) as f64;
            for i in 0..MAX_INDEX_INTRADAY_POINTS {
                let idx = ((i as f64 * step).round() as usize).min(count - 1);
                let pt = series.points[idx];
                let price = pt.price.get();
                self.min_price = self.min_price.min(price);
                self.max_price = self.max_price.max(price);
                self.points.push(pt);
                self.prices.push(price);
            }
        }
        self.version = self.version.wrapping_add(1).max(1);
    }

    pub fn push_quote(&mut self, quote: &ComputedQuote, asset_class: MarketIndexAssetClass) {
        let Some(last_price) = FiniteF64::new(quote.last_price) else {
            return;
        };
        let allow_non_positive = asset_class == MarketIndexAssetClass::BondYield;
        let valid_prev = quote.prev_close_price.is_finite()
            && (allow_non_positive || quote.prev_close_price > 0.0);
        if valid_prev {
            if self.points.is_empty() {
                self.prev_close_price = quote.prev_close_price;
            } else if (quote.prev_close_price - self.prev_close_price).abs() > 1e-9 {
                self.points.clear();
                self.prices.clear();
                self.min_price = f64::INFINITY;
                self.max_price = f64::NEG_INFINITY;
                self.prev_close_price = quote.prev_close_price;
                self.is_previous_session = false;
            }
        }

        let bucket_ms = Self::bucket_interval_ms(asset_class);
        let ts_ms = quote.timestamp_ms.max(0);
        let bucket = ts_ms / bucket_ms;
        let pt = MarketIndexIntradayPoint {
            timestamp_ms: data_core::time::UnixMillis::new(ts_ms)
                .unwrap_or(data_core::time::UnixMillis::ZERO),
            price: last_price,
        };

        if let Some(last) = self.points.last_mut() {
            let last_bucket = last.timestamp_ms.as_i64().max(0) / bucket_ms;
            if bucket == last_bucket {
                if !self.is_previous_session && last.price == pt.price {
                    last.timestamp_ms = pt.timestamp_ms;
                    return;
                }
                *last = pt;
                if let Some(lp) = self.prices.last_mut() {
                    *lp = last_price.get();
                }
                self.is_previous_session = false;
                self.recompute_extrema_if_needed();
                self.version = self.version.wrapping_add(1).max(1);
                return;
            }
        }

        if self.points.len() >= MAX_INDEX_INTRADAY_POINTS {
            let remove_count = self.points.len() + 1 - MAX_INDEX_INTRADAY_POINTS;
            self.points.drain(..remove_count);
            self.prices.drain(..remove_count);
            self.points.push(pt);
            self.prices.push(pt.price.get());
            self.recompute_extrema_if_needed();
        } else {
            let price = pt.price.get();
            self.points.push(pt);
            self.prices.push(price);
            self.min_price = self.min_price.min(price);
            self.max_price = self.max_price.max(price);
        }
        self.is_previous_session = false;
        self.version = self.version.wrapping_add(1).max(1);
    }

    pub fn to_series(&self, code: SmolStr) -> MarketIndexIntradaySeries {
        MarketIndexIntradaySeries {
            code,
            prev_close_price: FiniteF64::new(self.prev_close_price).unwrap_or(FiniteF64::ZERO),
            is_previous_session: self.is_previous_session,
            points: self.points.clone(),
        }
    }

    fn recompute_extrema_if_needed(&mut self) {
        self.min_price = f64::INFINITY;
        self.max_price = f64::NEG_INFINITY;
        for pt in &self.points {
            let price = pt.price.get();
            self.min_price = self.min_price.min(price);
            self.max_price = self.max_price.max(price);
        }
    }
}

pub const fn session_badge_tone(status: MarketSessionKind) -> BadgeTone {
    match status {
        MarketSessionKind::Open => BadgeTone::Success,
        MarketSessionKind::Pre | MarketSessionKind::Post | MarketSessionKind::Overnight => {
            BadgeTone::Info
        }
        MarketSessionKind::Lunch => BadgeTone::Warning,
        MarketSessionKind::Closed => BadgeTone::Neutral,
    }
}

pub const fn session_status_color(status: MarketSessionKind, palette: &TerminalPalette) -> Color {
    match status {
        MarketSessionKind::Open => palette.success,
        MarketSessionKind::Pre | MarketSessionKind::Post | MarketSessionKind::Overnight => {
            palette.info
        }
        MarketSessionKind::Lunch => palette.warning,
        MarketSessionKind::Closed => palette.text_muted,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedSession {
    pub status: MarketSessionKind,
    pub next_status: Option<MarketSessionKind>,
    pub next_transition_ts: Option<i64>,
    pub override_kind: Option<DayOverrideKind>,
    pub override_reason: Option<LocalizedLabel>,
    pub has_calendar: bool,
    pub is_estimated: bool,
    pub local_hour: u8,
    pub local_minute: u8,
    pub tz_abbr: SmolStr,
}

impl Default for ResolvedSession {
    fn default() -> Self {
        Self {
            status: MarketSessionKind::Closed,
            next_status: None,
            next_transition_ts: None,
            override_kind: None,
            override_reason: None,
            has_calendar: false,
            is_estimated: true,
            local_hour: 0,
            local_minute: 0,
            tz_abbr: SmolStr::new_static(""),
        }
    }
}

impl ResolvedSession {
    pub fn countdown_seconds(&self, now_sec: i64) -> Option<u64> {
        self.next_transition_ts
            .map(|ts| ts.saturating_sub(now_sec).max(0) as u64)
    }

    pub const fn badge_tone(&self) -> BadgeTone {
        session_badge_tone(self.status)
    }

    pub const fn status_color(&self, palette: &TerminalPalette) -> Color {
        session_status_color(self.status, palette)
    }
}

#[derive(Clone, Debug, Default)]
pub struct CalendarSessionCache {
    generation: u64,
    minute_bucket: i64,
    earliest_next_transition_ts: Option<i64>,
    has_calendar_error: bool,
    calendar: Option<Arc<CompiledMarketCalendar>>,
    snapshots: AHashMap<AsciiCode16, MarketEvalSnapshot>,
    scratch_eval: Vec<MarketEvalSnapshot>,
}

impl CalendarSessionCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn refresh_if_needed(
        &mut self,
        calendar_state: &MarketCalendarState,
        now_sec: i64,
    ) -> bool {
        let minute_bucket = now_sec.div_euclid(60);
        let gen_changed = self.generation != calendar_state.generation;
        let min_changed = self.minute_bucket != minute_bucket;
        let transition_due = self
            .earliest_next_transition_ts
            .is_some_and(|ts| now_sec >= ts);
        let err_changed = self.has_calendar_error != calendar_state.last_error.is_some();

        if !gen_changed
            && !min_changed
            && !transition_due
            && !err_changed
            && !self.snapshots.is_empty()
        {
            return false;
        }

        let now = Timestamp::from_second(now_sec).unwrap_or(Timestamp::UNIX_EPOCH);
        calendar_state
            .calendar
            .evaluate_all_into(now, &mut self.scratch_eval);

        self.snapshots.clear();
        let mut earliest: Option<i64> = None;
        for snap in self.scratch_eval.drain(..) {
            if let Some(ts) = snap.next_transition_ts {
                earliest = Some(match earliest {
                    Some(cur) => cur.min(ts),
                    None => ts,
                });
            }
            self.snapshots.insert(snap.mic, snap);
        }

        self.calendar = Some(Arc::clone(&calendar_state.calendar));
        self.generation = calendar_state.generation;
        self.minute_bucket = minute_bucket;
        self.earliest_next_transition_ts = earliest;
        self.has_calendar_error = calendar_state.last_error.is_some();
        true
    }

    pub fn resolve(
        &self,
        market_id: Option<&str>,
        quote_is_trading: Option<bool>,
    ) -> ResolvedSession {
        if let Some(mic) = market_id.and_then(AsciiCode16::new)
            && let Some(snap) = self.snapshots.get(&mic)
        {
            let override_reason = snap.override_idx.and_then(|idx| {
                self.calendar
                    .as_ref()
                    .and_then(|cal| cal.override_reason(idx).cloned())
            });
            return ResolvedSession {
                status: snap.status,
                next_status: snap.next_status,
                next_transition_ts: snap.next_transition_ts,
                override_kind: snap.override_kind,
                override_reason,
                has_calendar: true,
                is_estimated: snap.is_estimated || self.has_calendar_error,
                local_hour: snap.local_hour,
                local_minute: snap.local_minute,
                tz_abbr: SmolStr::new(snap.tz_abbr.as_str()),
            };
        }

        let status = match quote_is_trading {
            Some(true) => MarketSessionKind::Open,
            Some(false) | None => MarketSessionKind::Closed,
        };
        ResolvedSession {
            status,
            next_status: None,
            next_transition_ts: None,
            override_kind: None,
            override_reason: None,
            has_calendar: false,
            is_estimated: true,
            local_hour: 0,
            local_minute: 0,
            tz_abbr: SmolStr::new_static(""),
        }
    }

    pub fn snapshot_for_mic(&self, mic: &str) -> Option<&MarketEvalSnapshot> {
        let code = AsciiCode16::new(mic)?;
        self.snapshots.get(&code)
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub const fn has_calendar_error(&self) -> bool {
        self.has_calendar_error
    }
}

#[derive(Clone, Debug)]
pub struct CatalogCategoryRecord {
    pub idx: CategoryIdx,
    pub code: SmolStr,
    pub name: LocalizedLabel,
}

#[derive(Clone, Debug)]
pub struct TopicRecord {
    pub idx: TopicIdx,
    pub code: SmolStr,
    pub category_code: SmolStr,
    pub category_idx: Option<CategoryIdx>,
    pub name: LocalizedLabel,
    pub asset_class: MarketIndexAssetClass,
    pub price_decimals: u8,
    pub market_id: Option<SmolStr>,
    pub currency: Option<SmolStr>,
    pub featured: bool,
    pub selected: bool,
    pub pinned: bool,
    pub in_compare: bool,
    pub quota: QuotaStatus,
    pub quote: Option<ComputedQuote>,
    pub raw_quote: Option<MarketIndexQuote>,
    pub intraday: IntradayBuffer,
    pub session: ResolvedSession,
}

impl TopicRecord {
    pub fn localized_name(&self, is_zh: bool) -> &str {
        if is_zh && !self.name.zh.is_empty() {
            self.name.zh.as_str()
        } else {
            self.name.en.as_str()
        }
    }

    pub fn clamped_decimals(&self) -> u8 {
        self.price_decimals.min(MAX_INDEX_PRICE_DECIMALS)
    }
}

#[derive(Clone, Debug, Default)]
pub struct MarketIndicesWarm {
    pub account_id: Option<SmolStr>,
    pub catalog: Option<MarketIndicesCatalog>,
    pub session_limit: u32,
    pub quotes: AHashMap<SmolStr, MarketIndexQuote>,
    pub intraday: AHashMap<SmolStr, MarketIndexIntradaySeries>,
    pub selection_codes: Vec<SmolStr>,
}
