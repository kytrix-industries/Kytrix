use std::fmt::Write as _;

use smol_str::SmolStr;
use ui::math::{LogicalPoint, px};

use crate::config::{CurveStyle, DepthYAxisUnit, OddsDisplayUnit, ProbabilityScaleMode};

pub const LOGIT_MIN_PROB: f64 = 0.001;
pub const LOGIT_MAX_PROB: f64 = 0.999;

pub const LOGIT_ANCHOR_PROBS: [f64; 17] = [
    0.001, 0.005, 0.01, 0.02, 0.05, 0.10, 0.20, 0.35, 0.50, 0.65, 0.80, 0.90, 0.95, 0.98, 0.99,
    0.995, 0.999,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YRange {
    pub min: f64,
    pub max: f64,
}

impl YRange {
    pub fn sanitized(min: f64, max: f64) -> Self {
        let mut lo = if min.is_finite() { min } else { 0.0 };
        let mut hi = if max.is_finite() { max } else { 1.0 };
        lo = lo.clamp(0.0, 1.0);
        hi = hi.clamp(0.0, 1.0);
        if hi <= lo + 1e-6 {
            let mid = ((lo + hi) * 0.5).clamp(0.02, 0.98);
            lo = (mid - 0.02).max(0.0);
            hi = (mid + 0.02).min(1.0);
        }
        Self { min: lo, max: hi }
    }
}

pub fn clamp_logit_prob(p: f64) -> f64 {
    if !p.is_finite() {
        return 0.5;
    }
    p.clamp(LOGIT_MIN_PROB, LOGIT_MAX_PROB)
}

pub fn logit(p: f64) -> f64 {
    let q = clamp_logit_prob(p);
    (q / (1.0 - q)).ln()
}

pub fn sigmoid(z: f64) -> f64 {
    if !z.is_finite() {
        return if z.is_sign_negative() {
            LOGIT_MIN_PROB
        } else {
            LOGIT_MAX_PROB
        };
    }
    if z >= 0.0 {
        let e = (-z).exp();
        1.0 / (1.0 + e)
    } else {
        let e = z.exp();
        e / (1.0 + e)
    }
}

pub fn scale_value(p: f64, mode: ProbabilityScaleMode) -> f64 {
    match mode {
        ProbabilityScaleMode::Auto | ProbabilityScaleMode::Full01 => p.clamp(0.0, 1.0),
        ProbabilityScaleMode::Logit => logit(p),
    }
}

pub fn map_prob_to_y(
    p: f64,
    mode: ProbabilityScaleMode,
    y_range: YRange,
    plot_top: f32,
    plot_bottom: f32,
) -> f32 {
    let span_px = (plot_bottom - plot_top).max(1.0);
    let safe_p = if p.is_finite() {
        p
    } else {
        (y_range.min + y_range.max) * 0.5
    };
    let (v, v_min, v_max) = match mode {
        ProbabilityScaleMode::Auto | ProbabilityScaleMode::Full01 => {
            (safe_p.clamp(0.0, 1.0), y_range.min, y_range.max)
        }
        ProbabilityScaleMode::Logit => (logit(safe_p), logit(y_range.min), logit(y_range.max)),
    };
    let denom = (v_max - v_min).abs().max(1e-9);
    let norm = ((v - v_min) / denom).clamp(-0.2, 1.2);
    plot_bottom - (norm as f32) * span_px
}

pub fn y_to_prob(
    y: f32,
    mode: ProbabilityScaleMode,
    y_range: YRange,
    plot_top: f32,
    plot_bottom: f32,
) -> f64 {
    if !y.is_finite() {
        return ((y_range.min + y_range.max) * 0.5).clamp(0.0, 1.0);
    }
    let span_px = (plot_bottom - plot_top).max(1.0);
    let norm = f64::from(((plot_bottom - y) / span_px).clamp(0.0, 1.0));
    match mode {
        ProbabilityScaleMode::Auto | ProbabilityScaleMode::Full01 => {
            (y_range.min + norm * (y_range.max - y_range.min)).clamp(0.0, 1.0)
        }
        ProbabilityScaleMode::Logit => {
            let z_min = logit(y_range.min);
            let z_max = logit(y_range.max);
            sigmoid(z_min + norm * (z_max - z_min)).clamp(LOGIT_MIN_PROB, LOGIT_MAX_PROB)
        }
    }
}

pub fn adaptive_probability_ticks(
    mode: ProbabilityScaleMode,
    y_range: YRange,
    plot_height: f32,
    min_spacing_px: f32,
    out: &mut Vec<f64>,
) {
    out.clear();
    if plot_height < 12.0 {
        return;
    }
    let spacing = min_spacing_px.max(12.0);
    let plot_top = 0.0;
    let plot_bottom = plot_height;

    match mode {
        ProbabilityScaleMode::Logit => {
            let mut candidates: Vec<(f64, f32)> = LOGIT_ANCHOR_PROBS
                .iter()
                .copied()
                .filter(|&p| p >= y_range.min - 1e-6 && p <= y_range.max + 1e-6)
                .map(|p| (p, map_prob_to_y(p, mode, y_range, plot_top, plot_bottom)))
                .collect();
            if candidates.is_empty() {
                let mid = ((y_range.min + y_range.max) * 0.5).clamp(LOGIT_MIN_PROB, LOGIT_MAX_PROB);
                out.push(mid);
                return;
            }
            candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
            let has_mid = candidates.iter().position(|(p, _)| (*p - 0.5).abs() < 1e-6);
            if let Some(mid_idx) = has_mid {
                let (_, mid_y) = candidates[mid_idx];
                let mut lower: Vec<(f64, f32)> = Vec::new();
                let mut last_y = mid_y;
                for &(p, y) in candidates[..mid_idx].iter().rev() {
                    if (y - last_y).abs() >= spacing {
                        lower.push((p, y));
                        last_y = y;
                    }
                }
                lower.reverse();
                for (p, _) in lower {
                    out.push(p);
                }
                out.push(0.5);
                last_y = mid_y;
                for &(p, y) in &candidates[mid_idx + 1..] {
                    if (y - last_y).abs() >= spacing {
                        out.push(p);
                        last_y = y;
                    }
                }
            } else {
                let mut last_y = f32::INFINITY;
                for (p, y) in candidates {
                    if !last_y.is_finite() || (last_y - y).abs() >= spacing {
                        out.push(p);
                        last_y = y;
                    }
                }
            }
        }
        ProbabilityScaleMode::Auto | ProbabilityScaleMode::Full01 => {
            let span = (y_range.max - y_range.min).max(0.01);
            let max_ticks = (plot_height / spacing).floor().max(2.0);
            let raw_step = span / f64::from(max_ticks);
            let candidate_steps = [0.005, 0.01, 0.02, 0.05, 0.10, 0.20, 0.25, 0.50];
            let step = candidate_steps
                .iter()
                .copied()
                .find(|&s| s >= raw_step - 1e-9)
                .unwrap_or(0.50);
            let start_k = (y_range.min / step).ceil() as i32;
            let end_k = (y_range.max / step).floor() as i32;
            let mut last_y = f32::INFINITY;
            for k in start_k..=end_k {
                let p = (f64::from(k) * step).clamp(0.0, 1.0);
                let y = map_prob_to_y(p, mode, y_range, plot_top, plot_bottom);
                if !last_y.is_finite() || (last_y - y).abs() >= spacing * 0.85 {
                    out.push(p);
                    last_y = y;
                }
            }
            if out.is_empty() {
                out.push(((y_range.min + y_range.max) * 0.5).clamp(0.0, 1.0));
            }
        }
    }
}

pub fn format_odds_into(p: f64, unit: OddsDisplayUnit, out: &mut String) {
    out.clear();
    if !p.is_finite() {
        out.push('—');
        return;
    }
    let clamped = p.clamp(0.0, 1.0);
    match unit {
        OddsDisplayUnit::Percent => {
            let _ = write!(out, "{:.1}%", clamped * 100.0);
        }
        OddsDisplayUnit::Cents => {
            let _ = write!(out, "{:.1}¢", clamped * 100.0);
        }
        OddsDisplayUnit::DecimalOdds => {
            if clamped <= 0.0005 {
                out.push('—');
            } else {
                let _ = write!(out, "{:.2}x", 1.0 / clamped);
            }
        }
        OddsDisplayUnit::AmericanOdds => {
            let q = clamped.clamp(0.0005, 0.9995);
            if q >= 0.5 {
                let val = ((q / (1.0 - q)) * 100.0).round() as i64;
                let _ = write!(out, "-{}", val.max(100));
            } else {
                let val = (((1.0 - q) / q) * 100.0).round() as i64;
                let _ = write!(out, "+{}", val.max(100));
            }
        }
    }
}

pub fn format_odds(p: f64, unit: OddsDisplayUnit) -> SmolStr {
    let mut buf = String::with_capacity(16);
    format_odds_into(p, unit, &mut buf);
    SmolStr::from(buf.as_str())
}

pub fn format_prob_delta(delta: f64, unit: OddsDisplayUnit) -> SmolStr {
    if !delta.is_finite() {
        return SmolStr::new_static("—");
    }
    let pp = delta * 100.0;
    let sign = if pp > 0.0 { "+" } else { "" };
    match unit {
        OddsDisplayUnit::Percent | OddsDisplayUnit::DecimalOdds | OddsDisplayUnit::AmericanOdds => {
            SmolStr::from(format!("{sign}{pp:.1}pp"))
        }
        OddsDisplayUnit::Cents => SmolStr::from(format!("{sign}{pp:.1}¢")),
    }
}

pub fn format_compact_usdc(value: f64) -> SmolStr {
    if !value.is_finite() || value < 0.0 {
        return SmolStr::new_static("$0");
    }
    if value >= 1_000_000_000.0 {
        SmolStr::from(format!("${:.2}B", value / 1_000_000_000.0))
    } else if value >= 1_000_000.0 {
        SmolStr::from(format!("${:.2}M", value / 1_000_000.0))
    } else if value >= 1_000.0 {
        SmolStr::from(format!("${:.1}K", value / 1_000.0))
    } else {
        SmolStr::from(format!("${:.0}", value))
    }
}

pub fn format_compact_shares(value: f64) -> SmolStr {
    if !value.is_finite() || value < 0.0 {
        return SmolStr::new_static("0");
    }
    if value >= 1_000_000.0 {
        SmolStr::from(format!("{:.2}M", value / 1_000_000.0))
    } else if value >= 1_000.0 {
        SmolStr::from(format!("{:.1}K", value / 1_000.0))
    } else if value >= 100.0 {
        SmolStr::from(format!("{:.0}", value))
    } else {
        SmolStr::from(format!("{:.1}", value))
    }
}

#[derive(Clone, Copy, Debug)]
struct ColumnBucket {
    col: i32,
    first_idx: usize,
    min_idx: usize,
    max_idx: usize,
    last_idx: usize,
    min_val: f64,
    max_val: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct DecimateTarget {
    pub x_min: i64,
    pub x_max: i64,
    pub plot_left: f32,
    pub plot_width: f32,
    pub mode: ProbabilityScaleMode,
    pub y_range: YRange,
    pub plot_top: f32,
    pub plot_bottom: f32,
    pub style: CurveStyle,
}

pub fn decimate_column_4pt(
    timestamps: &[i64],
    probs: &[f64],
    target: DecimateTarget,
    out: &mut Vec<LogicalPoint>,
) {
    let DecimateTarget {
        x_min,
        x_max,
        plot_left,
        plot_width,
        mode,
        y_range,
        plot_top,
        plot_bottom,
        style,
    } = target;
    out.clear();
    let len = timestamps.len().min(probs.len());
    if len == 0 || x_max <= x_min || plot_width <= 0.5 {
        return;
    }
    let ts = &timestamps[..len];
    let ps = &probs[..len];

    let raw_start = ts.partition_point(|&t| t < x_min);
    let start = raw_start.saturating_sub(1);
    let raw_end = ts.partition_point(|&t| t <= x_max);
    let end = (raw_end + 1).min(len);
    if start >= end {
        return;
    }

    let span_x = (x_max - x_min) as f64;
    let width_f64 = f64::from(plot_width);
    let cols_f = width_f64.max(1.0);
    let left_f64 = f64::from(plot_left);

    let to_point = |idx: usize| -> LogicalPoint {
        let x = left_f64 + ((ts[idx] - x_min) as f64 / span_x) * width_f64;
        let y = map_prob_to_y(ps[idx], mode, y_range, plot_top, plot_bottom);
        LogicalPoint::new(px(x as f32), px(y))
    };

    let push_point = |pt: LogicalPoint, dst: &mut Vec<LogicalPoint>| {
        if style == CurveStyle::Step
            && let Some(&prev) = dst.last()
            && (prev.x.0 - pt.x.0).abs() > 1e-4
            && (prev.y.0 - pt.y.0).abs() > 1e-4
        {
            dst.push(LogicalPoint::new(pt.x, prev.y));
        }
        dst.push(pt);
    };

    let visible_len = end - start;
    let max_cols = cols_f.ceil() as usize;
    if visible_len <= max_cols.saturating_mul(2) {
        for (idx, &p) in ps.iter().enumerate().take(end).skip(start) {
            if p.is_finite() {
                push_point(to_point(idx), out);
            }
        }
        return;
    }

    let mut current: Option<ColumnBucket> = None;

    let flush_bucket = |b: ColumnBucket, dst: &mut Vec<LogicalPoint>| {
        let mut indices = [b.first_idx, b.min_idx, b.max_idx, b.last_idx];
        indices.sort_unstable();
        let mut prev_idx = usize::MAX;
        for idx in indices {
            if idx != prev_idx {
                push_point(to_point(idx), dst);
                prev_idx = idx;
            }
        }
    };

    for idx in start..end {
        let val = ps[idx];
        if !val.is_finite() {
            continue;
        }
        let col = (((ts[idx] - x_min) as f64 / span_x) * cols_f).floor() as i32;
        match &mut current {
            Some(bucket) if bucket.col == col => {
                bucket.last_idx = idx;
                if val < bucket.min_val {
                    bucket.min_val = val;
                    bucket.min_idx = idx;
                }
                if val > bucket.max_val {
                    bucket.max_val = val;
                    bucket.max_idx = idx;
                }
            }
            Some(_) => {
                if let Some(prev) = current.take() {
                    flush_bucket(prev, out);
                }
                current = Some(ColumnBucket {
                    col,
                    first_idx: idx,
                    min_idx: idx,
                    max_idx: idx,
                    last_idx: idx,
                    min_val: val,
                    max_val: val,
                });
            }
            None => {
                current = Some(ColumnBucket {
                    col,
                    first_idx: idx,
                    min_idx: idx,
                    max_idx: idx,
                    last_idx: idx,
                    min_val: val,
                    max_val: val,
                });
            }
        }
    }
    if let Some(last) = current {
        flush_bucket(last, out);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverroundClass {
    Thin,
    Normal,
    Wide,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverroundSummary {
    pub sum_prob: f64,
    pub vig_delta: f64,
    pub class: OverroundClass,
}

pub fn compute_overround(
    mutually_exclusive: bool,
    open_yes_probs: &[f64],
    binary_yes: Option<f64>,
    binary_no: Option<f64>,
) -> Option<OverroundSummary> {
    let sum_prob = if mutually_exclusive {
        let mut sum = 0.0;
        let mut count = 0usize;
        for &p in open_yes_probs {
            if p.is_finite() && p >= 0.0 {
                sum += p;
                count += 1;
            }
        }
        if count < 2 {
            return None;
        }
        sum
    } else if let (Some(y), Some(n)) = (binary_yes, binary_no) {
        if !y.is_finite() || !n.is_finite() {
            return None;
        }
        y + n
    } else {
        return None;
    };

    let vig_delta = sum_prob - 1.0;
    let class = if vig_delta < -0.005 {
        OverroundClass::Thin
    } else if vig_delta <= 0.015 {
        OverroundClass::Normal
    } else {
        OverroundClass::Wide
    };
    Some(OverroundSummary {
        sum_prob,
        vig_delta,
        class,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BookLevelF64 {
    pub price: f64,
    pub size: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VwapSlippageResult {
    pub target_shares: f64,
    pub filled_shares: f64,
    pub vwap: f64,
    pub best_price: f64,
    pub slippage_pct: f64,
    pub total_notional: f64,
    pub fully_filled: bool,
}

pub fn compute_vwap_slippage(
    levels: &[BookLevelF64],
    target_shares: f64,
) -> Option<VwapSlippageResult> {
    if levels.is_empty() || !target_shares.is_finite() || target_shares <= 0.0 {
        return None;
    }
    let mut best_price: Option<f64> = None;
    let mut remaining = target_shares;
    let mut filled = 0.0;
    let mut notional = 0.0;
    for lvl in levels {
        if remaining <= 0.0 {
            break;
        }
        if !lvl.price.is_finite() || lvl.price <= 0.0 || !lvl.size.is_finite() || lvl.size <= 0.0 {
            continue;
        }
        if best_price.is_none() {
            best_price = Some(lvl.price);
        }
        let take = remaining.min(lvl.size);
        filled += take;
        notional += take * lvl.price;
        remaining -= take;
    }
    let best_price = best_price?;
    if filled <= 0.0 {
        return None;
    }
    let vwap = notional / filled;
    let slippage_pct = ((vwap - best_price).abs() / best_price) * 100.0;
    Some(VwapSlippageResult {
        target_shares,
        filled_shares: filled,
        vwap,
        best_price,
        slippage_pct,
        total_notional: notional,
        fully_filled: remaining <= 1e-9,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthCurvePoint {
    pub price: f64,
    pub level_size: f64,
    pub cum_y: f64,
    pub avg_price: f64,
    pub cum_notional: f64,
}

pub fn compute_depth_cumulative(
    levels: &[BookLevelF64],
    y_unit: DepthYAxisUnit,
    out: &mut Vec<DepthCurvePoint>,
) {
    out.clear();
    let mut cum_shares = 0.0;
    let mut cum_notional = 0.0;
    for lvl in levels {
        if !lvl.price.is_finite() || !lvl.size.is_finite() || lvl.size <= 0.0 {
            continue;
        }
        cum_shares += lvl.size;
        cum_notional += lvl.size * lvl.price;
        let cum_y = match y_unit {
            DepthYAxisUnit::Shares => cum_shares,
            DepthYAxisUnit::NotionalUsdc => cum_notional,
        };
        let avg_price = if cum_shares > 0.0 {
            cum_notional / cum_shares
        } else {
            lvl.price
        };
        out.push(DepthCurvePoint {
            price: lvl.price,
            level_size: lvl.size,
            cum_y,
            avg_price,
            cum_notional,
        });
    }
}
