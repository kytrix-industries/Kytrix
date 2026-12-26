use std::cmp::Ordering;

use smol_str::SmolStr;
use time::Date;

use crate::{
    config::{
        DEFAULT_ISSUERS_COMPARE_COUNT, EtfGranularity, IssuerSortColumn, IssuerSortSpec,
        MAX_COMPARE_FUNDS,
    },
    model::{EtfAssetMatrix, MAX_ETF_TICKERS},
    viewport::VisibleRange,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResampledBar {
    pub start_day: usize,
    pub end_day: usize,
    pub start_date: Date,
    pub end_date: Date,
    pub net_flow: f64,
    pub cum_flow: f64,
    pub ma7: f64,
    pub ma30: f64,
    pub has_any_present: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreakSummary {
    pub days: u32,
    pub cumulative_flow: f64,
    pub direction: i8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowFlowSummary {
    pub total_flow: f64,
    pub avg_flow: f64,
    pub bar_count: usize,
    pub start_day: usize,
    pub end_day: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IssuerContribution {
    pub ticker_idx: Option<u8>,
    pub flow: f64,
    pub color_slot: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BarIssuerBreakdown {
    pub entries: [IssuerContribution; 6],
    pub len: u8,
    pub unreported_count: u32,
}

impl BarIssuerBreakdown {
    pub fn entries(&self) -> &[IssuerContribution] {
        &self.entries[..usize::from(self.len)]
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IssuersCompareSet {
    pub tickers: [Option<u8>; MAX_COMPARE_FUNDS],
    pub len: u8,
    pub mask: u64,
    pub is_default: bool,
}

impl IssuersCompareSet {
    #[inline]
    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn active_tickers(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.tickers[..usize::from(self.len)]
            .iter()
            .enumerate()
            .filter_map(|(slot, opt)| opt.map(|ti| (slot, usize::from(ti))))
    }

    #[inline]
    pub fn slot_of(&self, ticker_idx: usize) -> Option<u8> {
        if ticker_idx >= MAX_ETF_TICKERS || (self.mask & (1u64 << ticker_idx)) == 0 {
            return None;
        }
        let target = ticker_idx as u8;
        for (slot, &entry) in self.tickers[..usize::from(self.len)].iter().enumerate() {
            if entry == Some(target) {
                return Some(slot as u8);
            }
        }
        None
    }
}

pub fn resolve_issuers_compare_set(
    matrix: &EtfAssetMatrix,
    compare_funds: &[SmolStr],
    day_start: usize,
    day_end: usize,
) -> IssuersCompareSet {
    let f = matrix.ticker_count();
    if f == 0 {
        return IssuersCompareSet::default();
    }

    if !compare_funds.is_empty() {
        let mut set = IssuersCompareSet {
            tickers: [None; MAX_COMPARE_FUNDS],
            len: 0,
            mask: 0,
            is_default: false,
        };
        for name in compare_funds {
            if usize::from(set.len) >= MAX_COMPARE_FUNDS {
                break;
            }
            if let Some(ti) = matrix.ticker_index(name.as_str()) {
                let bit = 1u64 << ti;
                if (set.mask & bit) == 0 {
                    set.mask |= bit;
                    set.tickers[usize::from(set.len)] = Some(ti as u8);
                    set.len += 1;
                }
            }
        }
        if set.len > 0 {
            return set;
        }
    }

    let mut ranked = [(0u8, 0.0f64, 0.0f64, 0.0f64); MAX_ETF_TICKERS];
    for (ti, item) in ranked.iter_mut().enumerate().take(f) {
        let period_abs = matrix.ticker_window_flow(ti, day_start, day_end).abs();
        let inception_abs = matrix.ticker_inception_cum(ti).abs();
        let abs_sum = matrix.ticker_abs_flow_sum[ti];
        *item = (ti as u8, period_abs, inception_abs, abs_sum);
    }
    ranked[..f].sort_unstable_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| b.3.total_cmp(&a.3))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut set = IssuersCompareSet {
        tickers: [None; MAX_COMPARE_FUNDS],
        len: 0,
        mask: 0,
        is_default: true,
    };
    for &(ti, _, _, _) in ranked[..f].iter().take(DEFAULT_ISSUERS_COMPARE_COUNT) {
        set.tickers[usize::from(set.len)] = Some(ti);
        set.mask |= 1u64 << ti;
        set.len += 1;
    }
    set
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IssuerLeaderboardRow {
    pub ticker_idx: usize,
    pub color_slot: Option<u8>,
    pub latest_flow: Option<f64>,
    pub period_flow: f64,
    pub inception_cum: f64,
    pub positive_days: u32,
    pub present_days: u32,
    pub win_rate: Option<f64>,
    pub neg_ratio: f32,
    pub pos_ratio: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LedgerColumnSummary {
    pub total: f64,
    pub avg: Option<f64>,
    pub max: Option<f64>,
    pub min: Option<f64>,
    pub count: u32,
    pub max_abs: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LedgerSummaryStats {
    pub total_col: LedgerColumnSummary,
    pub ticker_cols: Vec<LedgerColumnSummary>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfProjection {
    pub selected_mask: u64,
    pub selected_count: usize,
    pub is_all_selected: bool,
    pub granularity: EtfGranularity,
    pub daily_flows: Vec<f64>,
    pub daily_cum: Vec<f64>,
    pub daily_ma7: Vec<f64>,
    pub daily_ma30: Vec<f64>,
    pub bars: Vec<ResampledBar>,
    pub bar_flows_row_major: Vec<f64>,
    pub bar_present_masks: Vec<u64>,
    pub bar_net_prefix: Vec<f64>,
    pub top5: [Option<u8>; 5],
    pub top5_mask: u64,
    pub inception_cum: f64,
    pub latest_flow: Option<f64>,
    pub latest_date: Option<Date>,
    pub streak: StreakSummary,
    pub partial_disclosure: Option<(u32, u32)>,
    pub active_counts: (u32, u32),
}

impl EtfProjection {
    pub fn build(matrix: &EtfAssetMatrix, selected_mask: u64, granularity: EtfGranularity) -> Self {
        let d = matrix.day_count();
        let f = matrix.ticker_count();
        let all_mask = matrix.all_tickers_mask();
        let effective_mask = selected_mask & all_mask;
        let is_all_selected = effective_mask == all_mask;
        let selected_count = effective_mask.count_ones() as usize;

        let mut daily_flows = Vec::with_capacity(d);
        let mut custom_daily_present = Vec::new();
        if is_all_selected {
            daily_flows.extend_from_slice(&matrix.day_totals);
        } else {
            custom_daily_present.resize(d, false);
            for day in 0..d {
                let m = matrix.day_present_masks[day] & effective_mask;
                if m == 0 {
                    daily_flows.push(0.0);
                } else {
                    custom_daily_present[day] = true;
                    let row = &matrix.flows_row_major[day * f..(day + 1) * f];
                    let mut sum = 0.0f64;
                    let mut bits = m;
                    while bits != 0 {
                        let ti = bits.trailing_zeros() as usize;
                        sum += row[ti];
                        bits &= bits - 1;
                    }
                    daily_flows.push(sum);
                }
            }
        }
        let daily_present: &[bool] = if is_all_selected {
            &matrix.day_total_present
        } else {
            &custom_daily_present
        };

        let mut daily_cum = Vec::with_capacity(d);
        let mut running_cum = 0.0f64;
        for &flow in &daily_flows {
            running_cum += flow;
            daily_cum.push(running_cum);
        }

        let daily_ma7 = compute_rolling_ma(&daily_flows, 7);
        let daily_ma30 = compute_rolling_ma(&daily_flows, 30);

        let streak = compute_streak(&daily_flows, daily_present);
        let inception_cum = daily_cum.last().copied().unwrap_or(0.0);
        let latest_date = matrix.dates.last().copied();
        let latest_flow = if d == 0 || !daily_present[d - 1] {
            None
        } else {
            Some(daily_flows[d - 1])
        };

        let (partial_disclosure, active_counts) = if d == 0 {
            (None, (0, 0))
        } else {
            let latest_mask = matrix.day_present_masks[d - 1] & effective_mask;
            let recent_mask = matrix.recent_active_mask & effective_mask;
            let reported = (latest_mask & recent_mask).count_ones();
            let expected = recent_mask.count_ones();
            let partial = if expected > 0 && (latest_mask & recent_mask) != recent_mask {
                Some((reported, expected))
            } else {
                None
            };
            (partial, (reported, expected))
        };

        let mut ranked = [(0u8, 0.0f64, 0.0f64); 64];
        let mut ranked_len = 0usize;
        let mut bits = effective_mask;
        while bits != 0 {
            let ti = bits.trailing_zeros() as usize;
            let inception_abs = matrix.ticker_inception_cum(ti).abs();
            let abs_sum = matrix.ticker_abs_flow_sum[ti];
            ranked[ranked_len] = (ti as u8, inception_abs, abs_sum);
            ranked_len += 1;
            bits &= bits - 1;
        }
        ranked[..ranked_len].sort_unstable_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        let mut top5 = [None; 5];
        let mut top5_mask = 0u64;
        for (slot, item) in ranked[..ranked_len].iter().take(5).enumerate() {
            top5[slot] = Some(item.0);
            top5_mask |= 1u64 << item.0;
        }

        let (bars, bar_flows_row_major, bar_present_masks, bar_net_prefix) = match granularity {
            EtfGranularity::Daily => {
                let mut bars = Vec::with_capacity(d);
                let mut prefix = Vec::with_capacity(d + 1);
                prefix.push(0.0);
                let mut acc = 0.0f64;
                for day in 0..d {
                    let net_flow = daily_flows[day];
                    acc += net_flow;
                    prefix.push(acc);
                    let dt = matrix.dates[day];
                    bars.push(ResampledBar {
                        start_day: day,
                        end_day: day + 1,
                        start_date: dt,
                        end_date: dt,
                        net_flow,
                        cum_flow: daily_cum[day],
                        ma7: daily_ma7[day],
                        ma30: daily_ma30[day],
                        has_any_present: daily_present[day],
                    });
                }
                (
                    bars,
                    matrix.flows_row_major.to_vec(),
                    matrix.day_present_masks.to_vec(),
                    prefix,
                )
            }
            EtfGranularity::Weekly | EtfGranularity::Monthly => {
                let keys: &[i32] = if granularity == EtfGranularity::Weekly {
                    &matrix.iso_week_keys
                } else {
                    &matrix.month_keys
                };
                resample_bars(matrix, keys, &daily_flows, &daily_cum, daily_present, f)
            }
        };

        Self {
            selected_mask: effective_mask,
            selected_count,
            is_all_selected,
            granularity,
            daily_flows,
            daily_cum,
            daily_ma7,
            daily_ma30,
            bars,
            bar_flows_row_major,
            bar_present_masks,
            bar_net_prefix,
            top5,
            top5_mask,
            inception_cum,
            latest_flow,
            latest_date,
            streak,
            partial_disclosure,
            active_counts,
        }
    }

    pub const fn active_counts(&self) -> (u32, u32) {
        self.active_counts
    }

    pub fn top5_slot(&self, ticker_idx: usize) -> Option<u8> {
        if ticker_idx >= 64 || (self.top5_mask & (1u64 << ticker_idx)) == 0 {
            return None;
        }
        let target = ticker_idx as u8;
        for (slot, &entry) in self.top5.iter().enumerate() {
            if entry == Some(target) {
                return Some(slot as u8);
            }
        }
        None
    }

    pub fn bar_flow_for_ticker(
        &self,
        bar_idx: usize,
        ticker_idx: usize,
        ticker_count: usize,
    ) -> Option<f64> {
        if bar_idx >= self.bars.len() || ticker_idx >= ticker_count || ticker_idx >= 64 {
            return None;
        }
        if (self.bar_present_masks[bar_idx] & (1u64 << ticker_idx)) == 0 {
            None
        } else {
            Some(self.bar_flows_row_major[bar_idx * ticker_count + ticker_idx])
        }
    }

    pub fn bar_ticker_slice(&self, bar_idx: usize, ticker_count: usize) -> &[f64] {
        let start = bar_idx * ticker_count;
        &self.bar_flows_row_major[start..start + ticker_count]
    }

    pub fn window_summary(&self, range: VisibleRange) -> WindowFlowSummary {
        let len = self.bars.len();
        if len == 0 {
            return WindowFlowSummary::default();
        }
        let start = range.start.min(len);
        let end = range.end.clamp(start, len);
        let bar_count = end - start;
        if bar_count == 0 {
            return WindowFlowSummary::default();
        }
        let total_flow = self.bar_net_prefix[end] - self.bar_net_prefix[start];
        let avg_flow = total_flow / (bar_count as f64);
        WindowFlowSummary {
            total_flow,
            avg_flow,
            bar_count,
            start_day: self.bars[start].start_day,
            end_day: self.bars[end - 1].end_day,
        }
    }

    pub fn bar_breakdown(&self, bar_idx: usize, matrix: &EtfAssetMatrix) -> BarIssuerBreakdown {
        let f = matrix.ticker_count();
        if bar_idx >= self.bars.len() || f == 0 || self.selected_count == 0 {
            return BarIssuerBreakdown::default();
        }
        let bar_mask = self.bar_present_masks[bar_idx];
        let present_selected = self.selected_mask & bar_mask;
        let unreported_count = (self.selected_mask & !bar_mask).count_ones();
        if present_selected == 0 {
            return BarIssuerBreakdown {
                entries: [IssuerContribution::default(); 6],
                len: 0,
                unreported_count,
            };
        }

        let row = &self.bar_flows_row_major[bar_idx * f..(bar_idx + 1) * f];
        let mut contributors = [(0u8, 0.0f64); 64];
        let mut count = 0usize;
        let mut bits = present_selected;
        while bits != 0 {
            let ti = bits.trailing_zeros() as usize;
            contributors[count] = (ti as u8, row[ti]);
            count += 1;
            bits &= bits - 1;
        }
        contributors[..count]
            .sort_unstable_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then_with(|| a.0.cmp(&b.0)));

        let mut entries = [IssuerContribution::default(); 6];
        let direct_count = count.min(5);
        for i in 0..direct_count {
            let (ti, flow) = contributors[i];
            let color_slot = self.top5_slot(usize::from(ti)).unwrap_or(5);
            entries[i] = IssuerContribution {
                ticker_idx: Some(ti),
                flow,
                color_slot,
            };
        }
        let mut len = direct_count as u8;
        if count > 5 {
            let mut others_flow = 0.0f64;
            for &(_, flow) in &contributors[5..count] {
                others_flow += flow;
            }
            entries[5] = IssuerContribution {
                ticker_idx: None,
                flow: others_flow,
                color_slot: 5,
            };
            len = 6;
        }

        BarIssuerBreakdown {
            entries,
            len,
            unreported_count,
        }
    }
}

fn compute_rolling_ma(values: &[f64], period: usize) -> Vec<f64> {
    let len = values.len();
    let mut out = vec![f64::NAN; len];
    if period == 0 || len < period {
        return out;
    }
    let mut sum = 0.0f64;
    for &v in &values[..period] {
        sum += v;
    }
    let inv = 1.0 / (period as f64);
    out[period - 1] = sum * inv;
    for i in period..len {
        sum += values[i] - values[i - period];
        out[i] = sum * inv;
    }
    out
}

fn compute_streak(daily_flows: &[f64], daily_present: &[bool]) -> StreakSummary {
    let len = daily_flows.len();
    if len == 0 {
        return StreakSummary::default();
    }
    let last = len - 1;
    if !daily_present[last] || daily_flows[last] == 0.0 {
        return StreakSummary::default();
    }
    let dir: i8 = if daily_flows[last] > 0.0 { 1 } else { -1 };
    let mut days = 0u32;
    let mut cumulative_flow = 0.0f64;
    for d in (0..=last).rev() {
        if !daily_present[d] {
            break;
        }
        let flow = daily_flows[d];
        if (dir > 0 && flow > 0.0) || (dir < 0 && flow < 0.0) {
            days += 1;
            cumulative_flow += flow;
        } else {
            break;
        }
    }
    StreakSummary {
        days,
        cumulative_flow,
        direction: dir,
    }
}

fn resample_bars(
    matrix: &EtfAssetMatrix,
    keys: &[i32],
    daily_flows: &[f64],
    daily_cum: &[f64],
    daily_present: &[bool],
    f: usize,
) -> (Vec<ResampledBar>, Vec<f64>, Vec<u64>, Vec<f64>) {
    let d = matrix.day_count();
    if d == 0 {
        return (Vec::new(), Vec::new(), Vec::new(), vec![0.0]);
    }
    let mut bars = Vec::new();
    let mut bar_flows_row_major = Vec::new();
    let mut bar_present_masks = Vec::new();
    let mut bar_net_prefix = vec![0.0f64];
    let mut prefix_acc = 0.0f64;

    let mut start = 0usize;
    while start < d {
        let key = keys[start];
        let mut end = start + 1;
        while end < d && keys[end] == key {
            end += 1;
        }

        let mut net_flow = 0.0f64;
        let mut has_any_present = false;
        let mut bar_mask = 0u64;
        let base = bar_flows_row_major.len();
        bar_flows_row_major.resize(base + f, 0.0);

        for day in start..end {
            net_flow += daily_flows[day];
            if daily_present[day] {
                has_any_present = true;
            }
            let dm = matrix.day_present_masks[day];
            bar_mask |= dm;
            if f > 0 {
                let row = &matrix.flows_row_major[day * f..(day + 1) * f];
                let mut bits = dm;
                while bits != 0 {
                    let ti = bits.trailing_zeros() as usize;
                    bar_flows_row_major[base + ti] += row[ti];
                    bits &= bits - 1;
                }
            }
        }

        prefix_acc += net_flow;
        bar_net_prefix.push(prefix_acc);
        bar_present_masks.push(bar_mask);
        bars.push(ResampledBar {
            start_day: start,
            end_day: end,
            start_date: matrix.dates[start],
            end_date: matrix.dates[end - 1],
            net_flow,
            cum_flow: daily_cum[end - 1],
            ma7: f64::NAN,
            ma30: f64::NAN,
            has_any_present,
        });

        start = end;
    }

    (bars, bar_flows_row_major, bar_present_masks, bar_net_prefix)
}

pub fn build_issuer_rows(
    matrix: &EtfAssetMatrix,
    compare_set: &IssuersCompareSet,
    day_start: usize,
    day_end: usize,
    sort_spec: IssuerSortSpec,
    out: &mut Vec<IssuerLeaderboardRow>,
) {
    out.clear();
    let f = matrix.ticker_count();
    if f == 0 {
        return;
    }
    let d = matrix.day_count();
    let last_day = d.checked_sub(1);
    let mut max_abs = 0.0f64;

    out.reserve(f);
    for ti in 0..f {
        let color_slot = compare_set.slot_of(ti);
        let latest_flow = last_day.and_then(|ld| matrix.flow(ld, ti));
        let period_flow = matrix.ticker_window_flow(ti, day_start, day_end);
        let inception_cum = matrix.ticker_inception_cum(ti);
        max_abs = max_abs.max(inception_cum.abs());
        let (positive_days, present_days) = matrix.ticker_window_counts(ti, day_start, day_end);
        let win_rate =
            (present_days > 0).then(|| f64::from(positive_days) / f64::from(present_days));
        out.push(IssuerLeaderboardRow {
            ticker_idx: ti,
            color_slot,
            latest_flow,
            period_flow,
            inception_cum,
            positive_days,
            present_days,
            win_rate,
            neg_ratio: 0.0,
            pos_ratio: 0.0,
        });
    }

    if max_abs > 0.0 {
        let inv_max = 1.0 / max_abs;
        for row in out.iter_mut() {
            if row.inception_cum < 0.0 {
                row.neg_ratio = ((-row.inception_cum) * inv_max).clamp(0.0, 1.0) as f32;
            } else if row.inception_cum > 0.0 {
                row.pos_ratio = (row.inception_cum * inv_max).clamp(0.0, 1.0) as f32;
            }
        }
    }

    out.sort_unstable_by(|a, b| compare_issuer_rows(matrix, a, b, sort_spec));
}

pub fn update_issuer_row_color_slots(
    compare_set: &IssuersCompareSet,
    rows: &mut [IssuerLeaderboardRow],
) {
    for row in rows {
        row.color_slot = compare_set.slot_of(row.ticker_idx);
    }
}

pub fn sort_issuer_rows(
    matrix: &EtfAssetMatrix,
    sort_spec: IssuerSortSpec,
    rows: &mut [IssuerLeaderboardRow],
) {
    rows.sort_unstable_by(|a, b| compare_issuer_rows(matrix, a, b, sort_spec));
}

fn compare_issuer_rows(
    matrix: &EtfAssetMatrix,
    a: &IssuerLeaderboardRow,
    b: &IssuerLeaderboardRow,
    sort_spec: IssuerSortSpec,
) -> Ordering {
    let ord = match sort_spec.column {
        IssuerSortColumn::Ticker => {
            let cmp = matrix.tickers[a.ticker_idx].cmp(&matrix.tickers[b.ticker_idx]);
            if sort_spec.descending {
                cmp.reverse()
            } else {
                cmp
            }
        }
        IssuerSortColumn::Latest => {
            compare_opt_f64(a.latest_flow, b.latest_flow, sort_spec.descending)
        }
        IssuerSortColumn::Window => {
            let cmp = a.period_flow.total_cmp(&b.period_flow);
            if sort_spec.descending {
                cmp.reverse()
            } else {
                cmp
            }
        }
        IssuerSortColumn::Cumulative => {
            let cmp = a.inception_cum.total_cmp(&b.inception_cum);
            if sort_spec.descending {
                cmp.reverse()
            } else {
                cmp
            }
        }
        IssuerSortColumn::WinRate => compare_opt_f64(a.win_rate, b.win_rate, sort_spec.descending),
    };
    ord.then_with(|| a.ticker_idx.cmp(&b.ticker_idx))
}

fn compare_opt_f64(a: Option<f64>, b: Option<f64>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => {
            let cmp = va.total_cmp(&vb);
            if descending { cmp.reverse() } else { cmp }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub fn compute_ledger_summary(
    matrix: &EtfAssetMatrix,
    proj: &EtfProjection,
    bar_start: usize,
    bar_end: usize,
    out: &mut LedgerSummaryStats,
) {
    let f = matrix.ticker_count();
    out.total_col = LedgerColumnSummary::default();
    out.ticker_cols.clear();
    out.ticker_cols.resize(f, LedgerColumnSummary::default());

    let len = proj.bars.len();
    if len == 0 {
        return;
    }
    let start = bar_start.min(len);
    let end = bar_end.clamp(start, len);
    if start >= end {
        return;
    }

    for b in start..end {
        let bar = &proj.bars[b];
        if bar.has_any_present {
            let v = bar.net_flow;
            out.total_col.total += v;
            out.total_col.count += 1;
            out.total_col.max_abs = out.total_col.max_abs.max(v.abs());
            out.total_col.max = Some(out.total_col.max.map_or(v, |m| m.max(v)));
            out.total_col.min = Some(out.total_col.min.map_or(v, |m| m.min(v)));
        }

        if f > 0 {
            let row = &proj.bar_flows_row_major[b * f..(b + 1) * f];
            let mut bits = proj.bar_present_masks[b];
            while bits != 0 {
                let ti = bits.trailing_zeros() as usize;
                let v = row[ti];
                let col = &mut out.ticker_cols[ti];
                col.total += v;
                col.count += 1;
                col.max_abs = col.max_abs.max(v.abs());
                col.max = Some(col.max.map_or(v, |m| m.max(v)));
                col.min = Some(col.min.map_or(v, |m| m.min(v)));
                bits &= bits - 1;
            }
        }
    }

    if out.total_col.count > 0 {
        out.total_col.avg = Some(out.total_col.total / f64::from(out.total_col.count));
    }
    for col in &mut out.ticker_cols {
        if col.count > 0 {
            col.avg = Some(col.total / f64::from(col.count));
        }
    }
}
