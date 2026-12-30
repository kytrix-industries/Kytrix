use std::{
    cmp::Ordering,
    collections::{BTreeMap, VecDeque},
};

use ahash::{AHashMap, AHashSet};
use data_core::decimal::{Decimal, decimal_ceil_to_tick, decimal_floor_to_tick};
use i18n::locale::Locale;
use market_model::{
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionCandle, PredictionCategory, PredictionEventCard, PredictionEventDetail,
        PredictionEventsPage, PredictionEventsSort, PredictionLeg, PredictionLegRef,
        PredictionMarket, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::VenueId,
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::SmolStr;
use ui::math::{clamp_f32, clamp_f64};

use crate::{
    config::{PREDICTION_VENUES, PredictionMarketTabConfig, ScannerFilterConfig},
    quant::{
        BookPriceQty, DEFAULT_SLIPPAGE_SIZES_USD, HeadlinePrice, SlippageGauge,
        compute_headline_price, compute_implied_apy, compute_slippage_chips,
    },
    viewport::{ChartViewport, DetailInlinePrefs},
};

pub const MAX_VISIBLE_SERIES: usize = 6;
pub const DEFAULT_TOP_SERIES: usize = 4;
pub const MAX_BOOK_LEVELS_PER_SIDE: usize = 5_000;
pub const DEFAULT_BOOK_WINDOW_ROWS: usize = 24;
pub const MAX_BOOK_WINDOW_ROWS: usize = 256;
pub const TRADE_TAPE_CAPACITY: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub struct ScannerEntry {
    pub card: PredictionEventCard,
    pub search_haystack_lower: String,
    pub category_key_lower: SmolStr,
    pub category_label_lower: SmolStr,
    pub top_prob: Option<f64>,
    pub volume_24h_key: f64,
    pub abs_change_24h_key: f64,
    pub liquidity_key: f64,
    pub end_time_ms: Option<i64>,
    pub implied_apy_key: f64,
    pub spread_key: f64,
    pub open_interest_key: f64,
    pub carry_eligible: bool,
}

impl ScannerEntry {
    pub fn from_card(card: PredictionEventCard, now_ms: i64) -> Self {
        let mut haystack = String::with_capacity(
            card.title.len() + card.event.event_id.len() + card.options.len() * 16 + 32,
        );
        haystack.push_str(&card.title.to_ascii_lowercase());
        haystack.push(' ');
        haystack.push_str(&card.event.event_id.to_ascii_lowercase());
        for tag in &card.tags {
            haystack.push(' ');
            haystack.push_str(&tag.to_ascii_lowercase());
        }
        for opt in &card.options {
            haystack.push(' ');
            haystack.push_str(&opt.label.to_ascii_lowercase());
        }
        let category_key_lower = SmolStr::new(card.category.key.to_ascii_lowercase());
        let category_label_lower = SmolStr::new(card.category.label.to_ascii_lowercase());

        let top_prob = card
            .options
            .iter()
            .filter_map(|opt| opt.probability.and_then(|d| d.to_f64()))
            .filter(|p| p.is_finite() && (0.0..=1.0).contains(p))
            .fold(None, |acc: Option<f64>, p| {
                Some(acc.map_or(p, |cur| cur.max(p)))
            });

        let volume_24h_key = card
            .volume_24h
            .or(card.volume)
            .and_then(|d| d.to_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(f64::NAN);
        let abs_change_24h_key = card
            .change_24h
            .and_then(|d| d.to_f64())
            .filter(|v| v.is_finite())
            .map(f64::abs)
            .unwrap_or(f64::NAN);
        let liquidity_key = card
            .liquidity
            .and_then(|d| d.to_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(f64::NAN);
        let end_time_ms = card.end_time.map(|t| t.as_i64());
        let spread_key = card
            .spread
            .and_then(|d| d.to_f64())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(f64::NAN);
        let open_interest_key = card
            .open_interest
            .and_then(|d| d.to_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(f64::NAN);

        let mut entry = Self {
            card,
            search_haystack_lower: haystack,
            category_key_lower,
            category_label_lower,
            top_prob,
            volume_24h_key,
            abs_change_24h_key,
            liquidity_key,
            end_time_ms,
            implied_apy_key: f64::NAN,
            spread_key,
            open_interest_key,
            carry_eligible: false,
        };
        entry.refresh_time_keys(now_ms);
        entry
    }

    pub fn refresh_time_keys(&mut self, now_ms: i64) {
        self.implied_apy_key = f64::NAN;
        self.carry_eligible = false;
        let Some(end_ms) = self.end_time_ms else {
            return;
        };
        let best_prob = self
            .card
            .options
            .iter()
            .filter_map(|opt| opt.probability.and_then(|d| d.to_f64()))
            .filter(|p| p.is_finite() && *p > 0.01 && *p < 0.9999)
            .fold(None, |acc: Option<f64>, p| {
                Some(acc.map_or(p, |cur| cur.max(p)))
            });
        if let Some(p) = best_prob
            && let Some(apy) = compute_implied_apy(p, now_ms, end_ms)
        {
            self.implied_apy_key = apy.simple_annualized;
            self.carry_eligible = apy.carry_eligible;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VenueScannerStatus {
    #[default]
    Idle,
    Loading,
    Loaded {
        count: usize,
        updated_at_ms: i64,
    },
    Disconnected {
        needs_credentials: bool,
    },
    Error(SmolStr),
}

#[derive(Clone, Debug)]
pub struct ScannerStore {
    entries: Vec<ScannerEntry>,
    visible_indices: Vec<u32>,
    categories: Vec<PredictionCategory>,
    venue_status: [VenueScannerStatus; VenueId::ALL.len()],
    last_sort_now_ms: i64,
    version: u64,
}

impl Default for ScannerStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ScannerStore {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            visible_indices: Vec::new(),
            categories: Vec::new(),
            venue_status: std::array::from_fn(|_| VenueScannerStatus::Idle),
            last_sort_now_ms: 0,
            version: 0,
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.visible_indices.clear();
        self.categories.clear();
        self.venue_status.fill(VenueScannerStatus::Idle);
        self.version = self.version.wrapping_add(1);
    }

    pub fn set_venue_status(&mut self, venue: VenueId, status: VenueScannerStatus) {
        let slot = &mut self.venue_status[venue as usize];
        if *slot != status {
            *slot = status;
            self.version = self.version.wrapping_add(1);
        }
    }

    pub fn venue_status(&self, venue: VenueId) -> &VenueScannerStatus {
        &self.venue_status[venue as usize]
    }

    pub fn replace_venue_page(&mut self, venue: VenueId, page: PredictionEventsPage, now_ms: i64) {
        self.entries
            .retain(|entry| entry.card.event.route.venue != venue);
        let added = page.events.len();
        self.entries.reserve(added);
        for card in page.events {
            self.entries.push(ScannerEntry::from_card(card, now_ms));
        }
        self.merge_categories(page.categories);
        self.venue_status[venue as usize] = VenueScannerStatus::Loaded {
            count: added,
            updated_at_ms: now_ms,
        };
        self.version = self.version.wrapping_add(1);
    }

    pub fn clear_venue(&mut self, venue: VenueId) {
        self.entries
            .retain(|entry| entry.card.event.route.venue != venue);
        self.rebuild_categories_from_entries();
        self.version = self.version.wrapping_add(1);
    }

    pub fn recompute_time_keys(&mut self, now_ms: i64) {
        for entry in &mut self.entries {
            entry.refresh_time_keys(now_ms);
        }
        self.last_sort_now_ms = now_ms;
    }

    pub fn apply_filter_and_sort(&mut self, filter: &ScannerFilterConfig, now_ms: i64) {
        self.last_sort_now_ms = now_ms;
        let mask = filter.effective_venue_mask();
        let cat_filter = filter
            .category
            .as_ref()
            .map(|c| c.trim().to_ascii_lowercase())
            .filter(|c| !c.is_empty());
        let search_needle = filter.search.trim().to_ascii_lowercase();

        self.visible_indices.clear();
        if self.visible_indices.capacity() < self.entries.len() {
            self.visible_indices
                .reserve(self.entries.len() - self.visible_indices.capacity());
        }

        for (idx, entry) in self.entries.iter().enumerate() {
            if !mask.contains(entry.card.event.route.venue) {
                continue;
            }
            if let Some(ref cat) = cat_filter
                && entry.category_key_lower.as_str() != cat.as_str()
                && entry.category_label_lower.as_str() != cat.as_str()
            {
                continue;
            }
            if !search_needle.is_empty()
                && !entry.search_haystack_lower.contains(search_needle.as_str())
            {
                continue;
            }
            self.visible_indices.push(idx as u32);
        }

        let entries = &self.entries;
        let sort = filter.sort;
        self.visible_indices.sort_unstable_by(|&ia, &ib| {
            let a = &entries[ia as usize];
            let b = &entries[ib as usize];
            let primary = match sort {
                PredictionEventsSort::Volume24h => {
                    cmp_f64_desc_nan_last(a.volume_24h_key, b.volume_24h_key)
                }
                PredictionEventsSort::Change24h => {
                    cmp_f64_desc_nan_last(a.abs_change_24h_key, b.abs_change_24h_key)
                }
                PredictionEventsSort::Liquidity => {
                    cmp_f64_desc_nan_last(a.liquidity_key, b.liquidity_key)
                }
                PredictionEventsSort::EndTime => end_time_sort_key(a.end_time_ms, now_ms)
                    .cmp(&end_time_sort_key(b.end_time_ms, now_ms)),
                PredictionEventsSort::ImpliedApy => {
                    cmp_f64_desc_nan_last(a.implied_apy_key, b.implied_apy_key)
                }
                PredictionEventsSort::Spread => cmp_f64_asc_nan_last(a.spread_key, b.spread_key),
                PredictionEventsSort::OpenInterest => {
                    cmp_f64_desc_nan_last(a.open_interest_key, b.open_interest_key)
                }
            };
            primary
                .then_with(|| a.card.event.route.venue.cmp(&b.card.event.route.venue))
                .then_with(|| a.card.event.event_id.cmp(&b.card.event.event_id))
                .then_with(|| ia.cmp(&ib))
        });
    }

    pub fn entries(&self) -> &[ScannerEntry] {
        &self.entries
    }

    pub fn visible_indices(&self) -> &[u32] {
        &self.visible_indices
    }

    pub fn visible_len(&self) -> usize {
        self.visible_indices.len()
    }

    pub fn visible_entry(&self, row: usize) -> Option<&ScannerEntry> {
        let idx = *self.visible_indices.get(row)? as usize;
        self.entries.get(idx)
    }

    pub fn categories(&self) -> &[PredictionCategory] {
        &self.categories
    }

    pub fn has_any_loaded_venue(&self) -> bool {
        PREDICTION_VENUES.iter().any(|&v| {
            matches!(
                self.venue_status[v as usize],
                VenueScannerStatus::Loaded { .. }
            )
        })
    }

    pub fn all_prediction_venues_disconnected(&self) -> bool {
        PREDICTION_VENUES.iter().all(|&v| {
            matches!(
                self.venue_status[v as usize],
                VenueScannerStatus::Disconnected { .. }
            )
        })
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    fn merge_categories(&mut self, incoming: Vec<PredictionCategory>) {
        for cat in incoming {
            if cat.key.trim().is_empty() {
                continue;
            }
            if !self
                .categories
                .iter()
                .any(|existing| existing.key.eq_ignore_ascii_case(cat.key.as_str()))
            {
                self.categories.push(cat);
            }
        }
        for entry in &self.entries {
            let cat = &entry.card.category;
            if cat.key.trim().is_empty() {
                continue;
            }
            if !self
                .categories
                .iter()
                .any(|existing| existing.key.eq_ignore_ascii_case(cat.key.as_str()))
            {
                self.categories.push(cat.clone());
            }
        }
        self.categories.sort_by(|a, b| {
            a.label
                .to_ascii_lowercase()
                .cmp(&b.label.to_ascii_lowercase())
        });
    }

    fn rebuild_categories_from_entries(&mut self) {
        self.categories.clear();
        self.merge_categories(Vec::new());
    }
}

#[inline]
fn cmp_f64_desc_nan_last(a: f64, b: f64) -> Ordering {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => b.total_cmp(&a),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => Ordering::Equal,
    }
}

#[inline]
fn cmp_f64_asc_nan_last(a: f64, b: f64) -> Ordering {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => a.total_cmp(&b),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => Ordering::Equal,
    }
}

#[inline]
fn end_time_sort_key(end_time_ms: Option<i64>, now_ms: i64) -> (u8, i64) {
    match end_time_ms {
        Some(ms) if ms > now_ms => (0, ms),
        Some(ms) => (1, ms),
        None => (2, i64::MAX),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CandleF32 {
    pub ts_ms: i64,
    pub open: f32,
    pub high: f32,
    pub low: f32,
    pub close: f32,
    pub volume: f32,
}

impl CandleF32 {
    fn from_candle(c: &PredictionCandle) -> Self {
        Self {
            ts_ms: c.timestamp.as_i64(),
            open: c.open.to_f64().unwrap_or(f64::NAN) as f32,
            high: c.high.to_f64().unwrap_or(f64::NAN) as f32,
            low: c.low.to_f64().unwrap_or(f64::NAN) as f32,
            close: c.close.to_f64().unwrap_or(f64::NAN) as f32,
            volume: c.volume.to_f64().unwrap_or(0.0) as f32,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeriesBuffer {
    pub timestamps_ms: Vec<i64>,
    pub probs: Vec<f32>,
    pub candles: Vec<PredictionCandle>,
    pub candles_f32: Vec<CandleF32>,
    pub min_prob: f32,
    pub max_prob: f32,
    pub has_prob_bounds: bool,
    pub version: u64,
}

impl SeriesBuffer {
    pub fn len(&self) -> usize {
        self.timestamps_ms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.timestamps_ms.is_empty()
    }

    pub fn latest_prob(&self) -> Option<f32> {
        self.probs.last().copied()
    }

    pub fn latest_ts(&self) -> Option<i64> {
        self.timestamps_ms.last().copied()
    }

    pub fn bounds_ms(&self) -> Option<(i64, i64)> {
        let first = self.timestamps_ms.first().copied();
        let last = self.timestamps_ms.last().copied();
        let c_first = self.candles.first().map(|c| c.timestamp.as_i64());
        let c_last = self.candles.last().map(|c| c.timestamp.as_i64());
        let lo = match (first, c_first) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }?;
        let hi = match (last, c_last) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }?;
        Some((lo, hi))
    }

    pub fn clear(&mut self) {
        self.timestamps_ms.clear();
        self.probs.clear();
        self.candles.clear();
        self.candles_f32.clear();
        self.min_prob = f32::INFINITY;
        self.max_prob = f32::NEG_INFINITY;
        self.has_prob_bounds = false;
        self.version = self.version.wrapping_add(1);
    }

    pub fn replace_from_series(&mut self, series: &PredictionSeries) {
        self.timestamps_ms.clear();
        self.probs.clear();
        self.candles.clear();
        self.candles_f32.clear();
        self.min_prob = f32::INFINITY;
        self.max_prob = f32::NEG_INFINITY;
        self.has_prob_bounds = false;

        let mut pts: Vec<(i64, f32)> = series
            .points
            .iter()
            .filter_map(|pt| {
                let p = pt.probability.to_f64()?;
                p.is_finite()
                    .then_some((pt.timestamp.as_i64(), clamp_f64(p, 0.0, 1.0) as f32))
            })
            .collect();
        pts.sort_by_key(|&(ts, _)| ts);

        self.timestamps_ms.reserve(pts.len());
        self.probs.reserve(pts.len());
        for (ts, prob) in pts {
            if let Some(&last_ts) = self.timestamps_ms.last()
                && last_ts == ts
            {
                if let Some(last_p) = self.probs.last_mut() {
                    *last_p = prob;
                }
                continue;
            }
            self.timestamps_ms.push(ts);
            self.probs.push(prob);
        }
        self.recompute_prob_bounds();

        self.candles.extend_from_slice(&series.candles);
        self.candles.sort_by_key(|c| c.timestamp.as_i64());
        self.candles.dedup_by_key(|c| c.timestamp.as_i64());
        self.candles_f32.reserve(self.candles.len());
        for c in &self.candles {
            self.candles_f32.push(CandleF32::from_candle(c));
        }
        self.version = self.version.wrapping_add(1);
    }

    fn recompute_prob_bounds(&mut self) {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &p in &self.probs {
            if p.is_finite() {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        if lo.is_finite() && hi.is_finite() {
            self.min_prob = lo;
            self.max_prob = hi;
            self.has_prob_bounds = true;
        } else {
            self.min_prob = f32::INFINITY;
            self.max_prob = f32::NEG_INFINITY;
            self.has_prob_bounds = false;
        }
    }

    pub fn upsert_point(&mut self, ts_ms: i64, prob: f32) -> bool {
        if !prob.is_finite() {
            return false;
        }
        let clamped = clamp_f64(f64::from(prob), 0.0, 1.0) as f32;
        if let Some(&last_ts) = self.timestamps_ms.last() {
            if ts_ms > last_ts {
                self.timestamps_ms.push(ts_ms);
                self.probs.push(clamped);
                if self.has_prob_bounds {
                    self.min_prob = self.min_prob.min(clamped);
                    self.max_prob = self.max_prob.max(clamped);
                } else {
                    self.min_prob = clamped;
                    self.max_prob = clamped;
                    self.has_prob_bounds = true;
                }
                self.version = self.version.wrapping_add(1);
                return true;
            }
            if ts_ms == last_ts {
                if let Some(last_p) = self.probs.last_mut() {
                    if (*last_p - clamped).abs() <= f32::EPSILON {
                        return false;
                    }
                    let old = *last_p;
                    *last_p = clamped;
                    if self.has_prob_bounds && (old <= self.min_prob || old >= self.max_prob) {
                        self.recompute_prob_bounds();
                    } else if self.has_prob_bounds {
                        self.min_prob = self.min_prob.min(clamped);
                        self.max_prob = self.max_prob.max(clamped);
                    }
                    self.version = self.version.wrapping_add(1);
                    return true;
                }
                return false;
            }
            match self.timestamps_ms.binary_search(&ts_ms) {
                Ok(idx) => {
                    if (self.probs[idx] - clamped).abs() <= f32::EPSILON {
                        return false;
                    }
                    let old = self.probs[idx];
                    self.probs[idx] = clamped;
                    if self.has_prob_bounds && (old <= self.min_prob || old >= self.max_prob) {
                        self.recompute_prob_bounds();
                    } else if self.has_prob_bounds {
                        self.min_prob = self.min_prob.min(clamped);
                        self.max_prob = self.max_prob.max(clamped);
                    }
                    self.version = self.version.wrapping_add(1);
                    true
                }
                Err(idx) => {
                    self.timestamps_ms.insert(idx, ts_ms);
                    self.probs.insert(idx, clamped);
                    if self.has_prob_bounds {
                        self.min_prob = self.min_prob.min(clamped);
                        self.max_prob = self.max_prob.max(clamped);
                    } else {
                        self.min_prob = clamped;
                        self.max_prob = clamped;
                        self.has_prob_bounds = true;
                    }
                    self.version = self.version.wrapping_add(1);
                    true
                }
            }
        } else {
            self.timestamps_ms.push(ts_ms);
            self.probs.push(clamped);
            self.min_prob = clamped;
            self.max_prob = clamped;
            self.has_prob_bounds = true;
            self.version = self.version.wrapping_add(1);
            true
        }
    }

    pub fn upsert_candle(&mut self, candle: PredictionCandle) -> bool {
        let ts = candle.timestamp.as_i64();
        let cf = CandleF32::from_candle(&candle);
        if let Some(last) = self.candles.last_mut() {
            let last_ts = last.timestamp.as_i64();
            if ts > last_ts {
                self.candles.push(candle);
                self.candles_f32.push(cf);
                self.version = self.version.wrapping_add(1);
                return true;
            }
            if ts == last_ts {
                if *last == candle {
                    return false;
                }
                *last = candle;
                if let Some(lf) = self.candles_f32.last_mut() {
                    *lf = cf;
                }
                self.version = self.version.wrapping_add(1);
                return true;
            }
            match self
                .candles
                .binary_search_by_key(&ts, |c| c.timestamp.as_i64())
            {
                Ok(idx) => {
                    if self.candles[idx] == candle {
                        return false;
                    }
                    self.candles[idx] = candle;
                    if idx < self.candles_f32.len() {
                        self.candles_f32[idx] = cf;
                    }
                    self.version = self.version.wrapping_add(1);
                    true
                }
                Err(idx) => {
                    self.candles.insert(idx, candle);
                    if idx <= self.candles_f32.len() {
                        self.candles_f32.insert(idx, cf);
                    }
                    self.version = self.version.wrapping_add(1);
                    true
                }
            }
        } else {
            self.candles.push(candle);
            self.candles_f32.push(cf);
            self.version = self.version.wrapping_add(1);
            true
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SeriesStore {
    buffers: AHashMap<(PredictionLegRef, PredictionRange), SeriesBuffer>,
    color_slots: AHashMap<PredictionLegRef, u8>,
    slot_owners: [Option<PredictionLegRef>; MAX_VISIBLE_SERIES],
    visible_legs: Vec<PredictionLegRef>,
    detail_color_slots: AHashMap<PredictionLegRef, u8>,
    detail_slot_owners: [Option<PredictionLegRef>; MAX_VISIBLE_SERIES],
    detail_visible_legs: Vec<PredictionLegRef>,
    leg_labels: AHashMap<PredictionLegRef, SmolStr>,
    market_labels: AHashMap<PredictionLegRef, SmolStr>,
    all_legs: Vec<PredictionLeg>,
    version: u64,
}

impl SeriesStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.buffers.clear();
        self.color_slots.clear();
        self.slot_owners = std::array::from_fn(|_| None);
        self.visible_legs.clear();
        self.detail_color_slots.clear();
        self.detail_slot_owners = std::array::from_fn(|_| None);
        self.detail_visible_legs.clear();
        self.leg_labels.clear();
        self.market_labels.clear();
        self.all_legs.clear();
        self.version = self.version.wrapping_add(1);
    }

    pub fn sync_event_detail(
        &mut self,
        detail: &PredictionEventDetail,
        pinned_market_ids: &[SmolStr],
    ) -> &[PredictionLegRef] {
        self.all_legs.clear();
        self.leg_labels.clear();
        self.market_labels.clear();

        for market in &detail.markets {
            for leg in &market.legs {
                self.all_legs.push(leg.clone());
                self.leg_labels.insert(leg.leg.clone(), leg.label.clone());
                self.market_labels
                    .insert(leg.leg.clone(), market.label.clone());
            }
        }

        let mut next_visible: Vec<PredictionLegRef> = Vec::with_capacity(MAX_VISIBLE_SERIES);

        if !pinned_market_ids.is_empty() {
            for pinned_id in pinned_market_ids.iter().take(MAX_VISIBLE_SERIES) {
                if let Some(market) = detail
                    .markets
                    .iter()
                    .find(|m| m.market.market_id == *pinned_id)
                    && let Some(leg_ref) = primary_leg_of_market(market)
                    && !next_visible.contains(&leg_ref)
                {
                    next_visible.push(leg_ref);
                }
            }
        }

        if next_visible.is_empty() {
            if detail.markets.len() == 1 {
                let market = &detail.markets[0];
                if market.legs.len() >= 3 {
                    for leg in market.legs.iter().take(MAX_VISIBLE_SERIES) {
                        next_visible.push(leg.leg.clone());
                    }
                } else if let Some(leg_ref) = primary_leg_of_market(market) {
                    next_visible.push(leg_ref);
                }
            } else {
                let mut ranked: Vec<(usize, f64, PredictionLegRef)> = detail
                    .markets
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, m)| {
                        let leg_ref = primary_leg_of_market(m)?;
                        let prob = m
                            .legs
                            .iter()
                            .find(|l| l.leg == leg_ref)
                            .and_then(|l| l.probability)
                            .and_then(|d| d.to_f64())
                            .filter(|p| p.is_finite())
                            .unwrap_or(-1.0);
                        Some((idx, prob, leg_ref))
                    })
                    .collect();
                ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                for (_, _, leg_ref) in ranked.into_iter().take(DEFAULT_TOP_SERIES) {
                    if !next_visible.contains(&leg_ref) {
                        next_visible.push(leg_ref);
                    }
                }
            }
        }

        next_visible.truncate(MAX_VISIBLE_SERIES);
        assign_slot_colors(&mut self.slot_owners, &mut self.color_slots, &next_visible);
        self.visible_legs = next_visible;
        self.version = self.version.wrapping_add(1);
        &self.visible_legs
    }

    pub fn sync_detail_market(
        &mut self,
        detail: &PredictionEventDetail,
        detail_market_id: Option<&str>,
    ) -> &[PredictionLegRef] {
        let mut next_detail: Vec<PredictionLegRef> = Vec::with_capacity(MAX_VISIBLE_SERIES);
        if let Some(mid) = detail_market_id
            && let Some(market) = detail
                .markets
                .iter()
                .find(|m| m.market.market_id.as_str() == mid)
        {
            for leg in market.legs.iter().take(MAX_VISIBLE_SERIES) {
                self.leg_labels
                    .entry(leg.leg.clone())
                    .or_insert_with(|| leg.label.clone());
                self.market_labels
                    .entry(leg.leg.clone())
                    .or_insert_with(|| market.label.clone());
                if !next_detail.contains(&leg.leg) {
                    next_detail.push(leg.leg.clone());
                }
            }
        }
        assign_slot_colors(
            &mut self.detail_slot_owners,
            &mut self.detail_color_slots,
            &next_detail,
        );
        self.detail_visible_legs = next_detail;
        self.version = self.version.wrapping_add(1);
        &self.detail_visible_legs
    }

    pub fn clear_detail_legs(&mut self) {
        if self.detail_visible_legs.is_empty() && self.detail_color_slots.is_empty() {
            return;
        }
        self.detail_visible_legs.clear();
        self.detail_color_slots.clear();
        self.detail_slot_owners = std::array::from_fn(|_| None);
        self.version = self.version.wrapping_add(1);
    }

    pub fn color_slot(&self, leg: &PredictionLegRef) -> Option<u8> {
        self.color_slots.get(leg).copied()
    }

    pub fn visible_legs(&self) -> &[PredictionLegRef] {
        &self.visible_legs
    }

    pub fn detail_color_slot(&self, leg: &PredictionLegRef) -> Option<u8> {
        self.detail_color_slots.get(leg).copied()
    }

    pub fn detail_visible_legs(&self) -> &[PredictionLegRef] {
        &self.detail_visible_legs
    }

    pub fn union_active_legs(&self) -> Vec<PredictionLegRef> {
        let mut out = Vec::with_capacity(self.visible_legs.len() + self.detail_visible_legs.len());
        for leg in &self.visible_legs {
            if !out.contains(leg) {
                out.push(leg.clone());
            }
        }
        for leg in &self.detail_visible_legs {
            if !out.contains(leg) {
                out.push(leg.clone());
            }
        }
        out
    }

    pub fn missing_legs(
        &self,
        legs: &[PredictionLegRef],
        range: PredictionRange,
    ) -> Vec<PredictionLegRef> {
        let mut out = Vec::with_capacity(legs.len());
        for leg in legs {
            if self.get(leg, range).is_none() && !out.contains(leg) {
                out.push(leg.clone());
            }
        }
        out
    }

    pub fn all_legs(&self) -> &[PredictionLeg] {
        &self.all_legs
    }

    pub fn leg_label(&self, leg: &PredictionLegRef) -> Option<&str> {
        self.leg_labels.get(leg).map(SmolStr::as_str)
    }

    pub fn market_label(&self, leg: &PredictionLegRef) -> Option<&str> {
        self.market_labels.get(leg).map(SmolStr::as_str)
    }

    pub fn display_series_label(&self, leg: &PredictionLegRef, prefer_leg_label: bool) -> SmolStr {
        if prefer_leg_label {
            if let Some(lbl) = self.leg_label(leg)
                && !lbl.is_empty()
            {
                return SmolStr::new(lbl);
            }
        } else if let Some(lbl) = self.market_label(leg)
            && !lbl.is_empty()
        {
            return SmolStr::new(lbl);
        }
        self.leg_label(leg)
            .filter(|s| !s.is_empty())
            .map(SmolStr::new)
            .unwrap_or_else(|| leg.leg_id.clone())
    }

    pub fn ingest_snapshot(
        &mut self,
        range: PredictionRange,
        requested_legs: &[PredictionLegRef],
        series_list: &[PredictionSeries],
    ) -> bool {
        let mut changed = false;
        for series in series_list {
            let buf = self.buffers.entry((series.leg.clone(), range)).or_default();
            buf.replace_from_series(series);
            changed = true;
        }
        for leg in requested_legs {
            if series_list.iter().any(|s| &s.leg == leg) {
                continue;
            }
            let buf = self.buffers.entry((leg.clone(), range)).or_default();
            buf.clear();
            changed = true;
        }
        if changed {
            self.version = self.version.wrapping_add(1);
        }
        changed
    }

    pub fn ingest_live(
        &mut self,
        active_range: PredictionRange,
        series_list: &[PredictionSeries],
    ) -> bool {
        let mut changed = false;
        for series in series_list {
            let has_finite_point = series
                .points
                .iter()
                .any(|pt| pt.probability.to_f64().is_some_and(f64::is_finite));
            if !has_finite_point && series.candles.is_empty() {
                continue;
            }
            let buf = self
                .buffers
                .entry((series.leg.clone(), active_range))
                .or_default();
            for pt in &series.points {
                if let Some(p) = pt.probability.to_f64()
                    && p.is_finite()
                {
                    changed |= buf.upsert_point(pt.timestamp.as_i64(), p as f32);
                }
            }
            for &candle in &series.candles {
                changed |= buf.upsert_candle(candle);
            }
        }
        if changed {
            self.version = self.version.wrapping_add(1);
        }
        changed
    }

    pub fn get(&self, leg: &PredictionLegRef, range: PredictionRange) -> Option<&SeriesBuffer> {
        self.buffers.get(&(leg.clone(), range))
    }

    pub fn visible_time_bounds(&self, range: PredictionRange) -> Option<(i64, i64)> {
        self.time_bounds_for(&self.visible_legs, range)
    }

    pub fn detail_time_bounds(&self, range: PredictionRange) -> Option<(i64, i64)> {
        self.time_bounds_for(&self.detail_visible_legs, range)
    }

    fn time_bounds_for(
        &self,
        legs: &[PredictionLegRef],
        range: PredictionRange,
    ) -> Option<(i64, i64)> {
        let mut min_ts = i64::MAX;
        let mut max_ts = i64::MIN;
        let mut any = false;
        for leg in legs {
            if let Some(buf) = self.get(leg, range)
                && let Some((lo, hi)) = buf.bounds_ms()
            {
                min_ts = min_ts.min(lo);
                max_ts = max_ts.max(hi);
                any = true;
            }
        }
        any.then_some((min_ts, max_ts))
    }

    pub const fn version(&self) -> u64 {
        self.version
    }
}

fn assign_slot_colors(
    slot_owners: &mut [Option<PredictionLegRef>; MAX_VISIBLE_SERIES],
    color_slots: &mut AHashMap<PredictionLegRef, u8>,
    next_visible: &[PredictionLegRef],
) {
    for owner_slot in slot_owners.iter_mut() {
        if let Some(ref owner) = *owner_slot
            && !next_visible.contains(owner)
            && let Some(removed) = owner_slot.take()
        {
            color_slots.remove(&removed);
        }
    }

    for leg in next_visible {
        if let Some(&slot) = color_slots.get(leg)
            && usize::from(slot) < MAX_VISIBLE_SERIES
        {
            slot_owners[usize::from(slot)] = Some(leg.clone());
            continue;
        }
        if let Some(free_slot) = slot_owners.iter().position(Option::is_none) {
            slot_owners[free_slot] = Some(leg.clone());
            color_slots.insert(leg.clone(), free_slot as u8);
        }
    }
}

pub fn primary_leg_of_market(market: &PredictionMarket) -> Option<PredictionLegRef> {
    if let Some(default_ref) = &market.default_leg
        && market.legs.iter().any(|l| &l.leg == default_ref)
    {
        return Some(default_ref.clone());
    }
    market.legs.first().map(|l| l.leg.clone())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupedBookLevel {
    pub price: Decimal,
    pub price_f64: f64,
    pub qty: Decimal,
    pub qty_f64: f64,
    pub cum_qty: Decimal,
    pub cum_qty_f64: f64,
    pub cum_notional: Decimal,
    pub cum_notional_f64: f64,
    pub depth_ratio: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BookHoverSummary {
    pub vwap: f64,
    pub cum_qty: f64,
    pub cum_notional: f64,
    pub slippage_pp: Option<f64>,
    pub levels: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupedBookSnapshot {
    pub asks: Vec<GroupedBookLevel>,
    pub bids: Vec<GroupedBookLevel>,
    pub ask_prices: Vec<f64>,
    pub ask_cum_notional: Vec<f64>,
    pub ask_cum_qty: Vec<f64>,
    pub bid_prices: Vec<f64>,
    pub bid_cum_notional: Vec<f64>,
    pub bid_cum_qty: Vec<f64>,
    pub best_bid: Option<Decimal>,
    pub best_ask: Option<Decimal>,
    pub mid: Option<f64>,
    pub spread: Option<f64>,
    pub last_trade_price: Option<f64>,
    pub headline: Option<HeadlinePrice>,
    pub slippage: SlippageGauge,
    pub bid_ratio: f32,
    pub ask_ratio: f32,
    pub tick_size: Decimal,
    pub step: Decimal,
    pub last_timestamp_ms: i64,
    pub is_empty: bool,
    pub version: u64,
}

impl Default for GroupedBookSnapshot {
    fn default() -> Self {
        Self {
            asks: Vec::new(),
            bids: Vec::new(),
            ask_prices: Vec::new(),
            ask_cum_notional: Vec::new(),
            ask_cum_qty: Vec::new(),
            bid_prices: Vec::new(),
            bid_cum_notional: Vec::new(),
            bid_cum_qty: Vec::new(),
            best_bid: None,
            best_ask: None,
            mid: None,
            spread: None,
            last_trade_price: None,
            headline: None,
            slippage: SlippageGauge::default(),
            bid_ratio: 0.5,
            ask_ratio: 0.5,
            tick_size: Decimal::new(1, 2),
            step: Decimal::new(1, 2),
            last_timestamp_ms: 0,
            is_empty: true,
            version: 0,
        }
    }
}

impl GroupedBookSnapshot {
    pub fn window_cutoffs(&self, window_rows: usize) -> (Option<Decimal>, Option<Decimal>) {
        let ask_cutoff = (window_rows > 0 && self.asks.len() >= window_rows)
            .then(|| self.asks.last().map(|l| l.price))
            .flatten();
        let bid_cutoff = (window_rows > 0 && self.bids.len() >= window_rows)
            .then(|| self.bids.last().map(|l| l.price))
            .flatten();
        (ask_cutoff, bid_cutoff)
    }

    pub fn hover_summary(&self, is_ask: bool, row_idx: usize) -> Option<BookHoverSummary> {
        let side = if is_ask { &self.asks } else { &self.bids };
        if side.is_empty() {
            return None;
        }
        let idx = row_idx.min(side.len() - 1);
        let lvl = side[idx];
        let vwap = if lvl.cum_qty_f64 > 1e-12 {
            lvl.cum_notional_f64 / lvl.cum_qty_f64
        } else {
            lvl.price_f64
        };
        let slippage_pp = self.mid.map(|m| {
            if is_ask {
                (vwap - m) * 100.0
            } else {
                (m - vwap) * 100.0
            }
        });
        Some(BookHoverSummary {
            vwap,
            cum_qty: lvl.cum_qty_f64,
            cum_notional: lvl.cum_notional_f64,
            slippage_pp,
            levels: idx + 1,
        })
    }
}

#[derive(Clone, Debug)]
pub struct PredictionBookEngine {
    asks: BTreeMap<Decimal, (Decimal, f64, f64)>,
    bids: BTreeMap<Decimal, (Decimal, f64, f64)>,
    tick_size: Decimal,
    tick_size_f64: Option<f64>,
    has_tick_size: bool,
    last_trade_price: Option<Decimal>,
    last_trade_f64: Option<f64>,
    last_timestamp_ms: Option<i64>,
    last_levels_timestamp_ms: Option<i64>,
    version: u64,
    asks_pq: Vec<BookPriceQty>,
    bids_pq: Vec<BookPriceQty>,
}

impl Default for PredictionBookEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PredictionBookEngine {
    pub fn new() -> Self {
        Self {
            asks: BTreeMap::new(),
            bids: BTreeMap::new(),
            tick_size: Decimal::new(1, 2),
            tick_size_f64: Some(0.01),
            has_tick_size: false,
            last_trade_price: None,
            last_trade_f64: None,
            last_timestamp_ms: None,
            last_levels_timestamp_ms: None,
            version: 0,
            asks_pq: Vec::new(),
            bids_pq: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.asks.clear();
        self.bids.clear();
        self.tick_size = Decimal::new(1, 2);
        self.tick_size_f64 = Some(0.01);
        self.has_tick_size = false;
        self.last_trade_price = None;
        self.last_trade_f64 = None;
        self.last_timestamp_ms = None;
        self.last_levels_timestamp_ms = None;
        self.version = self.version.wrapping_add(1);
    }

    pub fn is_empty(&self) -> bool {
        self.asks.is_empty() && self.bids.is_empty()
    }

    pub const fn tick_size(&self) -> Decimal {
        self.tick_size
    }

    pub const fn last_timestamp_ms(&self) -> Option<i64> {
        self.last_timestamp_ms
    }

    pub const fn last_levels_timestamp_ms(&self) -> Option<i64> {
        self.last_levels_timestamp_ms
    }

    pub const fn last_trade_price(&self) -> Option<Decimal> {
        self.last_trade_price
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    pub fn best_ask(&self) -> Option<Decimal> {
        self.asks.keys().next().copied()
    }

    pub fn best_bid(&self) -> Option<Decimal> {
        self.bids.keys().next_back().copied()
    }

    pub fn grouping_step(&self, grouping_mult: u32) -> Decimal {
        let mult = PredictionMarketTabConfig::normalize_grouping_mult(grouping_mult);
        let tick = if self.tick_size > Decimal::ZERO {
            self.tick_size.normalize()
        } else {
            Decimal::new(1, 2)
        };
        tick.saturating_mul(Decimal::from(mult)).normalize()
    }

    pub fn apply_snapshot(&mut self, snapshot: &PredictionOrderBook) -> bool {
        let ts = snapshot.timestamp.as_i64();
        if let Some(prev) = self.last_levels_timestamp_ms
            && ts < prev
        {
            return false;
        }
        let preserve_newer_meta = self.last_timestamp_ms.is_some_and(|prev| prev > ts);
        self.asks.clear();
        self.bids.clear();
        apply_levels(&mut self.asks, &snapshot.asks);
        apply_levels(&mut self.bids, &snapshot.bids);
        trim_asks(&mut self.asks);
        trim_bids(&mut self.bids);
        if (!preserve_newer_meta || !self.has_tick_size) && snapshot.tick_size > Decimal::ZERO {
            self.tick_size = snapshot.tick_size.normalize();
            self.tick_size_f64 = self.tick_size.to_f64();
            self.has_tick_size = true;
        }
        if (!preserve_newer_meta || self.last_trade_price.is_none())
            && snapshot.last_trade_price.is_some()
        {
            self.last_trade_price = snapshot.last_trade_price;
            self.last_trade_f64 = snapshot.last_trade_price.and_then(|d| d.to_f64());
        }
        self.last_levels_timestamp_ms = Some(ts);
        self.last_timestamp_ms = Some(self.last_timestamp_ms.map_or(ts, |prev| prev.max(ts)));
        self.version = self.version.wrapping_add(1);
        true
    }

    pub fn apply_update(&mut self, update: &PredictionOrderBookUpdate) -> bool {
        let (ts, is_levels) = match update {
            PredictionOrderBookUpdate::Replace { timestamp, .. }
            | PredictionOrderBookUpdate::Levels { timestamp, .. } => (timestamp.as_i64(), true),
            PredictionOrderBookUpdate::TickSize { timestamp, .. }
            | PredictionOrderBookUpdate::LastTrade { timestamp, .. } => (timestamp.as_i64(), false),
        };
        let guard_ts = if is_levels {
            self.last_levels_timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        if let Some(prev) = guard_ts
            && ts < prev
        {
            return false;
        }
        match update {
            PredictionOrderBookUpdate::Replace { bids, asks, .. } => {
                self.asks.clear();
                self.bids.clear();
                apply_levels(&mut self.asks, asks);
                apply_levels(&mut self.bids, bids);
                trim_asks(&mut self.asks);
                trim_bids(&mut self.bids);
                self.last_levels_timestamp_ms = Some(ts);
            }
            PredictionOrderBookUpdate::Levels { bids, asks, .. } => {
                apply_levels(&mut self.asks, asks);
                apply_levels(&mut self.bids, bids);
                trim_asks(&mut self.asks);
                trim_bids(&mut self.bids);
                if !self.is_empty() || self.last_levels_timestamp_ms.is_some() {
                    self.last_levels_timestamp_ms = Some(ts);
                }
            }
            PredictionOrderBookUpdate::TickSize { tick_size, .. } => {
                if *tick_size > Decimal::ZERO {
                    self.tick_size = tick_size.normalize();
                    self.tick_size_f64 = self.tick_size.to_f64();
                    self.has_tick_size = true;
                }
            }
            PredictionOrderBookUpdate::LastTrade { price, .. } => {
                self.last_trade_price = Some(*price);
                self.last_trade_f64 = price.to_f64();
            }
        }
        self.last_timestamp_ms = Some(self.last_timestamp_ms.map_or(ts, |prev| prev.max(ts)));
        self.version = self.version.wrapping_add(1);
        true
    }

    pub fn update_affects_window(
        &self,
        update: &PredictionOrderBookUpdate,
        ask_cutoff: Option<Decimal>,
        bid_cutoff: Option<Decimal>,
    ) -> bool {
        match update {
            PredictionOrderBookUpdate::Replace { .. }
            | PredictionOrderBookUpdate::TickSize { .. }
            | PredictionOrderBookUpdate::LastTrade { .. } => true,
            PredictionOrderBookUpdate::Levels { bids, asks, .. } => {
                let ask_hit = !asks.is_empty()
                    && match ask_cutoff {
                        Some(cutoff) => asks.iter().any(|l| l.price <= cutoff),
                        None => true,
                    };
                if ask_hit {
                    return true;
                }
                !bids.is_empty()
                    && match bid_cutoff {
                        Some(cutoff) => bids.iter().any(|l| l.price >= cutoff),
                        None => true,
                    }
            }
        }
    }

    pub fn group_into(
        &mut self,
        grouping_mult: u32,
        window_rows: usize,
        fallback_prob: Option<f64>,
        out: &mut GroupedBookSnapshot,
    ) {
        let step = self.grouping_step(grouping_mult);
        let unit_power10_step = step.mantissa() == 1 && step.is_sign_positive();

        let mut ask_out = GroupedSideOutputs {
            levels: &mut out.asks,
            prices: &mut out.ask_prices,
            cum_notional: &mut out.ask_cum_notional,
            cum_qty: &mut out.ask_cum_qty,
        };
        let ask_max = group_side_into(
            self.asks.iter().map(|(&p, &(q, pf, qf))| (p, q, pf, qf)),
            step,
            unit_power10_step,
            window_rows,
            true,
            &mut ask_out,
        );
        let mut bid_out = GroupedSideOutputs {
            levels: &mut out.bids,
            prices: &mut out.bid_prices,
            cum_notional: &mut out.bid_cum_notional,
            cum_qty: &mut out.bid_cum_qty,
        };
        let bid_max = group_side_into(
            self.bids
                .iter()
                .rev()
                .map(|(&p, &(q, pf, qf))| (p, q, pf, qf)),
            step,
            unit_power10_step,
            window_rows,
            false,
            &mut bid_out,
        );

        let (best_bid, best_bid_f) = match self.bids.iter().next_back() {
            Some((&p, &(_, pf, _))) => (Some(p), pf.is_finite().then_some(pf)),
            None => (None, None),
        };
        let (best_ask, best_ask_f) = match self.asks.iter().next() {
            Some((&p, &(_, pf, _))) => (Some(p), pf.is_finite().then_some(pf)),
            None => (None, None),
        };
        let last_trade_f = self.last_trade_f64;
        let tick_f = self.tick_size_f64;

        let (mid, spread) = match (best_bid_f, best_ask_f) {
            (Some(b), Some(a)) if b.is_finite() && a.is_finite() && a >= b => {
                (Some((b + a) * 0.5), Some(a - b))
            }
            _ => (None, None),
        };

        self.asks_pq.clear();
        if self.asks_pq.capacity() < self.asks.len() {
            self.asks_pq
                .reserve(self.asks.len() - self.asks_pq.capacity());
        }
        for &(_, pf, qf) in self.asks.values() {
            if pf.is_finite() && qf.is_finite() {
                self.asks_pq.push(BookPriceQty { price: pf, qty: qf });
            }
        }

        self.bids_pq.clear();
        if self.bids_pq.capacity() < self.bids.len() {
            self.bids_pq
                .reserve(self.bids.len() - self.bids_pq.capacity());
        }
        for &(_, pf, qf) in self.bids.values().rev() {
            if pf.is_finite() && qf.is_finite() {
                self.bids_pq.push(BookPriceQty { price: pf, qty: qf });
            }
        }

        let slippage = compute_slippage_chips(
            &self.asks_pq,
            &self.bids_pq,
            mid,
            DEFAULT_SLIPPAGE_SIZES_USD,
        );
        let headline =
            compute_headline_price(best_bid_f, best_ask_f, last_trade_f, fallback_prob, tick_f);

        let total_depth = ask_max + bid_max;
        let (bid_ratio, ask_ratio) = if !(total_depth.is_finite() && total_depth > 0.0) {
            (0.5, 0.5)
        } else {
            let b = clamp_f64(bid_max / total_depth, 0.0, 1.0) as f32;
            (b, clamp_f32(1.0 - b, 0.0, 1.0))
        };

        out.best_bid = best_bid;
        out.best_ask = best_ask;
        out.mid = mid;
        out.spread = spread;
        out.last_trade_price = last_trade_f;
        out.headline = headline;
        out.slippage = slippage;
        out.bid_ratio = bid_ratio;
        out.ask_ratio = ask_ratio;
        out.tick_size = self.tick_size;
        out.step = step;
        out.last_timestamp_ms = self.last_timestamp_ms.unwrap_or(0);
        out.is_empty = out.asks.is_empty() && out.bids.is_empty();
        out.version = out.version.wrapping_add(1);
    }
}

fn apply_levels(side: &mut BTreeMap<Decimal, (Decimal, f64, f64)>, levels: &[OrderBookLevel]) {
    for level in levels {
        if level.quantity <= Decimal::ZERO {
            side.remove(&level.price);
        } else {
            let pf = level.price.to_f64().unwrap_or(f64::NAN);
            let qf = level.quantity.to_f64().unwrap_or(f64::NAN);
            side.insert(level.price, (level.quantity, pf, qf));
        }
    }
}

fn trim_asks(asks: &mut BTreeMap<Decimal, (Decimal, f64, f64)>) {
    while asks.len() > MAX_BOOK_LEVELS_PER_SIDE {
        asks.pop_last();
    }
}

fn trim_bids(bids: &mut BTreeMap<Decimal, (Decimal, f64, f64)>) {
    while bids.len() > MAX_BOOK_LEVELS_PER_SIDE {
        bids.pop_first();
    }
}

struct GroupedSideOutputs<'a> {
    levels: &'a mut Vec<GroupedBookLevel>,
    prices: &'a mut Vec<f64>,
    cum_notional: &'a mut Vec<f64>,
    cum_qty: &'a mut Vec<f64>,
}

impl GroupedSideOutputs<'_> {
    fn clear_and_reserve(&mut self, window_rows: usize) {
        self.levels.clear();
        self.prices.clear();
        self.cum_notional.clear();
        self.cum_qty.clear();
        if self.levels.capacity() < window_rows {
            self.levels.reserve(window_rows - self.levels.capacity());
        }
        if self.prices.capacity() < window_rows {
            self.prices.reserve(window_rows - self.prices.capacity());
        }
        if self.cum_notional.capacity() < window_rows {
            self.cum_notional
                .reserve(window_rows - self.cum_notional.capacity());
        }
        if self.cum_qty.capacity() < window_rows {
            self.cum_qty.reserve(window_rows - self.cum_qty.capacity());
        }
    }

    fn push(&mut self, level: GroupedBookLevel) {
        self.prices.push(level.price_f64);
        self.cum_notional.push(level.cum_notional_f64);
        self.cum_qty.push(level.cum_qty_f64);
        self.levels.push(level);
    }
}

fn group_side_into(
    iter: impl Iterator<Item = (Decimal, Decimal, f64, f64)>,
    step: Decimal,
    unit_power10_step: bool,
    window_rows: usize,
    ceil: bool,
    out: &mut GroupedSideOutputs<'_>,
) -> f64 {
    out.clear_and_reserve(window_rows);
    if window_rows == 0 {
        return 0.0;
    }

    let step_scale = step.scale();
    let mut cur: Option<(Decimal, f64, Decimal, f64)> = None;
    let mut cum_qty = Decimal::ZERO;
    let mut cum_notional = Decimal::ZERO;
    let mut cum_qty_f = 0.0f64;
    let mut cum_notional_f = 0.0f64;

    for (price, qty, price_f, qty_f) in iter {
        let (bucket, bucket_f) = if unit_power10_step && price.scale() <= step_scale {
            (price, price_f)
        } else {
            let b = if ceil {
                decimal_ceil_to_tick(price, step).unwrap_or(price)
            } else {
                decimal_floor_to_tick(price, step).unwrap_or(price)
            };
            let bf = if b == price {
                price_f
            } else {
                b.to_f64().unwrap_or(0.0)
            };
            (b, bf)
        };
        match cur {
            Some((bp, _, ref mut bq, ref mut bqf)) if bp == bucket => {
                *bq = bq.saturating_add(qty);
                *bqf += qty_f;
            }
            Some((bp, bpf, bq, bqf)) => {
                cum_qty = cum_qty.saturating_add(bq);
                cum_notional = cum_notional.saturating_add(bp.saturating_mul(bq));
                cum_qty_f += bqf;
                cum_notional_f += bpf * bqf;
                out.push(GroupedBookLevel {
                    price: bp,
                    price_f64: bpf,
                    qty: bq,
                    qty_f64: bqf,
                    cum_qty,
                    cum_qty_f64: cum_qty_f,
                    cum_notional,
                    cum_notional_f64: cum_notional_f,
                    depth_ratio: 0.0,
                });
                if out.levels.len() >= window_rows {
                    cur = None;
                    break;
                }
                cur = Some((bucket, bucket_f, qty, qty_f));
            }
            None => {
                cur = Some((bucket, bucket_f, qty, qty_f));
            }
        }
    }

    if let Some((bp, bpf, bq, bqf)) = cur
        && out.levels.len() < window_rows
    {
        cum_qty = cum_qty.saturating_add(bq);
        cum_notional = cum_notional.saturating_add(bp.saturating_mul(bq));
        cum_qty_f += bqf;
        cum_notional_f += bpf * bqf;
        out.push(GroupedBookLevel {
            price: bp,
            price_f64: bpf,
            qty: bq,
            qty_f64: bqf,
            cum_qty,
            cum_qty_f64: cum_qty_f,
            cum_notional,
            cum_notional_f64: cum_notional_f,
            depth_ratio: 0.0,
        });
    }

    let max_notional = cum_notional_f;
    if max_notional.is_finite() && max_notional > 0.0 {
        let inv = 1.0 / max_notional;
        for lvl in out.levels.iter_mut() {
            lvl.depth_ratio = clamp_f64(lvl.cum_notional_f64 * inv, 0.0, 1.0) as f32;
        }
    }
    max_notional
}

#[derive(Clone, Debug, PartialEq)]
pub struct TradeRow {
    pub trade_id: SmolStr,
    pub price: f64,
    pub size: f64,
    pub notional: f64,
    pub side: TradeSide,
    pub timestamp_ms: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IngestTradesOutcome {
    pub added_count: usize,
    pub whale_triggered: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TradeTapeRing {
    rows: VecDeque<TradeRow>,
    seen_ids: AHashSet<SmolStr>,
    buy_notional_sum: f64,
    sell_notional_sum: f64,
    filtered_indices: Vec<usize>,
    filter_min_notional: f64,
    version: u64,
}

impl TradeTapeRing {
    pub fn new() -> Self {
        Self {
            rows: VecDeque::with_capacity(TRADE_TAPE_CAPACITY),
            seen_ids: AHashSet::with_capacity(TRADE_TAPE_CAPACITY),
            buy_notional_sum: 0.0,
            sell_notional_sum: 0.0,
            filtered_indices: Vec::with_capacity(TRADE_TAPE_CAPACITY),
            filter_min_notional: 0.0,
            version: 0,
        }
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.seen_ids.clear();
        self.buy_notional_sum = 0.0;
        self.sell_notional_sum = 0.0;
        self.filtered_indices.clear();
        self.version = self.version.wrapping_add(1);
    }

    pub fn ingest_batch(
        &mut self,
        trades: &[PredictionTrade],
        whale_threshold: f64,
        is_live: bool,
    ) -> IngestTradesOutcome {
        if trades.is_empty() {
            return IngestTradesOutcome::default();
        }
        let valid_whale = if whale_threshold.is_finite() && whale_threshold > 0.0 {
            whale_threshold
        } else {
            f64::INFINITY
        };

        let already_sorted = trades.windows(2).all(|w| w[0].timestamp <= w[1].timestamp);
        let mut sorted_order: Vec<usize> = Vec::new();
        if !already_sorted {
            sorted_order.extend(0..trades.len());
            sorted_order.sort_by_key(|&i| trades[i].timestamp.as_i64());
        }

        let mut outcome = IngestTradesOutcome::default();
        let mut ingest_one = |trade: &PredictionTrade| {
            if !self.seen_ids.insert(trade.trade_id.clone()) {
                return;
            }
            let price = trade.price.to_f64().unwrap_or(0.0);
            let size = trade.size.to_f64().unwrap_or(0.0);
            let notional = trade
                .notional
                .to_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or_else(|| (price * size).max(0.0));
            if !(price.is_finite() && size.is_finite() && notional.is_finite()) {
                self.seen_ids.remove(&trade.trade_id);
                return;
            }

            if self.rows.len() >= TRADE_TAPE_CAPACITY
                && let Some(evicted) = self.rows.pop_back()
            {
                self.seen_ids.remove(&evicted.trade_id);
                match evicted.side {
                    TradeSide::Buy => {
                        self.buy_notional_sum = (self.buy_notional_sum - evicted.notional).max(0.0);
                    }
                    TradeSide::Sell => {
                        self.sell_notional_sum =
                            (self.sell_notional_sum - evicted.notional).max(0.0);
                    }
                }
            }

            match trade.side {
                TradeSide::Buy => self.buy_notional_sum += notional,
                TradeSide::Sell => self.sell_notional_sum += notional,
            }
            if is_live && notional >= valid_whale {
                outcome.whale_triggered = true;
            }

            self.rows.push_front(TradeRow {
                trade_id: trade.trade_id.clone(),
                price,
                size,
                notional,
                side: trade.side,
                timestamp_ms: trade.timestamp.as_i64(),
            });
            outcome.added_count += 1;
        };

        if already_sorted {
            for trade in trades {
                ingest_one(trade);
            }
        } else {
            for &idx in &sorted_order {
                ingest_one(&trades[idx]);
            }
        }

        if outcome.added_count > 0 {
            self.rebuild_filtered_indices();
            self.version = self.version.wrapping_add(1);
        }
        outcome
    }

    pub fn set_min_notional(&mut self, min_notional: f64) {
        let next = if min_notional.is_finite() && min_notional > 0.0 {
            min_notional
        } else {
            0.0
        };
        if (next - self.filter_min_notional).abs() <= f64::EPSILON {
            return;
        }
        self.filter_min_notional = next;
        self.rebuild_filtered_indices();
        self.version = self.version.wrapping_add(1);
    }

    pub fn rows(&self) -> &VecDeque<TradeRow> {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn filtered_indices(&self) -> &[usize] {
        &self.filtered_indices
    }

    pub fn filtered_row(&self, visible_idx: usize) -> Option<&TradeRow> {
        let raw_idx = *self.filtered_indices.get(visible_idx)?;
        self.rows.get(raw_idx)
    }

    pub const fn buy_notional_sum(&self) -> f64 {
        self.buy_notional_sum
    }

    pub const fn sell_notional_sum(&self) -> f64 {
        self.sell_notional_sum
    }

    pub fn buy_flow_ratio(&self) -> f32 {
        let total = self.buy_notional_sum + self.sell_notional_sum;
        if !(total.is_finite() && total > 0.0) {
            0.5
        } else {
            clamp_f64(self.buy_notional_sum / total, 0.0, 1.0) as f32
        }
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    fn rebuild_filtered_indices(&mut self) {
        let min_n = self.filter_min_notional;
        if min_n <= 0.0 {
            let n = self.rows.len();
            if self.filtered_indices.len() == n
                && self.filtered_indices.last().copied() == n.checked_sub(1)
                && (n == 0 || self.filtered_indices[0] == 0)
            {
                return;
            }
            self.filtered_indices.clear();
            self.filtered_indices.extend(0..n);
            return;
        }
        self.filtered_indices.clear();
        for (idx, row) in self.rows.iter().enumerate() {
            if row.notional >= min_n {
                self.filtered_indices.push(idx);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TranslationCache {
    locale: Option<Locale>,
    entries: AHashMap<SmolStr, SmolStr>,
    version: u64,
}

impl TranslationCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    pub fn get(&self, locale: Locale, key: &str) -> Option<&str> {
        if self.locale != Some(locale) {
            return None;
        }
        self.entries.get(key).map(SmolStr::as_str)
    }

    pub fn insert_batch(&mut self, locale: Locale, items: Vec<(SmolStr, SmolStr)>) {
        if self.locale != Some(locale) {
            self.entries.clear();
            self.locale = Some(locale);
        }
        for (k, v) in items {
            self.entries.insert(k, v);
        }
        self.version = self.version.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.locale = None;
        self.entries.clear();
        self.version = self.version.wrapping_add(1);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct PredictionMarketWarm {
    pub event_detail: Option<PredictionEventDetail>,
    pub series: SeriesStore,
    pub viewport: ChartViewport,
    pub detail_viewport: ChartViewport,
    pub detail_inline_prefs: DetailInlinePrefs,
    pub translations: TranslationCache,
    pub scanner: ScannerStore,
    pub book_snapshot: GroupedBookSnapshot,
    pub trades: TradeTapeRing,
}
