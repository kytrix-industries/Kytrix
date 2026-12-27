use std::collections::{BTreeMap, VecDeque};

use ahash::{AHashMap, AHashSet};
use data_core::decimal::Decimal;
use market_model::{
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionEventDetail, PredictionLegRef, PredictionMarketRef, PredictionMarketStatus,
        PredictionOrderBook, PredictionOrderBookUpdate, PredictionSeries, PredictionTrade,
    },
};
use rust_decimal::prelude::ToPrimitive;
use smol_str::SmolStr;

use crate::{
    config::{
        DepthYAxisUnit, MAX_CHART_CURVES, OutcomeSortField, OutcomeSortSpec, snap_book_grouping,
    },
    math::{
        BookLevelF64, DepthCurvePoint, OverroundSummary, compute_depth_cumulative,
        compute_overround,
    },
};

pub const MAX_TRADE_RING: usize = 500;
const MAX_SEEN_IDS: usize = MAX_TRADE_RING * 2;
pub const MAX_CURVE_POINTS: usize = 8_192;
const CURVE_PRUNE_SLOP: usize = 512;
pub const DEPTH_BAR_REST_OPACITY: f32 = 0.32;
pub const DEPTH_BAR_FLASH_PEAK_OPACITY: f32 = 1.0;
pub const DEPTH_FLASH_DURATION_S: f64 = 0.34;
pub const DEPTH_FLASH_COOLDOWN_S: f64 = 0.50;
const MAX_TRACKED_GATES: usize = 256;

pub fn decimal_to_f64(d: Decimal) -> f64 {
    d.to_f64().unwrap_or(0.0)
}

#[derive(Clone, Debug, PartialEq)]
pub struct CurveSeries {
    pub leg: PredictionLegRef,
    pub label: SmolStr,
    pub color_idx: u8,
    pub timestamps: Vec<i64>,
    pub probs: Vec<f64>,
    pub last_prob: Option<f64>,
    pub change_24h: Option<f64>,
}

impl CurveSeries {
    pub fn upsert_points(&mut self, incoming: &[(i64, f64)]) -> bool {
        if incoming.is_empty() {
            return false;
        }
        let mut changed = false;
        let is_sorted_tail = self
            .timestamps
            .last()
            .is_none_or(|&last| incoming.iter().all(|&(t, _)| t >= last));

        if is_sorted_tail {
            for &(ts, raw_p) in incoming {
                if !raw_p.is_finite() {
                    continue;
                }
                let p = raw_p.clamp(0.0, 1.0);
                if let Some(&last_ts) = self.timestamps.last()
                    && last_ts == ts
                {
                    if let Some(last_p) = self.probs.last_mut()
                        && (*last_p - p).abs() > 1e-9
                    {
                        *last_p = p;
                        changed = true;
                    }
                    continue;
                }
                self.timestamps.push(ts);
                self.probs.push(p);
                changed = true;
            }
        } else {
            for &(ts, raw_p) in incoming {
                if !raw_p.is_finite() {
                    continue;
                }
                let p = raw_p.clamp(0.0, 1.0);
                let pos = self.timestamps.partition_point(|&existing| existing < ts);
                if pos < self.timestamps.len() && self.timestamps[pos] == ts {
                    if (self.probs[pos] - p).abs() > 1e-9 {
                        self.probs[pos] = p;
                        changed = true;
                    }
                } else {
                    self.timestamps.insert(pos, ts);
                    self.probs.insert(pos, p);
                    changed = true;
                }
            }
        }

        if self.timestamps.len() > MAX_CURVE_POINTS + CURVE_PRUNE_SLOP {
            let excess = self.timestamps.len() - MAX_CURVE_POINTS;
            self.timestamps.drain(..excess);
            self.probs.drain(..excess);
            changed = true;
        }

        if changed {
            self.recompute_stats();
        }
        changed
    }

    fn recompute_stats(&mut self) {
        self.last_prob = self.probs.last().copied();
        if let (Some(&last_t), Some(&last_p)) = (self.timestamps.last(), self.probs.last()) {
            let cutoff = last_t.saturating_sub(86_400_000);
            let idx = self.timestamps.partition_point(|&t| t < cutoff);
            let ref_idx = idx.min(self.probs.len().saturating_sub(1));
            self.change_24h = Some(last_p - self.probs[ref_idx]);
        } else {
            self.change_24h = None;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SeriesStore {
    pub curves: Vec<CurveSeries>,
    by_market: AHashMap<SmolStr, Vec<(SmolStr, usize)>>,
    scratch_points: Vec<(i64, f64)>,
}

impl SeriesStore {
    pub fn clear(&mut self) {
        self.curves.clear();
        self.by_market.clear();
    }

    pub fn get(&self, market_id: &str, leg_id: &str) -> Option<&CurveSeries> {
        let legs = self.by_market.get(market_id)?;
        let (_, idx) = legs.iter().find(|(l, _)| l.as_str() == leg_id)?;
        self.curves.get(*idx)
    }

    fn find_curve_idx(&self, market_id: &str, leg_id: &str) -> Option<usize> {
        let legs = self.by_market.get(market_id)?;
        legs.iter()
            .find(|(l, _)| l.as_str() == leg_id)
            .map(|(_, idx)| *idx)
    }

    pub fn prune_unreferenced(&mut self, keep_legs: &[PredictionLegRef]) -> bool {
        if self.curves.len() <= MAX_CHART_CURVES * 2 {
            return false;
        }
        let before = self.curves.len();
        self.curves.retain(|c| keep_legs.contains(&c.leg));
        if self.curves.len() == before {
            return false;
        }
        self.by_market.clear();
        for (idx, curve) in self.curves.iter().enumerate() {
            self.by_market
                .entry(curve.leg.market.market_id.clone())
                .or_default()
                .push((curve.leg.leg_id.clone(), idx));
        }
        true
    }

    pub fn ingest_series(
        &mut self,
        series_list: &[PredictionSeries],
        labels: &[(SmolStr, SmolStr, SmolStr)],
    ) -> bool {
        self.ingest_series_with_lookup(series_list, |market_id, leg_id| {
            labels
                .iter()
                .find(|(m, l, _)| m.as_str() == market_id && l.as_str() == leg_id)
                .map(|(_, _, name)| name.clone())
        })
    }

    pub fn ingest_series_with_lookup<F>(
        &mut self,
        series_list: &[PredictionSeries],
        mut label_lookup: F,
    ) -> bool
    where
        F: FnMut(&str, &str) -> Option<SmolStr>,
    {
        let mut any_changed = false;
        for series in series_list {
            let market_id = series.leg.market.market_id.as_str();
            let leg_id = series.leg.leg_id.as_str();
            self.scratch_points.clear();
            self.scratch_points.reserve(series.points.len());
            for pt in &series.points {
                let p = decimal_to_f64(pt.probability);
                if p.is_finite() {
                    self.scratch_points
                        .push((pt.timestamp.as_i64(), p.clamp(0.0, 1.0)));
                }
            }
            self.scratch_points.sort_unstable_by_key(|&(t, _)| t);

            let idx = if let Some(existing) = self.find_curve_idx(market_id, leg_id) {
                existing
            } else {
                let color_idx = (self.curves.len() % MAX_CHART_CURVES) as u8;
                let label =
                    label_lookup(market_id, leg_id).unwrap_or_else(|| series.leg.leg_id.clone());
                let idx = self.curves.len();
                self.curves.push(CurveSeries {
                    leg: series.leg.clone(),
                    label,
                    color_idx,
                    timestamps: Vec::with_capacity(self.scratch_points.len()),
                    probs: Vec::with_capacity(self.scratch_points.len()),
                    last_prob: None,
                    change_24h: None,
                });
                self.by_market
                    .entry(series.leg.market.market_id.clone())
                    .or_default()
                    .push((series.leg.leg_id.clone(), idx));
                any_changed = true;
                idx
            };

            if self.curves[idx].upsert_points(&self.scratch_points) {
                any_changed = true;
            }
        }
        any_changed
    }

    pub fn x_bounds(&self, visible_indices: &[usize]) -> Option<(i64, i64)> {
        let mut min_x = i64::MAX;
        let mut max_x = i64::MIN;
        let mut found = false;
        for &idx in visible_indices {
            if let Some(curve) = self.curves.get(idx)
                && let (Some(&first), Some(&last)) =
                    (curve.timestamps.first(), curve.timestamps.last())
            {
                min_x = min_x.min(first);
                max_x = max_x.max(last);
                found = true;
            }
        }
        found.then_some((min_x, max_x.max(min_x + 1)))
    }

    pub fn y_bounds(
        &self,
        visible_indices: &[usize],
        x_min: i64,
        x_max: i64,
    ) -> Option<(f64, f64)> {
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut found = false;
        for &idx in visible_indices {
            let Some(curve) = self.curves.get(idx) else {
                continue;
            };
            let len = curve.timestamps.len().min(curve.probs.len());
            if len == 0 {
                continue;
            }
            let start = curve.timestamps[..len]
                .partition_point(|&t| t < x_min)
                .saturating_sub(1);
            let end = (curve.timestamps[..len].partition_point(|&t| t <= x_max) + 1).min(len);
            for &p in &curve.probs[start..end] {
                if p.is_finite() {
                    min_y = min_y.min(p);
                    max_y = max_y.max(p);
                    found = true;
                }
            }
        }
        found.then_some((min_y, max_y))
    }

    pub fn nearest_sample(&self, curve_idx: usize, ts: i64) -> Option<(i64, f64)> {
        let curve = self.curves.get(curve_idx)?;
        let len = curve.timestamps.len().min(curve.probs.len());
        if len == 0 {
            return None;
        }
        let pos = curve.timestamps[..len].partition_point(|&t| t < ts);
        if pos == 0 {
            return Some((curve.timestamps[0], curve.probs[0]));
        }
        if pos >= len {
            return Some((curve.timestamps[len - 1], curve.probs[len - 1]));
        }
        let d_left = (ts - curve.timestamps[pos - 1]).abs();
        let d_right = (curve.timestamps[pos] - ts).abs();
        let best = if d_left <= d_right { pos - 1 } else { pos };
        Some((curve.timestamps[best], curve.probs[best]))
    }

    pub fn sample_at_or_before(&self, curve_idx: usize, ts: i64) -> Option<(i64, f64)> {
        let curve = self.curves.get(curve_idx)?;
        let len = curve.timestamps.len().min(curve.probs.len());
        if len == 0 {
            return None;
        }
        let pos = curve.timestamps[..len].partition_point(|&t| t <= ts);
        let idx = pos.saturating_sub(1);
        Some((curve.timestamps[idx], curve.probs[idx]))
    }

    pub fn window_interval_change(&self, curve_idx: usize, x_min: i64, x_max: i64) -> Option<f64> {
        let curve = self.curves.get(curve_idx)?;
        let len = curve.timestamps.len().min(curve.probs.len());
        if len == 0 {
            return None;
        }
        let start = curve.timestamps[..len]
            .partition_point(|&t| t < x_min)
            .min(len.saturating_sub(1));
        let end = curve.timestamps[..len]
            .partition_point(|&t| t <= x_max)
            .saturating_sub(1)
            .min(len.saturating_sub(1));
        Some(curve.probs[end] - curve.probs[start])
    }

    pub fn color_idx_for_market(&self, market_id: &str) -> Option<u8> {
        let (_, idx) = self.by_market.get(market_id)?.first()?;
        self.curves.get(*idx).map(|c| c.color_idx)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupedBookRow {
    pub bucket_key: i32,
    pub price: f64,
    pub size: f64,
    pub total: f64,
    pub notional: f64,
}

#[derive(Clone, Debug, Default)]
pub struct PredictionBookEngine {
    pub leg: Option<PredictionLegRef>,
    pub tick_size: f64,
    pub last_trade_price: Option<f64>,
    pub timestamp_ms: i64,
    pub raw_bids: BTreeMap<i32, f64>,
    pub raw_asks: BTreeMap<i32, f64>,
    pub bids: Vec<GroupedBookRow>,
    pub asks: Vec<GroupedBookRow>,
    pub bid_levels_f64: Vec<BookLevelF64>,
    pub ask_levels_f64: Vec<BookLevelF64>,
    pub depth_bids: Vec<DepthCurvePoint>,
    pub depth_asks: Vec<DepthCurvePoint>,
    pub best_bid: Option<f64>,
    pub best_ask: Option<f64>,
    pub mid_price: Option<f64>,
    pub spread: Option<f64>,
    pub imbalance: f64,
    pub max_total_shares: f64,
    pub has_snapshot: bool,
    pub revision: u64,
    depth_dirty: bool,
    depth_unit_computed: DepthYAxisUnit,
}

impl PredictionBookEngine {
    pub fn clear(&mut self) {
        self.leg = None;
        self.tick_size = 0.001;
        self.last_trade_price = None;
        self.timestamp_ms = 0;
        self.raw_bids.clear();
        self.raw_asks.clear();
        self.bids.clear();
        self.asks.clear();
        self.bid_levels_f64.clear();
        self.ask_levels_f64.clear();
        self.depth_bids.clear();
        self.depth_asks.clear();
        self.best_bid = None;
        self.best_ask = None;
        self.mid_price = None;
        self.spread = None;
        self.imbalance = 0.0;
        self.max_total_shares = 0.0;
        self.has_snapshot = false;
        self.revision = self.revision.wrapping_add(1);
        self.depth_dirty = true;
        self.depth_unit_computed = DepthYAxisUnit::Shares;
    }

    pub fn price_to_bps(price: f64) -> i32 {
        (price.clamp(0.0, 1.0) * 10_000.0).round() as i32
    }

    pub fn apply_snapshot(
        &mut self,
        book: &PredictionOrderBook,
        grouping_bps: u16,
        depth_unit: DepthYAxisUnit,
    ) {
        self.apply_snapshot_with_depth(book, grouping_bps, depth_unit, true);
    }

    pub fn apply_snapshot_with_depth(
        &mut self,
        book: &PredictionOrderBook,
        grouping_bps: u16,
        depth_unit: DepthYAxisUnit,
        compute_depth: bool,
    ) {
        self.leg = Some(book.leg.clone());
        let ts = decimal_to_f64(book.tick_size);
        if ts.is_finite() && ts > 0.0 {
            self.tick_size = ts;
        }
        self.last_trade_price = book.last_trade_price.map(decimal_to_f64);
        self.timestamp_ms = book.timestamp.as_i64();
        self.raw_bids.clear();
        self.raw_asks.clear();
        for lvl in &book.bids {
            Self::insert_raw_level(&mut self.raw_bids, lvl);
        }
        for lvl in &book.asks {
            Self::insert_raw_level(&mut self.raw_asks, lvl);
        }
        self.has_snapshot = true;
        self.reconcile_with_depth(grouping_bps, depth_unit, compute_depth);
    }

    pub fn apply_updates(
        &mut self,
        updates: &[PredictionOrderBookUpdate],
        grouping_bps: u16,
        depth_unit: DepthYAxisUnit,
    ) -> bool {
        self.apply_updates_with_depth(updates, grouping_bps, depth_unit, true)
    }

    pub fn apply_updates_with_depth(
        &mut self,
        updates: &[PredictionOrderBookUpdate],
        grouping_bps: u16,
        depth_unit: DepthYAxisUnit,
        compute_depth: bool,
    ) -> bool {
        if updates.is_empty() {
            return false;
        }
        for update in updates {
            match update {
                PredictionOrderBookUpdate::Replace {
                    bids,
                    asks,
                    timestamp,
                } => {
                    self.raw_bids.clear();
                    self.raw_asks.clear();
                    for lvl in bids {
                        Self::insert_raw_level(&mut self.raw_bids, lvl);
                    }
                    for lvl in asks {
                        Self::insert_raw_level(&mut self.raw_asks, lvl);
                    }
                    self.timestamp_ms = timestamp.as_i64();
                    self.has_snapshot = true;
                }
                PredictionOrderBookUpdate::Levels {
                    bids,
                    asks,
                    timestamp,
                } => {
                    for lvl in bids {
                        Self::apply_raw_delta(&mut self.raw_bids, lvl);
                    }
                    for lvl in asks {
                        Self::apply_raw_delta(&mut self.raw_asks, lvl);
                    }
                    self.timestamp_ms = timestamp.as_i64();
                }
                PredictionOrderBookUpdate::TickSize {
                    tick_size,
                    timestamp,
                } => {
                    let ts = decimal_to_f64(*tick_size);
                    if ts.is_finite() && ts > 0.0 {
                        self.tick_size = ts;
                    }
                    self.timestamp_ms = timestamp.as_i64();
                }
                PredictionOrderBookUpdate::LastTrade { price, timestamp } => {
                    let p = decimal_to_f64(*price);
                    if p.is_finite() {
                        self.last_trade_price = Some(p);
                    }
                    self.timestamp_ms = timestamp.as_i64();
                }
            }
        }
        self.reconcile_with_depth(grouping_bps, depth_unit, compute_depth);
        true
    }

    fn insert_raw_level(map: &mut BTreeMap<i32, f64>, lvl: &OrderBookLevel) {
        let p = decimal_to_f64(lvl.price);
        let q = decimal_to_f64(lvl.quantity);
        if p.is_finite() && q.is_finite() && q > 0.0 {
            let key = Self::price_to_bps(p);
            let entry = map.entry(key).or_insert(0.0);
            *entry += q;
        }
    }

    fn apply_raw_delta(map: &mut BTreeMap<i32, f64>, lvl: &OrderBookLevel) {
        let p = decimal_to_f64(lvl.price);
        let q = decimal_to_f64(lvl.quantity);
        if !p.is_finite() || !q.is_finite() {
            return;
        }
        let key = Self::price_to_bps(p);
        if q <= 0.0 {
            map.remove(&key);
        } else {
            map.insert(key, q);
        }
    }

    pub fn reconcile(&mut self, grouping_bps: u16, depth_unit: DepthYAxisUnit) {
        self.reconcile_with_depth(grouping_bps, depth_unit, true);
    }

    pub fn reconcile_with_depth(
        &mut self,
        grouping_bps: u16,
        depth_unit: DepthYAxisUnit,
        compute_depth: bool,
    ) {
        let step = i32::from(snap_book_grouping(grouping_bps)) * 10;

        self.bids.clear();
        self.bid_levels_f64.clear();
        let mut cum_bid_shares = 0.0;
        let mut cum_bid_notional = 0.0;
        let mut cur_bucket: Option<(i32, f64)> = None;

        for (&bps, &size) in self.raw_bids.iter().rev() {
            if size <= 0.0 {
                continue;
            }
            let raw_price = f64::from(bps) / 10_000.0;
            self.bid_levels_f64.push(BookLevelF64 {
                price: raw_price,
                size,
            });
            let bucket = (bps / step) * step;
            match &mut cur_bucket {
                Some((b_key, b_size)) if *b_key == bucket => {
                    *b_size += size;
                }
                Some((b_key, b_size)) => {
                    let price = f64::from(*b_key) / 10_000.0;
                    cum_bid_shares += *b_size;
                    cum_bid_notional += *b_size * price;
                    self.bids.push(GroupedBookRow {
                        bucket_key: *b_key,
                        price,
                        size: *b_size,
                        total: cum_bid_shares,
                        notional: cum_bid_notional,
                    });
                    cur_bucket = Some((bucket, size));
                }
                None => {
                    cur_bucket = Some((bucket, size));
                }
            }
        }
        if let Some((b_key, b_size)) = cur_bucket {
            let price = f64::from(b_key) / 10_000.0;
            cum_bid_shares += b_size;
            cum_bid_notional += b_size * price;
            self.bids.push(GroupedBookRow {
                bucket_key: b_key,
                price,
                size: b_size,
                total: cum_bid_shares,
                notional: cum_bid_notional,
            });
        }

        self.asks.clear();
        self.ask_levels_f64.clear();
        let mut cum_ask_shares = 0.0;
        let mut cum_ask_notional = 0.0;
        let mut cur_ask_bucket: Option<(i32, f64)> = None;

        for (&bps, &size) in &self.raw_asks {
            if size <= 0.0 {
                continue;
            }
            let raw_price = f64::from(bps) / 10_000.0;
            self.ask_levels_f64.push(BookLevelF64 {
                price: raw_price,
                size,
            });
            let bucket = ((bps + step - 1) / step) * step;
            match &mut cur_ask_bucket {
                Some((b_key, b_size)) if *b_key == bucket => {
                    *b_size += size;
                }
                Some((b_key, b_size)) => {
                    let price = f64::from(*b_key) / 10_000.0;
                    cum_ask_shares += *b_size;
                    cum_ask_notional += *b_size * price;
                    self.asks.push(GroupedBookRow {
                        bucket_key: *b_key,
                        price,
                        size: *b_size,
                        total: cum_ask_shares,
                        notional: cum_ask_notional,
                    });
                    cur_ask_bucket = Some((bucket, size));
                }
                None => {
                    cur_ask_bucket = Some((bucket, size));
                }
            }
        }
        if let Some((b_key, b_size)) = cur_ask_bucket {
            let price = f64::from(b_key) / 10_000.0;
            cum_ask_shares += b_size;
            cum_ask_notional += b_size * price;
            self.asks.push(GroupedBookRow {
                bucket_key: b_key,
                price,
                size: b_size,
                total: cum_ask_shares,
                notional: cum_ask_notional,
            });
        }

        self.best_bid = self
            .raw_bids
            .keys()
            .next_back()
            .map(|&k| f64::from(k) / 10_000.0);
        self.best_ask = self
            .raw_asks
            .keys()
            .next()
            .map(|&k| f64::from(k) / 10_000.0);
        self.mid_price = match (self.best_bid, self.best_ask) {
            (Some(b), Some(a)) => Some((b + a) * 0.5),
            (Some(b), None) => Some(b),
            (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        self.spread = match (self.best_bid, self.best_ask) {
            (Some(b), Some(a)) => Some((a - b).max(0.0)),
            _ => None,
        };

        let denom = cum_bid_shares + cum_ask_shares;
        self.imbalance = if denom > 0.0 {
            ((cum_bid_shares - cum_ask_shares) / denom).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        self.max_total_shares = cum_bid_shares.max(cum_ask_shares);
        self.revision = self.revision.wrapping_add(1);

        if compute_depth {
            compute_depth_cumulative(&self.bid_levels_f64, depth_unit, &mut self.depth_bids);
            compute_depth_cumulative(&self.ask_levels_f64, depth_unit, &mut self.depth_asks);
            self.depth_dirty = false;
            self.depth_unit_computed = depth_unit;
        } else {
            self.depth_dirty = true;
        }
    }

    pub fn ensure_depth(&mut self, depth_unit: DepthYAxisUnit) {
        if self.depth_dirty || self.depth_unit_computed != depth_unit {
            compute_depth_cumulative(&self.bid_levels_f64, depth_unit, &mut self.depth_bids);
            compute_depth_cumulative(&self.ask_levels_f64, depth_unit, &mut self.depth_asks);
            self.depth_dirty = false;
            self.depth_unit_computed = depth_unit;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveDepthFlash {
    pub seq: u64,
    pub from_opacity: f32,
    pub remaining_s: f32,
}

#[derive(Clone, Copy, Debug)]
struct FlashGate {
    seq: u64,
    start_s: f64,
    active_until_s: f64,
    cooldown_until_s: f64,
}

impl FlashGate {
    fn opacity_at(self, now_s: f64) -> f32 {
        let elapsed = (now_s - self.start_s).max(0.0);
        let t = (elapsed / DEPTH_FLASH_DURATION_S).clamp(0.0, 1.0) as f32;
        let eased = 1.0 - (1.0 - t).powi(3);
        DEPTH_BAR_FLASH_PEAK_OPACITY
            + (DEPTH_BAR_REST_OPACITY - DEPTH_BAR_FLASH_PEAK_OPACITY) * eased
    }
}

#[derive(Default)]
struct SideFlash {
    prev_sizes: AHashMap<i32, f64>,
    gates: AHashMap<i32, FlashGate>,
    next_seq: u64,
}

impl SideFlash {
    fn reconcile(&mut self, rows: &[GroupedBookRow], now_s: f64, allow_flash: bool) {
        self.gates.retain(|_, g| now_s <= g.cooldown_until_s);
        for row in rows {
            let prev = self.prev_sizes.get(&row.bucket_key).copied().unwrap_or(0.0);
            if allow_flash && (row.size - prev).abs() > 1e-6 {
                let in_cooldown = self
                    .gates
                    .get(&row.bucket_key)
                    .is_some_and(|g| now_s < g.cooldown_until_s);
                if !in_cooldown && self.gates.len() < MAX_TRACKED_GATES {
                    self.next_seq = self.next_seq.wrapping_add(1).max(1);
                    self.gates.insert(
                        row.bucket_key,
                        FlashGate {
                            seq: self.next_seq,
                            start_s: now_s,
                            active_until_s: now_s + DEPTH_FLASH_DURATION_S,
                            cooldown_until_s: now_s + DEPTH_FLASH_COOLDOWN_S,
                        },
                    );
                }
            }
        }
        self.prev_sizes.clear();
        for row in rows {
            self.prev_sizes.insert(row.bucket_key, row.size);
        }
    }

    fn opacity_for(&self, bucket_key: i32, now_s: f64) -> f32 {
        if let Some(gate) = self.gates.get(&bucket_key)
            && now_s <= gate.active_until_s
        {
            return gate.opacity_at(now_s);
        }
        DEPTH_BAR_REST_OPACITY
    }

    fn active_flash_for(&self, bucket_key: i32, now_s: f64) -> Option<ActiveDepthFlash> {
        let gate = self.gates.get(&bucket_key)?;
        let remaining_s = (gate.active_until_s - now_s) as f32;
        if !(remaining_s.is_finite() && remaining_s > 0.005) {
            return None;
        }
        Some(ActiveDepthFlash {
            seq: gate.seq,
            from_opacity: gate.opacity_at(now_s),
            remaining_s,
        })
    }

    fn has_active(&self, now_s: f64) -> bool {
        self.gates.values().any(|g| now_s <= g.active_until_s)
    }

    fn clear(&mut self) {
        self.prev_sizes.clear();
        self.gates.clear();
    }
}

#[derive(Default)]
pub struct DepthFlashTracker {
    bids: SideFlash,
    asks: SideFlash,
}

impl DepthFlashTracker {
    pub fn clear(&mut self) {
        self.bids.clear();
        self.asks.clear();
    }

    pub fn reconcile(
        &mut self,
        bids: &[GroupedBookRow],
        asks: &[GroupedBookRow],
        now_s: f64,
        allow_flash: bool,
    ) {
        self.bids.reconcile(bids, now_s, allow_flash);
        self.asks.reconcile(asks, now_s, allow_flash);
    }

    pub fn bid_opacity(&self, bucket_key: i32, now_s: f64) -> f32 {
        self.bids.opacity_for(bucket_key, now_s)
    }

    pub fn ask_opacity(&self, bucket_key: i32, now_s: f64) -> f32 {
        self.asks.opacity_for(bucket_key, now_s)
    }

    pub fn bid_active_flash(&self, bucket_key: i32, now_s: f64) -> Option<ActiveDepthFlash> {
        self.bids.active_flash_for(bucket_key, now_s)
    }

    pub fn ask_active_flash(&self, bucket_key: i32, now_s: f64) -> Option<ActiveDepthFlash> {
        self.asks.active_flash_for(bucket_key, now_s)
    }

    pub fn has_active_animations(&self, now_s: f64) -> bool {
        self.bids.has_active(now_s) || self.asks.has_active(now_s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TradeRow {
    pub trade_id: SmolStr,
    pub leg_id: SmolStr,
    pub price: f64,
    pub size: f64,
    pub notional: f64,
    pub side: TradeSide,
    pub timestamp_ms: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TradeIngestReport {
    pub inserted: usize,
    pub has_whale: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TradeTapeStore {
    pub rows: VecDeque<TradeRow>,
    seen_ids: AHashSet<SmolStr>,
    seen_order: VecDeque<SmolStr>,
    pub buy_notional_total: f64,
    pub sell_notional_total: f64,
    pub version: u64,
}

impl TradeTapeStore {
    pub fn clear(&mut self) {
        self.rows.clear();
        self.seen_ids.clear();
        self.seen_order.clear();
        self.buy_notional_total = 0.0;
        self.sell_notional_total = 0.0;
        self.version = self.version.wrapping_add(1);
    }

    pub fn ingest_trades(
        &mut self,
        trades: &[PredictionTrade],
        whale_threshold: f64,
    ) -> TradeIngestReport {
        let mut report = TradeIngestReport::default();
        for trade in trades {
            if !trade.trade_id.is_empty() && !self.seen_ids.insert(trade.trade_id.clone()) {
                continue;
            }
            if !trade.trade_id.is_empty() {
                self.seen_order.push_back(trade.trade_id.clone());
                while self.seen_order.len() > MAX_SEEN_IDS {
                    if let Some(old_id) = self.seen_order.pop_front() {
                        self.seen_ids.remove(&old_id);
                    }
                }
            }

            let price = decimal_to_f64(trade.price).clamp(0.0, 1.0);
            let size = decimal_to_f64(trade.size).max(0.0);
            let notional = {
                let n = decimal_to_f64(trade.notional);
                if n.is_finite() && n > 0.0 {
                    n
                } else {
                    price * size
                }
            };
            if !price.is_finite() || !size.is_finite() || !notional.is_finite() {
                continue;
            }

            if notional >= whale_threshold {
                report.has_whale = true;
            }
            match trade.side {
                TradeSide::Buy => self.buy_notional_total += notional,
                TradeSide::Sell => self.sell_notional_total += notional,
            }

            self.rows.push_front(TradeRow {
                trade_id: trade.trade_id.clone(),
                leg_id: trade.leg.leg_id.clone(),
                price,
                size,
                notional,
                side: trade.side,
                timestamp_ms: trade.timestamp.as_i64(),
            });

            while self.rows.len() > MAX_TRADE_RING {
                if let Some(evicted) = self.rows.pop_back() {
                    match evicted.side {
                        TradeSide::Buy => {
                            self.buy_notional_total =
                                (self.buy_notional_total - evicted.notional).max(0.0);
                        }
                        TradeSide::Sell => {
                            self.sell_notional_total =
                                (self.sell_notional_total - evicted.notional).max(0.0);
                        }
                    }
                }
            }
            report.inserted += 1;
        }
        if report.inserted > 0 {
            self.version = self.version.wrapping_add(1);
        }
        report
    }

    pub fn buy_ratio(&self) -> f32 {
        let total = self.buy_notional_total + self.sell_notional_total;
        if total <= 0.0 {
            return 0.5;
        }
        (self.buy_notional_total / total).clamp(0.0, 1.0) as f32
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutcomeRow {
    pub market_id: SmolStr,
    pub market_ref: PredictionMarketRef,
    pub yes_leg_id: SmolStr,
    pub yes_leg: PredictionLegRef,
    pub no_leg_id: Option<SmolStr>,
    pub no_leg: Option<PredictionLegRef>,
    pub label: SmolStr,
    pub group_key: SmolStr,
    pub group_label: SmolStr,
    pub status: PredictionMarketStatus,
    pub open: bool,
    pub prob: Option<f64>,
    pub no_prob: Option<f64>,
    pub change_24h: Option<f64>,
    pub volume_24h: Option<f64>,
    pub volume_total: Option<f64>,
    pub liquidity: Option<f64>,
    pub condition_id: Option<SmolStr>,
    pub resolved_outcome: Option<SmolStr>,
}

#[derive(Clone, Debug, Default)]
pub struct OutcomesIndex {
    pub rows: Vec<OutcomeRow>,
    by_market_id: AHashMap<SmolStr, usize>,
    cached_groups: Vec<(SmolStr, SmolStr)>,
    pub version: u64,
}

impl OutcomesIndex {
    pub fn clear(&mut self) {
        self.rows.clear();
        self.by_market_id.clear();
        self.cached_groups.clear();
        self.version = self.version.wrapping_add(1);
    }

    pub fn rebuild_from_event(&mut self, event: &PredictionEventDetail) {
        self.clear();
        for market in &event.markets {
            let yes_leg = market
                .default_leg
                .as_ref()
                .and_then(|def| market.legs.iter().find(|l| &l.leg == def))
                .or_else(|| market.legs.first());
            let Some(yes) = yes_leg else {
                continue;
            };
            let no = market.legs.iter().find(|l| l.leg != yes.leg);

            let prob = yes.probability.map(decimal_to_f64);
            let no_prob = no
                .and_then(|l| l.probability.map(decimal_to_f64))
                .or_else(|| prob.map(|p| (1.0 - p).clamp(0.0, 1.0)));

            let idx = self.rows.len();
            self.by_market_id
                .insert(market.market.market_id.clone(), idx);
            if !market.group_key.is_empty()
                && !self
                    .cached_groups
                    .iter()
                    .any(|(k, _)| k == &market.group_key)
            {
                let lbl = if market.group_label.is_empty() {
                    market.group_key.clone()
                } else {
                    market.group_label.clone()
                };
                self.cached_groups.push((market.group_key.clone(), lbl));
            }
            self.rows.push(OutcomeRow {
                market_id: market.market.market_id.clone(),
                market_ref: market.market.clone(),
                yes_leg_id: yes.leg.leg_id.clone(),
                yes_leg: yes.leg.clone(),
                no_leg_id: no.map(|l| l.leg.leg_id.clone()),
                no_leg: no.map(|l| l.leg.clone()),
                label: market.label.clone(),
                group_key: market.group_key.clone(),
                group_label: market.group_label.clone(),
                status: market.status,
                open: market.is_open(),
                prob,
                no_prob,
                change_24h: None,
                volume_24h: market.volume_24h.map(decimal_to_f64),
                volume_total: market.volume.map(decimal_to_f64),
                liquidity: market.liquidity.map(decimal_to_f64),
                condition_id: market.condition_id.clone(),
                resolved_outcome: market.resolved_outcome.clone(),
            });
        }
        self.version = self.version.wrapping_add(1);
    }

    pub fn sync_from_series(&mut self, series: &SeriesStore) {
        let mut changed = false;
        for row in &mut self.rows {
            if let Some(curve) = series.get(row.market_id.as_str(), row.yes_leg_id.as_str()) {
                if let Some(last) = curve.last_prob
                    && row.prob.map(f64::to_bits) != Some(last.to_bits())
                {
                    row.prob = Some(last);
                    changed = true;
                }
                if curve.change_24h.is_some()
                    && row.change_24h.map(f64::to_bits) != curve.change_24h.map(f64::to_bits)
                {
                    row.change_24h = curve.change_24h;
                    changed = true;
                }
            }
            if let Some(no_leg_id) = row.no_leg_id.as_ref()
                && let Some(curve) = series.get(row.market_id.as_str(), no_leg_id.as_str())
                && let Some(last) = curve.last_prob
                && row.no_prob.map(f64::to_bits) != Some(last.to_bits())
            {
                row.no_prob = Some(last);
                changed = true;
            }
        }
        if changed {
            self.version = self.version.wrapping_add(1);
        }
    }

    pub fn get(&self, market_id: &str) -> Option<&OutcomeRow> {
        let idx = self.by_market_id.get(market_id)?;
        self.rows.get(*idx)
    }

    pub fn sorted_indices(&self, sort: OutcomeSortSpec, out: &mut Vec<usize>) {
        out.clear();
        out.extend(0..self.rows.len());
        out.sort_by(|&a, &b| {
            let ra = &self.rows[a];
            let rb = &self.rows[b];
            let ord = match sort.field {
                OutcomeSortField::Probability => {
                    ra.prob.unwrap_or(-1.0).total_cmp(&rb.prob.unwrap_or(-1.0))
                }
                OutcomeSortField::Change24h => ra
                    .change_24h
                    .unwrap_or(f64::NEG_INFINITY)
                    .total_cmp(&rb.change_24h.unwrap_or(f64::NEG_INFINITY)),
                OutcomeSortField::Volume24h => ra
                    .volume_24h
                    .unwrap_or(-1.0)
                    .total_cmp(&rb.volume_24h.unwrap_or(-1.0)),
                OutcomeSortField::VolumeTotal => ra
                    .volume_total
                    .unwrap_or(-1.0)
                    .total_cmp(&rb.volume_total.unwrap_or(-1.0)),
                OutcomeSortField::Liquidity => ra
                    .liquidity
                    .unwrap_or(-1.0)
                    .total_cmp(&rb.liquidity.unwrap_or(-1.0)),
                OutcomeSortField::Name => ra.label.cmp(&rb.label),
            };
            if sort.descending { ord.reverse() } else { ord }
        });
    }

    pub fn groups_slice(&self) -> &[(SmolStr, SmolStr)] {
        &self.cached_groups
    }

    pub fn groups(&self) -> Vec<(SmolStr, SmolStr)> {
        self.cached_groups.clone()
    }

    pub fn overround(&self, mutually_exclusive: bool) -> Option<OverroundSummary> {
        if self.rows.is_empty() {
            return None;
        }
        let mut open_yes: Vec<f64> = Vec::with_capacity(self.rows.len());
        let mut open_first: Option<&OutcomeRow> = None;
        for row in &self.rows {
            if row.open && row.status == PredictionMarketStatus::Open {
                if open_first.is_none() {
                    open_first = Some(row);
                }
                if let Some(p) = row.prob {
                    open_yes.push(p);
                }
            }
        }
        let binary_yes = open_first.and_then(|r| r.prob);
        let binary_no = open_first.and_then(|r| r.no_prob);
        compute_overround(
            mutually_exclusive && self.rows.len() > 1,
            &open_yes,
            binary_yes,
            binary_no,
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct TranslationCache {
    pub event_id: Option<SmolStr>,
    pub target_lang: SmolStr,
    pub title: Option<String>,
    pub description: Option<String>,
    pub resolution_source: Option<String>,
    pub outcomes: AHashMap<SmolStr, String>,
    pub in_flight: bool,
    pub error: Option<SmolStr>,
}

impl TranslationCache {
    pub fn clear(&mut self) {
        self.event_id = None;
        self.target_lang = SmolStr::new_static("");
        self.title = None;
        self.description = None;
        self.resolution_source = None;
        self.outcomes.clear();
        self.in_flight = false;
        self.error = None;
    }

    pub fn has_content_for(&self, event_id: &str, lang: &str) -> bool {
        self.event_id.as_deref() == Some(event_id)
            && self.target_lang.as_str() == lang
            && self.title.is_some()
    }
}

#[derive(Clone, Debug)]
pub struct PredictionWarm {
    pub event: Option<PredictionEventDetail>,
    pub series: SeriesStore,
    pub book: PredictionBookEngine,
    pub trades: TradeTapeStore,
    pub outcomes: OutcomesIndex,
}
