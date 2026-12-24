use std::cmp::Ordering;

use kytrix_model::domains::{CalendarDate, CnnIndicatorKind};
use market_model::{instrument::ListingKey, market::Candle};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::SmolStr;

use crate::{
    config::SentimentMarket,
    model::{
        CnnIndicatorData, CryptoMarketData, HistoryPoint, MAX_FEAR_AND_GREED_SCORE_BPS,
        SentimentLevel, UsStocksMarketData,
    },
};

pub const CROSS_MARKET_MAX_ALIGN_DAYS: i32 = 4;
pub const PRICE_MAX_ALIGN_DAYS: i32 = 4;
pub const MS_PER_DAY: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryReference {
    pub history_idx: usize,
    pub date: CalendarDate,
    pub score_bps: u16,
    pub level: SentimentLevel,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StreakSummary {
    pub level: SentimentLevel,
    pub days: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarketReferencePoints {
    pub latest: Option<HistoryReference>,
    pub yesterday: Option<HistoryReference>,
    pub last_week: Option<HistoryReference>,
    pub last_month: Option<HistoryReference>,
    pub last_year: Option<HistoryReference>,
    pub yearly_high: Option<HistoryReference>,
    pub yearly_low: Option<HistoryReference>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowStats {
    pub count: usize,
    pub zone_counts: [u32; 5],
    pub mean_bps: Option<u16>,
}

impl WindowStats {
    pub fn zone_ratio(&self, zone_idx: usize) -> f32 {
        if self.count == 0 || zone_idx >= 5 {
            return 0.0;
        }
        self.zone_counts[zone_idx] as f32 / self.count as f32
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowSummary {
    pub start_idx: usize,
    pub end_idx_excl: usize,
    pub stats: WindowStats,
    pub min_point: Option<HistoryReference>,
    pub max_point: Option<HistoryReference>,
    pub percentile_rank: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarketSeriesStore {
    pub market: SentimentMarket,
    pub current_score_bps: u16,
    pub updated_at_ms: i64,
    pub dates: Vec<CalendarDate>,
    pub epoch_days: Vec<i32>,
    pub scores_bps: Vec<u16>,
    pub levels: Vec<SentimentLevel>,
    pub ma7_bps: Vec<Option<u16>>,
    pub ma30_bps: Vec<Option<u16>>,
    pub zone_prefix: Vec<[u32; 5]>,
    pub score_prefix: Vec<u64>,
    pub reference: MarketReferencePoints,
    pub streak: StreakSummary,
}

impl MarketSeriesStore {
    pub fn from_crypto(data: &CryptoMarketData) -> Self {
        Self::build(
            SentimentMarket::Crypto,
            data.current_score_bps,
            data.updated_at_ms,
            &data.history,
        )
    }

    pub fn from_us_stocks(data: &UsStocksMarketData) -> Self {
        Self::build(
            SentimentMarket::UsStocks,
            data.current_score_bps,
            data.updated_at_ms,
            &data.history,
        )
    }

    pub fn build(
        market: SentimentMarket,
        current_score_bps: u16,
        updated_at_ms: i64,
        history: &[HistoryPoint],
    ) -> Self {
        let len = history.len();
        let mut dates = Vec::with_capacity(len);
        let mut epoch_days = Vec::with_capacity(len);
        let mut scores_bps = Vec::with_capacity(len);
        let mut levels = Vec::with_capacity(len);
        let mut ma7_bps = Vec::with_capacity(len);
        let mut ma30_bps = Vec::with_capacity(len);
        let mut zone_prefix = Vec::with_capacity(len + 1);
        let mut score_prefix = Vec::with_capacity(len + 1);

        zone_prefix.push([0; 5]);
        score_prefix.push(0);

        let mut cur_zones = [0_u32; 5];
        let mut cur_score_sum = 0_u64;
        let mut ma7_sum = 0_u32;
        let mut ma30_sum = 0_u32;

        for (i, point) in history.iter().enumerate() {
            let clamped = point.score_bps.min(MAX_FEAR_AND_GREED_SCORE_BPS);
            let day = point.date.to_epoch_days().unwrap_or(0) as i32;
            let level = SentimentLevel::from_score_bps(clamped, market);

            dates.push(point.date);
            epoch_days.push(day);
            scores_bps.push(clamped);
            levels.push(level);

            cur_zones[level.index()] += 1;
            zone_prefix.push(cur_zones);

            cur_score_sum += u64::from(clamped);
            score_prefix.push(cur_score_sum);

            ma7_sum += u32::from(clamped);
            if i >= 7 {
                ma7_sum -= u32::from(scores_bps[i - 7]);
            }
            ma7_bps.push(if i >= 6 {
                Some(((ma7_sum + 3) / 7) as u16)
            } else {
                None
            });

            ma30_sum += u32::from(clamped);
            if i >= 30 {
                ma30_sum -= u32::from(scores_bps[i - 30]);
            }
            ma30_bps.push(if i >= 29 {
                Some(((ma30_sum + 15) / 30) as u16)
            } else {
                None
            });
        }

        let current_clamped = current_score_bps.min(MAX_FEAR_AND_GREED_SCORE_BPS);
        let streak = compute_streak(&levels, current_clamped, market);
        let mut store = Self {
            market,
            current_score_bps: current_clamped,
            updated_at_ms,
            dates,
            epoch_days,
            scores_bps,
            levels,
            ma7_bps,
            ma30_bps,
            zone_prefix,
            score_prefix,
            reference: MarketReferencePoints::default(),
            streak,
        };
        store.reference = store.compute_reference_points();
        store
    }

    pub fn len(&self) -> usize {
        self.scores_bps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.scores_bps.is_empty()
    }

    pub fn current_level(&self) -> SentimentLevel {
        SentimentLevel::from_score_bps(self.current_score_bps, self.market)
    }

    pub fn ref_at(&self, idx: usize) -> Option<HistoryReference> {
        let date = *self.dates.get(idx)?;
        let score_bps = *self.scores_bps.get(idx)?;
        let level = *self.levels.get(idx)?;
        Some(HistoryReference {
            history_idx: idx,
            date,
            score_bps,
            level,
        })
    }

    pub fn find_nearest_by_epoch_day(&self, target_day: i32) -> Option<usize> {
        if self.epoch_days.is_empty() {
            return None;
        }
        let pos = self.epoch_days.partition_point(|&d| d < target_day);
        if pos == 0 {
            return Some(0);
        }
        if pos >= self.epoch_days.len() {
            return Some(self.epoch_days.len() - 1);
        }
        let left_dist = (target_day - self.epoch_days[pos - 1]).abs();
        let right_dist = (self.epoch_days[pos] - target_day).abs();
        if left_dist <= right_dist {
            Some(pos - 1)
        } else {
            Some(pos)
        }
    }

    pub fn find_nearest_within(&self, target_day: i32, max_gap_days: i32) -> Option<usize> {
        let idx = self.find_nearest_by_epoch_day(target_day)?;
        let dist = (self.epoch_days[idx] - target_day).abs();
        if dist <= max_gap_days {
            Some(idx)
        } else {
            None
        }
    }

    pub fn window_stats_o1(&self, start_idx: usize, end_idx_excl: usize) -> WindowStats {
        let len = self.len();
        if len == 0 || start_idx >= len {
            return WindowStats::default();
        }
        let start = start_idx.min(len);
        let end = end_idx_excl.clamp(start, len);
        let count = end - start;
        if count == 0 {
            return WindowStats::default();
        }
        let start_z = self.zone_prefix[start];
        let end_z = self.zone_prefix[end];
        let zone_counts = [
            end_z[0] - start_z[0],
            end_z[1] - start_z[1],
            end_z[2] - start_z[2],
            end_z[3] - start_z[3],
            end_z[4] - start_z[4],
        ];
        let sum = self.score_prefix[end] - self.score_prefix[start];
        let mean = ((sum + (count as u64 / 2)) / count as u64) as u16;
        WindowStats {
            count,
            zone_counts,
            mean_bps: Some(mean),
        }
    }

    pub fn window_summary(
        &self,
        start_idx: usize,
        end_idx_excl: usize,
        reference_score_bps: u16,
    ) -> WindowSummary {
        let len = self.len();
        if len == 0 || start_idx >= len {
            return WindowSummary::default();
        }
        let start = start_idx.min(len);
        let end = end_idx_excl.clamp(start, len);
        let stats = self.window_stats_o1(start, end);
        if stats.count == 0 {
            return WindowSummary {
                start_idx: start,
                end_idx_excl: end,
                stats,
                ..WindowSummary::default()
            };
        }

        let slice = &self.scores_bps[start..end];
        let mut min_idx = start;
        let mut max_idx = start;
        let mut below_count = 0_usize;
        let mut equal_count = 0_usize;

        for (offset, &score) in slice.iter().enumerate() {
            let idx = start + offset;
            if score < self.scores_bps[min_idx] {
                min_idx = idx;
            }
            if score > self.scores_bps[max_idx] {
                max_idx = idx;
            }
            match score.cmp(&reference_score_bps) {
                Ordering::Less => below_count += 1,
                Ordering::Equal => equal_count += 1,
                Ordering::Greater => {}
            }
        }

        let rank_num = (below_count * 2 + equal_count) * 100;
        let rank_den = stats.count * 2;
        let percentile_rank = Some(((rank_num + rank_den / 2) / rank_den).min(100) as u8);

        WindowSummary {
            start_idx: start,
            end_idx_excl: end,
            stats,
            min_point: self.ref_at(min_idx),
            max_point: self.ref_at(max_idx),
            percentile_rank,
        }
    }

    pub fn index_range_for_last_days(&self, days: i32) -> (usize, usize) {
        let len = self.len();
        if len == 0 {
            return (0, 0);
        }
        let latest_day = self.epoch_days[len - 1];
        let cutoff = latest_day - days.max(1);
        let start = self.epoch_days.partition_point(|&d| d < cutoff);
        (start.min(len.saturating_sub(1)), len)
    }

    fn compute_reference_points(&self) -> MarketReferencePoints {
        let len = self.len();
        if len == 0 {
            return MarketReferencePoints::default();
        }
        let latest_idx = len - 1;
        let latest_day = self.epoch_days[latest_idx];
        let latest = self.ref_at(latest_idx);

        let yesterday = if len >= 2 {
            let prev_idx = len - 2;
            if (latest_day - self.epoch_days[prev_idx]).abs() <= 7 {
                self.ref_at(prev_idx)
            } else {
                None
            }
        } else {
            None
        };

        let last_week = self
            .find_nearest_within(latest_day - 7, 4)
            .and_then(|idx| self.ref_at(idx));
        let last_month = self
            .find_nearest_within(latest_day - 30, 5)
            .and_then(|idx| self.ref_at(idx));
        let last_year = self
            .find_nearest_within(latest_day - 365, 7)
            .and_then(|idx| self.ref_at(idx));

        let year_cutoff = latest_day - 365;
        let year_start = self.epoch_days.partition_point(|&d| d < year_cutoff);
        let mut high_idx = year_start;
        let mut low_idx = year_start;
        for idx in (year_start + 1)..len {
            if self.scores_bps[idx] >= self.scores_bps[high_idx] {
                high_idx = idx;
            }
            if self.scores_bps[idx] <= self.scores_bps[low_idx] {
                low_idx = idx;
            }
        }

        let yearly_high = self.ref_at(high_idx);
        let yearly_low = self.ref_at(low_idx);

        MarketReferencePoints {
            latest,
            yesterday,
            last_week,
            last_month,
            last_year,
            yearly_high,
            yearly_low,
        }
    }
}

fn compute_streak(
    levels: &[SentimentLevel],
    current_score_bps: u16,
    market: SentimentMarket,
) -> StreakSummary {
    let current_level = SentimentLevel::from_score_bps(current_score_bps, market);
    if levels.is_empty() {
        return StreakSummary {
            level: current_level,
            days: 0,
        };
    }
    let anchor = *levels.last().unwrap_or(&current_level);
    let mut days = 0_usize;
    for &lvl in levels.iter().rev() {
        if lvl == anchor {
            days += 1;
        } else {
            break;
        }
    }
    StreakSummary {
        level: anchor,
        days,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CnnFactorStore {
    pub kind: CnnIndicatorKind,
    pub current_score_bps: u16,
    pub latest_value: Option<f64>,
    pub latest_reference: Option<f64>,
    pub updated_at_ms: i64,
    pub dates: Vec<CalendarDate>,
    pub epoch_days: Vec<i32>,
    pub values: Vec<f64>,
    pub references: Vec<Option<f64>>,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
}

impl CnnFactorStore {
    pub fn from_data(data: &CnnIndicatorData) -> Self {
        let len = data.history.len();
        let mut dates = Vec::with_capacity(len);
        let mut epoch_days = Vec::with_capacity(len);
        let mut values = Vec::with_capacity(len);
        let mut references = Vec::with_capacity(len);
        let mut min_val = f64::INFINITY;
        let mut max_val = f64::NEG_INFINITY;
        let mut latest_reference = None;

        for point in &data.history {
            if !point.value.is_finite() {
                continue;
            }
            let day = point.date.to_epoch_days().unwrap_or(0) as i32;
            let ref_val = point.reference.filter(|r| r.is_finite());
            dates.push(point.date);
            epoch_days.push(day);
            values.push(point.value);
            references.push(ref_val);
            min_val = min_val.min(point.value);
            max_val = max_val.max(point.value);
            if let Some(r) = ref_val {
                min_val = min_val.min(r);
                max_val = max_val.max(r);
                latest_reference = Some(r);
            }
        }

        let latest_value = data.latest_value.filter(|v| v.is_finite());
        let (min_value, max_value) = if values.is_empty() {
            (None, None)
        } else {
            (Some(min_val), Some(max_val))
        };

        Self {
            kind: data.kind,
            current_score_bps: data.current_score_bps.min(MAX_FEAR_AND_GREED_SCORE_BPS),
            latest_value,
            latest_reference,
            updated_at_ms: data.updated_at_ms,
            dates,
            epoch_days,
            values,
            references,
            min_value,
            max_value,
        }
    }

    pub fn level(&self) -> SentimentLevel {
        SentimentLevel::from_score_bps(self.current_score_bps, SentimentMarket::UsStocks)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn value_bounds(&self) -> Option<(f64, f64)> {
        Some((self.min_value?, self.max_value?))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DualMarketAnalytics {
    pub crypto: Option<MarketSeriesStore>,
    pub us_stocks: Option<MarketSeriesStore>,
    pub cnn_factors: [Option<CnnFactorStore>; 7],
    pub crypto_to_us_idx: Vec<Option<usize>>,
    pub us_to_crypto_idx: Vec<Option<usize>>,
}

impl DualMarketAnalytics {
    pub fn from_stores(
        crypto: Option<MarketSeriesStore>,
        us_stocks: Option<MarketSeriesStore>,
        cnn_factors: [Option<CnnFactorStore>; 7],
    ) -> Self {
        let (crypto_to_us_idx, us_to_crypto_idx) = match (&crypto, &us_stocks) {
            (Some(c), Some(u)) => (
                align_epoch_days(&c.epoch_days, &u.epoch_days, CROSS_MARKET_MAX_ALIGN_DAYS),
                align_epoch_days(&u.epoch_days, &c.epoch_days, CROSS_MARKET_MAX_ALIGN_DAYS),
            ),
            (Some(c), None) => (vec![None; c.len()], Vec::new()),
            (None, Some(u)) => (Vec::new(), vec![None; u.len()]),
            (None, None) => (Vec::new(), Vec::new()),
        };

        Self {
            crypto,
            us_stocks,
            cnn_factors,
            crypto_to_us_idx,
            us_to_crypto_idx,
        }
    }

    pub fn store(&self, market: SentimentMarket) -> Option<&MarketSeriesStore> {
        match market {
            SentimentMarket::Crypto => self.crypto.as_ref(),
            SentimentMarket::UsStocks => self.us_stocks.as_ref(),
        }
    }

    pub fn comparison_store(&self, market: SentimentMarket) -> Option<&MarketSeriesStore> {
        match market {
            SentimentMarket::Crypto => self.us_stocks.as_ref(),
            SentimentMarket::UsStocks => self.crypto.as_ref(),
        }
    }

    pub fn comparison_alignment(&self, market: SentimentMarket) -> &[Option<usize>] {
        match market {
            SentimentMarket::Crypto => &self.crypto_to_us_idx,
            SentimentMarket::UsStocks => &self.us_to_crypto_idx,
        }
    }

    pub fn cnn_factor(&self, kind: CnnIndicatorKind) -> Option<&CnnFactorStore> {
        self.cnn_factors.get(kind.index()).and_then(Option::as_ref)
    }
}

pub fn align_epoch_days(
    primary_days: &[i32],
    secondary_days: &[i32],
    max_gap_days: i32,
) -> Vec<Option<usize>> {
    if primary_days.is_empty() {
        return Vec::new();
    }
    if secondary_days.is_empty() {
        return vec![None; primary_days.len()];
    }

    let mut out = Vec::with_capacity(primary_days.len());
    let mut j = 0_usize;
    let m = secondary_days.len();

    for &target in primary_days {
        while j + 1 < m {
            let cur_dist = (secondary_days[j] - target).abs();
            let next_dist = (secondary_days[j + 1] - target).abs();
            if next_dist < cur_dist || (next_dist == cur_dist && secondary_days[j + 1] <= target) {
                j += 1;
            } else {
                break;
            }
        }
        let dist = (secondary_days[j] - target).abs();
        if dist <= max_gap_days {
            out.push(Some(j));
        } else {
            out.push(None);
        }
    }
    out
}

pub fn merge_sorted_candles(existing: &mut Vec<Candle>, incoming: &[Candle]) -> usize {
    if incoming.is_empty() {
        return 0;
    }
    let before = existing.len();
    existing.extend_from_slice(incoming);
    existing.sort_by_key(|c| c.open_time);
    if existing.len() > 1 {
        let mut write = 0_usize;
        for read in 1..existing.len() {
            if existing[read].open_time == existing[write].open_time {
                existing.swap(write, read);
            } else {
                write += 1;
                if write != read {
                    existing.swap(write, read);
                }
            }
        }
        existing.truncate(write + 1);
    }
    existing.len().saturating_sub(before)
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlignedPriceSeries {
    pub listing: ListingKey,
    pub symbol: SmolStr,
    pub market: SentimentMarket,
    pub closes: Vec<Option<f64>>,
    pub log_closes: Vec<Option<f64>>,
    pub daily_returns_pct: Vec<Option<f64>>,
    pub min_close: Option<f64>,
    pub max_close: Option<f64>,
    pub min_log: Option<f64>,
    pub max_log: Option<f64>,
    pub valid_count: usize,
    pub earliest_candle_day: Option<i32>,
}

impl AlignedPriceSeries {
    pub fn align_candles(
        market: SentimentMarket,
        listing: ListingKey,
        symbol: SmolStr,
        sentiment_epoch_days: &[i32],
        candles: &[Candle],
    ) -> Self {
        let len = sentiment_epoch_days.len();
        if len == 0 || candles.is_empty() {
            return Self {
                listing,
                symbol,
                market,
                closes: vec![None; len],
                log_closes: vec![None; len],
                daily_returns_pct: vec![None; len],
                min_close: None,
                max_close: None,
                min_log: None,
                max_log: None,
                valid_count: 0,
                earliest_candle_day: None,
            };
        }

        let mut daily_points: Vec<(i32, i64, f64)> = Vec::with_capacity(candles.len());
        for candle in candles {
            let Some(close) = candle.close.to_f64() else {
                continue;
            };
            if !close.is_finite() || close <= 0.0 {
                continue;
            }
            let ms = candle.open_time.as_i64();
            let day = ms.div_euclid(MS_PER_DAY) as i32;
            daily_points.push((day, ms, close));
        }

        daily_points.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut candle_days = Vec::with_capacity(daily_points.len());
        let mut candle_closes = Vec::with_capacity(daily_points.len());
        let mut candle_logs = Vec::with_capacity(daily_points.len());
        let mut candle_returns = Vec::with_capacity(daily_points.len());

        for (day, _, close) in daily_points {
            if let Some(&last_day) = candle_days.last()
                && last_day == day
            {
                if let Some(last_close) = candle_closes.last_mut() {
                    *last_close = close;
                }
                if let Some(last_log) = candle_logs.last_mut() {
                    *last_log = close.ln();
                }
                continue;
            }
            candle_days.push(day);
            candle_closes.push(close);
            candle_logs.push(close.ln());
        }

        for i in 0..candle_closes.len() {
            let ret = if i == 0 {
                None
            } else {
                let prev = candle_closes[i - 1];
                if prev > 0.0 {
                    Some(((candle_closes[i] - prev) / prev) * 100.0)
                } else {
                    None
                }
            };
            candle_returns.push(ret);
        }

        let aligned_indices =
            align_epoch_days(sentiment_epoch_days, &candle_days, PRICE_MAX_ALIGN_DAYS);
        let mut closes = Vec::with_capacity(len);
        let mut log_closes = Vec::with_capacity(len);
        let mut daily_returns_pct = Vec::with_capacity(len);
        let mut min_c = f64::INFINITY;
        let mut max_c = f64::NEG_INFINITY;
        let mut min_l = f64::INFINITY;
        let mut max_l = f64::NEG_INFINITY;
        let mut valid_count = 0_usize;

        for idx_opt in aligned_indices {
            if let Some(ci) = idx_opt {
                let c = candle_closes[ci];
                let l = candle_logs[ci];
                let r = candle_returns[ci];
                closes.push(Some(c));
                log_closes.push(Some(l));
                daily_returns_pct.push(r);
                min_c = min_c.min(c);
                max_c = max_c.max(c);
                min_l = min_l.min(l);
                max_l = max_l.max(l);
                valid_count += 1;
            } else {
                closes.push(None);
                log_closes.push(None);
                daily_returns_pct.push(None);
            }
        }

        let (min_close, max_close, min_log, max_log, earliest_candle_day) = if valid_count > 0 {
            (
                Some(min_c),
                Some(max_c),
                Some(min_l),
                Some(max_l),
                candle_days.first().copied(),
            )
        } else {
            (None, None, None, None, None)
        };

        Self {
            listing,
            symbol,
            market,
            closes,
            log_closes,
            daily_returns_pct,
            min_close,
            max_close,
            min_log,
            max_log,
            valid_count,
            earliest_candle_day,
        }
    }

    pub fn price_range_for_window(
        &self,
        start_idx: usize,
        end_idx_excl: usize,
        log_scale: bool,
    ) -> Option<(f64, f64)> {
        let slice = if log_scale {
            &self.log_closes
        } else {
            &self.closes
        };
        let len = slice.len();
        if len == 0 || start_idx >= len {
            return None;
        }
        let end = end_idx_excl.clamp(start_idx, len);
        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;
        let mut any = false;
        for val in slice[start_idx..end].iter().flatten() {
            min_v = min_v.min(*val);
            max_v = max_v.max(*val);
            any = true;
        }
        if any { Some((min_v, max_v)) } else { None }
    }
}
