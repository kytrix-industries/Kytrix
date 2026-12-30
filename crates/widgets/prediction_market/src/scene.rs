use market_model::prediction::PredictionLegRef;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    canvas::{BarInstance, CanvasContent, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    controls::plot::{
        scale::{AxisScale, PlotRect, compute_nice_scale},
        series::{LayerPool, push_horizontal_grid, push_vertical_crosshair},
    },
    math::{LogicalPoint, clamp_f32, clamp_f64, px},
    theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    config::{ChartScale, CurveStyle, OddsUnit},
    distribution::{ImpliedDistribution, format_strike_value},
    math::{
        LOGIT_PROB_MAX, LOGIT_PROB_MIN, compute_symmetric_logit_range, format_compact_usd,
        format_local_axis_tick, format_local_hover_timestamp, format_odds, format_odds_axis,
        logit_to_prob, prob_to_logit,
    },
    quant::DEPTH_BAND_PP,
    store::{GroupedBookSnapshot, SeriesBuffer},
    viewport::ChartViewport,
};

pub const END_PILL_HEIGHT_PX: f32 = 18.0;
pub const END_PILL_MIN_GAP_PX: f32 = 2.0;
pub const MIDLINE_PROB: f64 = 0.5;
pub const VOLUME_BAND_HEIGHT_FRAC: f32 = 0.18;
pub const MIN_X_TICK_SPACING_PX: f32 = 96.0;
pub const RIGHT_EDGE_SAMPLE_TOL_PX: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveSample {
    pub prob: f64,
    pub point_y: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct CurveSampleCtx<'a> {
    pub viewport: &'a ChartViewport,
    pub plot: PlotRect,
    pub y_transform: &'a YScaleTransform,
    pub curve_style: CurveStyle,
}

#[inline(always)]
fn sanitize_prob_scale(prob_scale: f64) -> f64 {
    if prob_scale.is_finite() && prob_scale > 0.0 {
        prob_scale
    } else {
        1.0
    }
}

#[inline(always)]
fn sanitize_scaled_prob(raw_p: f32, prob_scale: f64) -> Option<f64> {
    let p = f64::from(raw_p);
    p.is_finite()
        .then(|| clamp_f64(p * sanitize_prob_scale(prob_scale), 0.0, 1.0))
}

#[inline]
fn visible_index_range(
    timestamps_ms: &[i64],
    len: usize,
    x_min_i: i64,
    x_max_i: i64,
) -> Option<(usize, usize)> {
    if len == 0 || x_min_i > x_max_i {
        return None;
    }
    let slice = &timestamps_ms[..len];
    let first_ge = slice.partition_point(|&ts| ts < x_min_i);
    if first_ge == len {
        return None;
    }
    let last_le = slice.partition_point(|&ts| ts <= x_max_i);
    if last_le == 0 {
        return None;
    }
    let start = first_ge.saturating_sub(1);
    let end = (last_le + 1).min(len);
    (start < end).then_some((start, end))
}

pub fn snap_hover_timestamp<'a, I>(
    series_timestamps: I,
    viewport: &ChartViewport,
    plot: PlotRect,
    cursor_x: f32,
) -> Option<i64>
where
    I: IntoIterator<Item = &'a [i64]>,
{
    if !viewport.has_data
        || !(plot.x.is_finite()
            && plot.width.is_finite()
            && plot.width > 0.0
            && cursor_x.is_finite())
        || !(viewport.x_min_ms.is_finite() && viewport.x_max_ms.is_finite())
    {
        return None;
    }
    let clamped_x = clamp_f32(cursor_x, plot.x, plot.x + plot.width);
    let target_f = viewport.x_to_ts(clamped_x, plot)?;
    if !target_f.is_finite() {
        return None;
    }
    let target_ts = target_f.round() as i64;
    let vis_lo = viewport.x_min_ms - 1.0;
    let vis_hi = viewport.x_max_ms + 1.0;
    let mut best_dist = u64::MAX;
    let mut best_ts: Option<i64> = None;

    for ts_slice in series_timestamps {
        if ts_slice.is_empty() {
            continue;
        }
        let first_ts = ts_slice[0];
        let last_ts = ts_slice[ts_slice.len() - 1];
        if target_ts < first_ts {
            continue;
        }
        let cand = if target_ts > last_ts {
            let dx = (clamped_x - viewport.ts_to_x(last_ts, plot)).abs();
            if !(dx.is_finite() && dx <= RIGHT_EDGE_SAMPLE_TOL_PX) {
                continue;
            }
            last_ts
        } else {
            let pos = ts_slice.partition_point(|&t| t < target_ts);
            if pos == 0 {
                first_ts
            } else if pos >= ts_slice.len() {
                last_ts
            } else {
                let left = ts_slice[pos - 1];
                let right = ts_slice[pos];
                if target_ts.abs_diff(left) <= right.abs_diff(target_ts) {
                    left
                } else {
                    right
                }
            }
        };
        let cf = cand as f64;
        if cf < vis_lo || cf > vis_hi {
            continue;
        }
        let dist = cand.abs_diff(target_ts);
        if dist < best_dist {
            best_dist = dist;
            best_ts = Some(cand);
        }
    }

    Some(best_ts.unwrap_or(target_ts))
}

pub fn sample_series_at_ts(
    timestamps_ms: &[i64],
    probs: &[f32],
    prob_scale: f64,
    snapped_ts_ms: i64,
    ctx: CurveSampleCtx<'_>,
) -> Option<CurveSample> {
    let len = timestamps_ms.len().min(probs.len());
    if len == 0 {
        return None;
    }
    let first_ts = timestamps_ms[0];
    let last_ts = timestamps_ms[len - 1];
    if snapped_ts_ms < first_ts {
        return None;
    }
    if snapped_ts_ms > last_ts {
        if !(ctx.plot.width.is_finite() && ctx.plot.width > 0.0) {
            return None;
        }
        let dx = (ctx.viewport.ts_to_x(snapped_ts_ms, ctx.plot)
            - ctx.viewport.ts_to_x(last_ts, ctx.plot))
        .abs();
        if !(dx.is_finite() && dx <= RIGHT_EDGE_SAMPLE_TOL_PX) {
            return None;
        }
        let prob = sanitize_scaled_prob(probs[len - 1], prob_scale)?;
        return Some(CurveSample {
            prob,
            point_y: ctx.y_transform.prob_to_y(prob, ctx.plot),
        });
    }

    let pos = timestamps_ms[..len].partition_point(|&t| t < snapped_ts_ms);
    if pos < len && timestamps_ms[pos] == snapped_ts_ms {
        let prob = sanitize_scaled_prob(probs[pos], prob_scale)?;
        return Some(CurveSample {
            prob,
            point_y: ctx.y_transform.prob_to_y(prob, ctx.plot),
        });
    }
    if pos == 0 || pos >= len {
        return None;
    }

    let i0 = pos - 1;
    let i1 = pos;
    let p0 = sanitize_scaled_prob(probs[i0], prob_scale)?;
    match ctx.curve_style {
        CurveStyle::Step => Some(CurveSample {
            prob: p0,
            point_y: ctx.y_transform.prob_to_y(p0, ctx.plot),
        }),
        CurveStyle::Linear => {
            let p1 = sanitize_scaled_prob(probs[i1], prob_scale)?;
            let dt = (i128::from(timestamps_ms[i1]) - i128::from(timestamps_ms[i0])) as f64;
            let alpha = if dt.is_finite() && dt > 0.0 {
                let num = (i128::from(snapped_ts_ms) - i128::from(timestamps_ms[i0])) as f64;
                clamp_f64(num / dt, 0.0, 1.0)
            } else {
                0.0
            };
            match ctx.y_transform.scale {
                ChartScale::Logit => {
                    let l0 = prob_to_logit(p0);
                    let l1 = prob_to_logit(p1);
                    let l = l0 + alpha * (l1 - l0);
                    let prob = logit_to_prob(l);
                    let point_y = if ctx.plot.height.is_finite() && ctx.plot.height > 0.0 {
                        ctx.plot
                            .value_to_y_linear(l, ctx.y_transform.lo, ctx.y_transform.hi)
                    } else {
                        ctx.plot.y + ctx.plot.height
                    };
                    Some(CurveSample { prob, point_y })
                }
                ChartScale::Auto | ChartScale::ZeroToHundred => {
                    let prob = clamp_f64(p0 + alpha * (p1 - p0), 0.0, 1.0);
                    Some(CurveSample {
                        prob,
                        point_y: ctx.y_transform.prob_to_y(prob, ctx.plot),
                    })
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PredictionSceneScratch {
    pub decimated_pts: Vec<LogicalPoint>,
    pub step_pts: Vec<LogicalPoint>,
    pub bars: Vec<BarInstance>,
    pub volume_bars: Vec<BarInstance>,
    pub discs: Vec<DiscInstance>,
    pub grid_ys: Vec<f32>,
    pub depth_bid_pts: Vec<LogicalPoint>,
    pub depth_ask_pts: Vec<LogicalPoint>,
    pub layer_pool: LayerPool,
    x_tick_cache: Vec<((i64, u8, i32, i18n::locale::Locale), SmolStr)>,
}

impl PredictionSceneScratch {
    pub fn clear(&mut self) {
        self.decimated_pts.clear();
        self.step_pts.clear();
        self.bars.clear();
        self.volume_bars.clear();
        self.discs.clear();
        self.grid_ys.clear();
        self.depth_bid_pts.clear();
        self.depth_ask_pts.clear();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AxisTick {
    pub y: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XTick {
    pub x: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EndPillGeometry {
    pub leg: PredictionLegRef,
    pub label: SmolStr,
    pub value_label: SmolStr,
    pub color: Color,
    pub raw_y: f32,
    pub resolved_y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YScaleTransform {
    pub scale: ChartScale,
    pub lo: f64,
    pub hi: f64,
}

impl YScaleTransform {
    pub fn from_data(scale: ChartScale, data_min_p: f64, data_max_p: f64) -> Self {
        let min_p = if data_min_p.is_finite() {
            clamp_f64(data_min_p, 0.0, 1.0)
        } else {
            0.0
        };
        let max_p = if data_max_p.is_finite() {
            clamp_f64(data_max_p, min_p, 1.0)
        } else {
            1.0
        };
        match scale {
            ChartScale::ZeroToHundred => Self {
                scale,
                lo: 0.0,
                hi: 1.0,
            },
            ChartScale::Auto => {
                let span = (max_p - min_p).max(0.0);
                if span < 0.04 {
                    let mid = 0.5 * (min_p + max_p);
                    let lo = clamp_f64(mid - 0.05, 0.0, 0.90);
                    let hi = clamp_f64(lo + 0.10, lo + 0.04, 1.0);
                    Self { scale, lo, hi }
                } else {
                    let pad = (span * 0.10).max(0.01);
                    let lo = clamp_f64(min_p - pad, 0.0, 1.0);
                    let hi = clamp_f64(max_p + pad, (lo + 0.01).min(1.0), 1.0);
                    Self { scale, lo, hi }
                }
            }
            ChartScale::Logit => {
                let (l_lo, l_hi) = compute_symmetric_logit_range(min_p, max_p, 0.12);
                Self {
                    scale,
                    lo: l_lo,
                    hi: l_hi,
                }
            }
        }
    }

    pub fn prob_to_y(&self, prob: f64, plot: PlotRect) -> f32 {
        if !(prob.is_finite() && plot.height.is_finite() && plot.height > 0.0) {
            return plot.y + plot.height;
        }
        let val = match self.scale {
            ChartScale::Logit => prob_to_logit(prob),
            ChartScale::Auto | ChartScale::ZeroToHundred => clamp_f64(prob, 0.0, 1.0),
        };
        plot.value_to_y_linear(val, self.lo, self.hi)
    }

    pub fn y_to_prob(&self, y: f32, plot: PlotRect) -> f64 {
        if !(y.is_finite() && plot.height.is_finite() && plot.height > 0.0) {
            return 0.5;
        }
        let norm = clamp_f64(
            1.0 - f64::from(y - plot.y) / f64::from(plot.height),
            0.0,
            1.0,
        );
        let val = self.lo + norm * (self.hi - self.lo);
        match self.scale {
            ChartScale::Logit => logit_to_prob(val),
            ChartScale::Auto | ChartScale::ZeroToHundred => clamp_f64(val, 0.0, 1.0),
        }
    }

    pub fn generate_ticks(&self, plot: PlotRect, unit: OddsUnit) -> Vec<AxisTick> {
        const MIN_Y_TICK_GAP_PX: f32 = 22.0;
        if !(plot.height.is_finite() && plot.height > 12.0) {
            return Vec::new();
        }
        match self.scale {
            ChartScale::ZeroToHundred => {
                let levels: &[f64] = if plot.height >= 4.0 * MIN_Y_TICK_GAP_PX {
                    &[0.0, 0.25, 0.50, 0.75, 1.0]
                } else if plot.height >= 2.0 * MIN_Y_TICK_GAP_PX {
                    &[0.0, 0.50, 1.0]
                } else if plot.height >= MIN_Y_TICK_GAP_PX {
                    &[0.0, 1.0]
                } else {
                    &[0.50]
                };
                levels
                    .iter()
                    .map(|&p| AxisTick {
                        y: self.prob_to_y(p, plot),
                        label: format_odds_axis(p, unit),
                    })
                    .collect()
            }
            ChartScale::Auto => {
                let target_ticks = ((plot.height / 28.0).floor() as usize).clamp(2, 5);
                let nice = compute_nice_scale(
                    self.lo * 100.0,
                    self.hi * 100.0,
                    target_ticks,
                    AxisScale::Linear,
                );
                let mut out = Vec::with_capacity(nice.ticks.len());
                let mut last_y: Option<f32> = None;
                for pct in nice.ticks {
                    let p = pct * 0.01;
                    if p < self.lo - 1e-6 || p > self.hi + 1e-6 || !(0.0..=1.0).contains(&p) {
                        continue;
                    }
                    let y = self.prob_to_y(p, plot);
                    if let Some(prev_y) = last_y
                        && (prev_y - y).abs() < MIN_Y_TICK_GAP_PX
                    {
                        continue;
                    }
                    last_y = Some(y);
                    out.push(AxisTick {
                        y,
                        label: format_odds_axis(p, unit),
                    });
                }
                if out.is_empty() {
                    let mid_p = clamp_f64(0.5 * (self.lo + self.hi), 0.0, 1.0);
                    out.push(AxisTick {
                        y: self.prob_to_y(mid_p, plot),
                        label: format_odds_axis(mid_p, unit),
                    });
                }
                out
            }
            ChartScale::Logit => {
                const CANDIDATES: [f64; 13] = [
                    0.001, 0.01, 0.05, 0.10, 0.20, 0.35, 0.50, 0.65, 0.80, 0.90, 0.95, 0.99, 0.999,
                ];
                let mut out = Vec::with_capacity(8);
                let mut last_y: Option<f32> = None;
                for &p in &CANDIDATES {
                    let lp = prob_to_logit(p);
                    if lp < self.lo - 1e-6 || lp > self.hi + 1e-6 {
                        continue;
                    }
                    let y = self.prob_to_y(p, plot);
                    if let Some(prev_y) = last_y
                        && (prev_y - y).abs() < MIN_Y_TICK_GAP_PX
                    {
                        continue;
                    }
                    last_y = Some(y);
                    out.push(AxisTick {
                        y,
                        label: format_odds_axis(p, unit),
                    });
                }
                if out.is_empty() {
                    let mid_p = logit_to_prob(0.5 * (self.lo + self.hi));
                    out.push(AxisTick {
                        y: self.prob_to_y(mid_p, plot),
                        label: format_odds_axis(mid_p, unit),
                    });
                }
                out
            }
        }
    }
}

pub struct SeriesSceneInput<'a> {
    pub leg: &'a PredictionLegRef,
    pub label: SmolStr,
    pub color_slot: u8,
    pub buffer: &'a SeriesBuffer,
    pub prob_scale: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct BaseSceneOptions {
    pub scale: ChartScale,
    pub unit: OddsUnit,
    pub curve_style: CurveStyle,
    pub show_candles: bool,
    pub show_volume: bool,
    pub show_area: bool,
    pub show_midline_50: bool,
    pub show_bid_ask_guides: bool,
    pub bid_ask: Option<(f64, f64)>,
    pub utc_offset: UtcOffset,
}

impl Default for BaseSceneOptions {
    fn default() -> Self {
        Self {
            scale: ChartScale::Auto,
            unit: OddsUnit::Percent,
            curve_style: CurveStyle::Linear,
            show_candles: false,
            show_volume: true,
            show_area: true,
            show_midline_50: true,
            show_bid_ask_guides: false,
            bid_ask: None,
            utc_offset: UtcOffset::UTC,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BaseScene {
    pub content: CanvasContent,
    pub plot: PlotRect,
    pub viewport: ChartViewport,
    pub y_transform: YScaleTransform,
    pub curve_style: CurveStyle,
    pub y_ticks: Vec<AxisTick>,
    pub x_ticks: Vec<XTick>,
    pub end_pills: Vec<EndPillGeometry>,
    pub is_empty: bool,
}

struct DecimateTarget<'a> {
    viewport: &'a ChartViewport,
    plot: PlotRect,
    y_transform: &'a YScaleTransform,
    bucket_px: f32,
}

pub fn decimate_series_4pt_into(
    timestamps_ms: &[i64],
    probs: &[f32],
    prob_scale: f64,
    viewport: &ChartViewport,
    plot: PlotRect,
    y_transform: &YScaleTransform,
    out: &mut Vec<LogicalPoint>,
) {
    decimate_series_with_step_into(
        timestamps_ms,
        probs,
        prob_scale,
        &DecimateTarget {
            viewport,
            plot,
            y_transform,
            bucket_px: 3.0,
        },
        out,
    );
}

#[cold]
#[inline(never)]
fn decimate_degenerate_x_cold(
    probs: &[f32],
    prob_scale: f64,
    start: usize,
    end: usize,
    plot: PlotRect,
    y_transform: &YScaleTransform,
    out: &mut Vec<LogicalPoint>,
) {
    let scale = sanitize_prob_scale(prob_scale);
    let cx = plot.x + plot.width * 0.5;
    let vis_len = end.saturating_sub(start);
    if out.capacity() < vis_len {
        out.reserve(vis_len - out.capacity());
    }
    for &raw_p in &probs[start..end] {
        if let Some(p) = sanitize_scaled_prob(raw_p, scale) {
            out.push(LogicalPoint::new(
                px(cx),
                px(y_transform.prob_to_y(p, plot)),
            ));
        }
    }
}

fn decimate_series_with_step_into(
    timestamps_ms: &[i64],
    probs: &[f32],
    prob_scale: f64,
    target: &DecimateTarget<'_>,
    out: &mut Vec<LogicalPoint>,
) {
    let viewport = target.viewport;
    let plot = target.plot;
    let y_transform = target.y_transform;
    let bucket_px = target.bucket_px;
    out.clear();
    let len = timestamps_ms.len().min(probs.len());
    if len == 0
        || !(plot.width.is_finite()
            && plot.width > 0.0
            && viewport.x_min_ms.is_finite()
            && viewport.x_max_ms.is_finite())
    {
        return;
    }

    let x_min_i = viewport.x_min_ms.floor() as i64;
    let x_max_i = (viewport.x_max_ms.ceil() as i64).max(x_min_i);
    let Some((start, end)) = visible_index_range(timestamps_ms, len, x_min_i, x_max_i) else {
        return;
    };

    let raw_x_span = viewport.x_max_ms - viewport.x_min_ms;
    if !(raw_x_span.is_finite() && raw_x_span > 1e-6) {
        decimate_degenerate_x_cold(probs, prob_scale, start, end, plot, y_transform, out);
        return;
    }

    let vis_len = end - start;
    let buckets = ((plot.width / bucket_px.max(1.0)).ceil() as usize).max(1);
    let max_points = buckets.saturating_mul(2);
    let scale = sanitize_prob_scale(prob_scale);
    let x_inv_span = f64::from(plot.width) / raw_x_span;
    let x_min_f = viewport.x_min_ms;
    let plot_x = plot.x;
    let plot_y = plot.y;
    let plot_h = plot.height;
    let is_logit = y_transform.scale == ChartScale::Logit;
    let y_lo = y_transform.lo;
    let y_inv_span = if (y_transform.hi - y_lo).abs() > 1e-12 {
        f64::from(plot_h) / (y_transform.hi - y_lo)
    } else {
        0.0
    };
    let map_x = |ts: i64| -> f32 { plot_x + ((ts as f64 - x_min_f) * x_inv_span) as f32 };
    let map_y = |raw_p: f32| -> f32 {
        let p = clamp_f64(f64::from(raw_p) * scale, 0.0, 1.0);
        if is_logit {
            y_transform.prob_to_y(p, plot)
        } else {
            plot_y + plot_h - ((p - y_lo) * y_inv_span) as f32
        }
    };

    if vis_len <= max_points {
        if out.capacity() < vis_len {
            out.reserve(vis_len - out.capacity());
        }
        let last_i = end - 1;
        for i in start..end {
            let x = map_x(timestamps_ms[i]);
            let y = map_y(probs[i]);
            if i != start && i != last_i {
                let is_extrema = (probs[i] >= probs[i - 1] && probs[i] >= probs[i + 1])
                    || (probs[i] <= probs[i - 1] && probs[i] <= probs[i + 1]);
                if !is_extrema
                    && let Some(&prev) = out.last()
                    && (x - prev.x.0).abs() < 1.5
                    && (y - prev.y.0).abs() < 0.6
                {
                    continue;
                }
            }
            out.push(LogicalPoint::new(px(x), px(y)));
        }
        return;
    }

    let cap_needed = buckets.saturating_mul(2) + 2;
    if out.capacity() < cap_needed {
        out.reserve(cap_needed - out.capacity());
    }

    let mut prev_emitted = usize::MAX;
    let mut bucket_start = start;
    for b in 0..buckets {
        let bucket_end = start + (((b + 1) * vis_len) / buckets);
        if bucket_start >= bucket_end {
            continue;
        }
        let first_idx = bucket_start;
        let last_idx = bucket_end - 1;
        let mut min_idx = first_idx;
        let mut max_idx = first_idx;
        let mut min_v = probs[first_idx];
        let mut max_v = probs[first_idx];

        for (offset, &v) in probs[(first_idx + 1)..=last_idx].iter().enumerate() {
            let i = first_idx + 1 + offset;
            if v < min_v {
                min_v = v;
                min_idx = i;
            }
            if v > max_v {
                max_v = v;
                max_idx = i;
            }
        }

        if b == 0 && min_idx != first_idx && max_idx != first_idx {
            out.push(LogicalPoint::new(
                px(map_x(timestamps_ms[first_idx])),
                px(map_y(probs[first_idx])),
            ));
            prev_emitted = first_idx;
        }

        let y_min = map_y(min_v);
        let y_max = map_y(max_v);

        if min_idx == max_idx || (y_max - y_min).abs() < 0.75 {
            let (pick, py) = if b + 1 == buckets {
                (last_idx, map_y(probs[last_idx]))
            } else {
                (max_idx, y_max)
            };
            if pick != prev_emitted {
                out.push(LogicalPoint::new(px(map_x(timestamps_ms[pick])), px(py)));
                prev_emitted = pick;
            }
        } else {
            let (a, ya, c, yc) = if min_idx < max_idx {
                (min_idx, y_min, max_idx, y_max)
            } else {
                (max_idx, y_max, min_idx, y_min)
            };
            if a != prev_emitted {
                out.push(LogicalPoint::new(px(map_x(timestamps_ms[a])), px(ya)));
                prev_emitted = a;
            }
            if c != prev_emitted {
                out.push(LogicalPoint::new(px(map_x(timestamps_ms[c])), px(yc)));
                prev_emitted = c;
            }
        }

        if b + 1 == buckets && last_idx != prev_emitted {
            out.push(LogicalPoint::new(
                px(map_x(timestamps_ms[last_idx])),
                px(map_y(probs[last_idx])),
            ));
            prev_emitted = last_idx;
        }
        bucket_start = bucket_end;
    }
}

pub fn expand_step_points_into(src: &[LogicalPoint], out: &mut Vec<LogicalPoint>) {
    out.clear();
    if src.is_empty() {
        return;
    }
    let needed = src.len().saturating_mul(2).saturating_sub(1);
    if out.capacity() < needed {
        out.reserve(needed - out.capacity());
    }
    out.push(src[0]);
    for w in src.windows(2) {
        let prev = w[0];
        let next = w[1];
        if (next.x.0 - prev.x.0).abs() > 1e-4 && (next.y.0 - prev.y.0).abs() > 1e-4 {
            out.push(LogicalPoint::new(next.x, prev.y));
        }
        out.push(next);
    }
}

pub fn resolve_end_pill_positions(
    pills: &mut [EndPillGeometry],
    plot_top: f32,
    plot_bottom: f32,
    pill_height: f32,
    min_gap: f32,
) {
    if pills.is_empty() {
        return;
    }
    let top = if plot_top.is_finite() { plot_top } else { 0.0 };
    let bottom = if plot_bottom.is_finite() {
        plot_bottom.max(top)
    } else {
        top
    };
    let h = if pill_height.is_finite() && pill_height > 0.0 {
        pill_height
    } else {
        END_PILL_HEIGHT_PX
    };
    let gap = if min_gap.is_finite() && min_gap >= 0.0 {
        min_gap
    } else {
        END_PILL_MIN_GAP_PX
    };
    let half_h = h * 0.5;
    let min_center = top + half_h;
    let max_center = (bottom - half_h).max(min_center);
    let stride = h + gap;

    pills.sort_by(|a, b| a.raw_y.total_cmp(&b.raw_y));
    for p in pills.iter_mut() {
        p.resolved_y = clamp_f32(p.raw_y, min_center, max_center);
    }

    for i in 1..pills.len() {
        let min_y = pills[i - 1].resolved_y + stride;
        if pills[i].resolved_y < min_y {
            pills[i].resolved_y = min_y;
        }
    }

    if let Some(last) = pills.last_mut()
        && last.resolved_y > max_center
    {
        last.resolved_y = max_center;
    }
    for i in (0..pills.len().saturating_sub(1)).rev() {
        let max_y = pills[i + 1].resolved_y - stride;
        if pills[i].resolved_y > max_y {
            pills[i].resolved_y = max_y;
        }
    }

    for p in pills.iter_mut() {
        p.resolved_y = clamp_f32(p.resolved_y, min_center, max_center);
    }
}

pub fn build_base_scene(
    series_inputs: &[SeriesSceneInput<'_>],
    viewport: &ChartViewport,
    plot: PlotRect,
    opts: &BaseSceneOptions,
    theme: &Theme,
    lang: &LanguageState,
    scratch: &mut PredictionSceneScratch,
) -> BaseScene {
    scratch.clear();
    let mut content = CanvasContent::new();

    if series_inputs.is_empty()
        || !viewport.has_data
        || !(viewport.x_min_ms.is_finite() && viewport.x_max_ms.is_finite())
        || !(plot.width.is_finite()
            && plot.width > 1.0
            && plot.height.is_finite()
            && plot.height > 1.0)
    {
        return BaseScene {
            content,
            plot,
            viewport: *viewport,
            y_transform: YScaleTransform::from_data(opts.scale, 0.0, 1.0),
            curve_style: opts.curve_style,
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            end_pills: Vec::new(),
            is_empty: true,
        };
    }

    let (mut min_p, mut max_p) = (f64::INFINITY, f64::NEG_INFINITY);
    let x_min_i = viewport.x_min_ms.floor() as i64;
    let x_max_i = (viewport.x_max_ms.ceil() as i64).max(x_min_i);
    let mut any_buffer_has_data = false;

    for input in series_inputs {
        let scale = sanitize_prob_scale(input.prob_scale);
        let ts = &input.buffer.timestamps_ms;
        let len = ts.len().min(input.buffer.probs.len());
        if len > 0 {
            any_buffer_has_data = true;
            if let Some((s, e)) = visible_index_range(ts, len, x_min_i, x_max_i) {
                if s == 0 && e == len && input.buffer.has_prob_bounds {
                    let lo_p = f64::from(input.buffer.min_prob);
                    let hi_p = f64::from(input.buffer.max_prob);
                    if lo_p.is_finite() && hi_p.is_finite() {
                        min_p = min_p.min(clamp_f64(lo_p * scale, 0.0, 1.0));
                        max_p = max_p.max(clamp_f64(hi_p * scale, 0.0, 1.0));
                    }
                } else {
                    for &raw_p in &input.buffer.probs[s..e] {
                        if let Some(p) = sanitize_scaled_prob(raw_p, scale) {
                            min_p = min_p.min(p);
                            max_p = max_p.max(p);
                        }
                    }
                }
            }
        }
        if opts.show_candles && !input.buffer.candles_f32.is_empty() {
            any_buffer_has_data = true;
            let cf = &input.buffer.candles_f32;
            let cs = cf.partition_point(|c| c.ts_ms < x_min_i);
            let ce = cf.partition_point(|c| c.ts_ms <= x_max_i);
            for c in &cf[cs..ce] {
                let lo = f64::from(c.low);
                if lo.is_finite() {
                    min_p = min_p.min(clamp_f64(lo * scale, 0.0, 1.0));
                }
                let hi = f64::from(c.high);
                if hi.is_finite() {
                    max_p = max_p.max(clamp_f64(hi * scale, 0.0, 1.0));
                }
            }
        }
    }

    if !any_buffer_has_data {
        return BaseScene {
            content,
            plot,
            viewport: *viewport,
            y_transform: YScaleTransform::from_data(opts.scale, 0.0, 1.0),
            curve_style: opts.curve_style,
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            end_pills: Vec::new(),
            is_empty: true,
        };
    }

    let y_transform = if min_p.is_finite() && max_p.is_finite() {
        YScaleTransform::from_data(opts.scale, min_p, max_p)
    } else {
        YScaleTransform::from_data(opts.scale, 0.0, 1.0)
    };
    let y_ticks = y_transform.generate_ticks(plot, opts.unit);

    scratch.grid_ys.clear();
    for t in &y_ticks {
        scratch.grid_ys.push(t.y);
    }
    push_horizontal_grid(
        &mut content,
        &mut scratch.layer_pool,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        false,
    );

    if opts.show_midline_50 {
        let mid_y = y_transform.prob_to_y(MIDLINE_PROB, plot);
        if mid_y >= plot.y && mid_y <= plot.y + plot.height {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(plot.x), px(mid_y)),
                        LogicalPoint::new(px(plot.x + plot.width), px(mid_y)),
                    ],
                    px(1.0),
                    theme.palette.divider,
                )
                .with_dash(4.0, 4.0),
            );
        }
    }

    if opts.show_bid_ask_guides
        && let Some((bid, ask)) = opts.bid_ask
    {
        if bid.is_finite() && (0.0..=1.0).contains(&bid) {
            let bid_y = y_transform.prob_to_y(bid, plot);
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(plot.x), px(bid_y)),
                        LogicalPoint::new(px(plot.x + plot.width), px(bid_y)),
                    ],
                    px(1.0),
                    theme.palette.market_up.with_opacity(0.65),
                )
                .with_dash(3.0, 3.0),
            );
        }
        if ask.is_finite() && (0.0..=1.0).contains(&ask) {
            let ask_y = y_transform.prob_to_y(ask, plot);
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(plot.x), px(ask_y)),
                        LogicalPoint::new(px(plot.x + plot.width), px(ask_y)),
                    ],
                    px(1.0),
                    theme.palette.market_down.with_opacity(0.65),
                )
                .with_dash(3.0, 3.0),
            );
        }
    }

    if let Some(primary) = series_inputs.first()
        && !primary.buffer.candles_f32.is_empty()
    {
        let scale = if primary.prob_scale.is_finite() && primary.prob_scale > 0.0 {
            primary.prob_scale
        } else {
            1.0
        };
        let candles = &primary.buffer.candles_f32;
        let vis_start = candles.partition_point(|c| c.ts_ms < x_min_i);
        let vis_end = candles.partition_point(|c| c.ts_ms <= x_max_i);
        let vis_slice = &candles[vis_start..vis_end];

        if !vis_slice.is_empty() {
            let bar_w = if vis_slice.len() >= 2 {
                let dx = (plot.width / (vis_slice.len() as f32)) * 0.68;
                clamp_f32(dx, 2.0, 14.0)
            } else {
                8.0
            };

            if opts.show_volume {
                let mut max_vol = 0.0f64;
                for c in vis_slice {
                    let v = f64::from(c.volume);
                    if v.is_finite() && v > max_vol {
                        max_vol = v;
                    }
                }
                if max_vol > 0.0 {
                    let inv_max_vol = 1.0 / max_vol;
                    let base_y = plot.y + plot.height;
                    let max_h = plot.height * VOLUME_BAND_HEIGHT_FRAC;
                    let up_col = theme.palette.market_up.with_opacity(0.26);
                    let down_col = theme.palette.market_down.with_opacity(0.26);
                    scratch.volume_bars.clear();
                    for c in vis_slice {
                        let vol = f64::from(c.volume);
                        if !(vol.is_finite() && vol > 0.0) {
                            continue;
                        }
                        let frac = clamp_f64(vol * inv_max_vol, 0.0, 1.0) as f32;
                        let h = (frac * max_h).max(1.0);
                        let xc = viewport.ts_to_x(c.ts_ms, plot);
                        let col = if c.close >= c.open { up_col } else { down_col };
                        scratch.volume_bars.push(BarInstance::volume_bar(
                            xc,
                            bar_w,
                            base_y - h,
                            base_y,
                            col,
                        ));
                    }
                    if !scratch.volume_bars.is_empty() {
                        content.push_bars(scratch.volume_bars.clone());
                    }
                }
            }

            if opts.show_candles {
                scratch.bars.clear();
                let up_col = theme.palette.market_up;
                let down_col = theme.palette.market_down;
                for c in vis_slice {
                    let (o, h, l, cl) = (
                        f64::from(c.open),
                        f64::from(c.high),
                        f64::from(c.low),
                        f64::from(c.close),
                    );
                    if !(o.is_finite() && h.is_finite() && l.is_finite() && cl.is_finite()) {
                        continue;
                    }
                    let xc = viewport.ts_to_x(c.ts_ms, plot);
                    let oy = y_transform.prob_to_y(clamp_f64(o * scale, 0.0, 1.0), plot);
                    let cy = y_transform.prob_to_y(clamp_f64(cl * scale, 0.0, 1.0), plot);
                    let hy = y_transform.prob_to_y(clamp_f64(h * scale, 0.0, 1.0), plot);
                    let ly = y_transform.prob_to_y(clamp_f64(l * scale, 0.0, 1.0), plot);
                    let col = if cl >= o { up_col } else { down_col };
                    scratch
                        .bars
                        .push(BarInstance::candle(xc, bar_w, oy, cy, hy, ly, col));
                }
                if !scratch.bars.is_empty() {
                    content.push_bars(scratch.bars.clone());
                }
            }
        }
    }

    let single_series = series_inputs.len() == 1;
    let bucket_px = if series_inputs.len() >= 3 { 4.5 } else { 3.0 };
    let mut end_pills = Vec::with_capacity(series_inputs.len());
    scratch.discs.clear();

    for input in series_inputs {
        let color = theme.series_color(usize::from(input.color_slot));
        decimate_series_with_step_into(
            &input.buffer.timestamps_ms,
            &input.buffer.probs,
            input.prob_scale,
            &DecimateTarget {
                viewport,
                plot,
                y_transform: &y_transform,
                bucket_px,
            },
            &mut scratch.decimated_pts,
        );
        if scratch.decimated_pts.is_empty() {
            continue;
        }

        let curve_pts: &[LogicalPoint] = match opts.curve_style {
            CurveStyle::Linear => &scratch.decimated_pts,
            CurveStyle::Step => {
                expand_step_points_into(&scratch.decimated_pts, &mut scratch.step_pts);
                &scratch.step_pts
            }
        };

        if single_series && opts.show_area && !opts.show_candles && curve_pts.len() >= 2 {
            let mesh = ColoredMesh::area_strip(
                curve_pts,
                plot.y + plot.height,
                color.with_opacity(0.22),
                color.with_opacity(0.0),
            );
            content.push_mesh(mesh);
        }

        if curve_pts.len() >= 2 {
            let mut line = PolylineLayer::new(curve_pts.to_vec(), px(1.75), color);
            if single_series {
                line = line.with_glow(theme.palette.glow.line_width, theme.palette.glow.line_alpha);
            }
            content.push_polyline(line);
        }

        let len = input
            .buffer
            .timestamps_ms
            .len()
            .min(input.buffer.probs.len());
        if len > 0 {
            let last_ts = input.buffer.timestamps_ms[len - 1];
            if (last_ts as f64) <= viewport.x_max_ms + 1.0 {
                if let Some(last_pt) = scratch.decimated_pts.last().copied() {
                    scratch
                        .discs
                        .push(DiscInstance::new(last_pt, 3.0, color).with_glow(
                            theme.palette.glow.beacon_width,
                            theme.palette.glow.beacon_alpha,
                        ));
                    if let Some(latest_p) =
                        sanitize_scaled_prob(input.buffer.probs[len - 1], input.prob_scale)
                    {
                        end_pills.push(EndPillGeometry {
                            leg: input.leg.clone(),
                            label: input.label.clone(),
                            value_label: format_odds(latest_p, opts.unit),
                            color,
                            raw_y: last_pt.y.0,
                            resolved_y: last_pt.y.0,
                        });
                    }
                }
            } else {
                let edge_ts = viewport.x_max_ms.round() as i64;
                let sample_ctx = CurveSampleCtx {
                    viewport,
                    plot,
                    y_transform: &y_transform,
                    curve_style: opts.curve_style,
                };
                if let Some(edge) = sample_series_at_ts(
                    &input.buffer.timestamps_ms[..len],
                    &input.buffer.probs[..len],
                    input.prob_scale,
                    edge_ts,
                    sample_ctx,
                ) {
                    end_pills.push(EndPillGeometry {
                        leg: input.leg.clone(),
                        label: input.label.clone(),
                        value_label: format_odds(edge.prob, opts.unit),
                        color,
                        raw_y: edge.point_y,
                        resolved_y: edge.point_y,
                    });
                }
            }
        }
    }

    if !scratch.discs.is_empty() {
        content.push_discs(scratch.discs.clone());
    }

    let max_fit_pills = if plot.height.is_finite() && plot.height > 0.0 {
        (((plot.height + END_PILL_MIN_GAP_PX) / (END_PILL_HEIGHT_PX + END_PILL_MIN_GAP_PX)).floor()
            as usize)
            .max(1)
    } else {
        1
    };
    if end_pills.len() > max_fit_pills {
        end_pills.truncate(max_fit_pills);
    }

    resolve_end_pill_positions(
        &mut end_pills,
        plot.y,
        plot.y + plot.height,
        END_PILL_HEIGHT_PX,
        END_PILL_MIN_GAP_PX,
    );

    let x_ticks = build_local_x_ticks(
        viewport,
        plot,
        opts.utc_offset,
        lang,
        &mut scratch.x_tick_cache,
    );

    BaseScene {
        content,
        plot,
        viewport: *viewport,
        y_transform,
        curve_style: opts.curve_style,
        y_ticks,
        x_ticks,
        end_pills,
        is_empty: false,
    }
}

fn format_x_tick_cached(
    ts_ms: i64,
    span_i: i64,
    utc_offset: UtcOffset,
    lang: &LanguageState,
    cache: &mut Vec<((i64, u8, i32, i18n::locale::Locale), SmolStr)>,
) -> SmolStr {
    const HOURS_36_MS: i64 = 36 * 3_600_000;
    const DAYS_180_MS: i64 = 180 * 86_400_000;
    let abs_span = span_i.abs();
    let span_bucket = if abs_span <= HOURS_36_MS {
        0u8
    } else if abs_span <= DAYS_180_MS {
        1u8
    } else {
        2u8
    };
    let key = (
        ts_ms,
        span_bucket,
        utc_offset.whole_seconds(),
        lang.current(),
    );
    if let Some((_, lbl)) = cache.iter().find(|(k, _)| *k == key) {
        return lbl.clone();
    }
    let lbl = format_local_axis_tick(ts_ms, span_i, utc_offset, lang);
    if cache.len() >= 32 {
        cache.remove(0);
    }
    cache.push((key, lbl.clone()));
    lbl
}

fn build_local_x_ticks(
    viewport: &ChartViewport,
    plot: PlotRect,
    utc_offset: UtcOffset,
    lang: &LanguageState,
    cache: &mut Vec<((i64, u8, i32, i18n::locale::Locale), SmolStr)>,
) -> Vec<XTick> {
    const NICE_STEPS_MS: [i64; 14] = [
        60_000,
        5 * 60_000,
        15 * 60_000,
        30 * 60_000,
        3_600_000,
        2 * 3_600_000,
        4 * 3_600_000,
        6 * 3_600_000,
        12 * 3_600_000,
        86_400_000,
        2 * 86_400_000,
        7 * 86_400_000,
        14 * 86_400_000,
        30 * 86_400_000,
    ];
    if !viewport.has_data || !(plot.width.is_finite() && plot.width > 16.0) {
        return Vec::new();
    }
    let span = viewport.span_ms();
    if !(span.is_finite() && span > 1.0) {
        return Vec::new();
    }
    let max_ticks = ((plot.width / MIN_X_TICK_SPACING_PX).floor() as usize).clamp(2, 8);
    let span_i = span.round() as i64;
    let min_step = (span / (max_ticks as f64)).max(1.0);
    let chosen_step = NICE_STEPS_MS
        .iter()
        .copied()
        .find(|&s| (s as f64) >= min_step);

    if let Some(step) = chosen_step {
        let offset_ms = i64::from(utc_offset.whole_seconds()) * 1_000;
        let lo_local = (viewport.x_min_ms.ceil() as i64).saturating_add(offset_ms);
        let hi_local = (viewport.x_max_ms.floor() as i64).saturating_add(offset_ms);
        let first_local = lo_local.div_euclid(step).saturating_mul(step);
        let mut cur_local = if first_local < lo_local {
            first_local.saturating_add(step)
        } else {
            first_local
        };
        let mut out = Vec::with_capacity(max_ticks);
        while cur_local <= hi_local && out.len() < max_ticks {
            let ts_ms = cur_local.saturating_sub(offset_ms);
            let x = viewport.ts_to_x(ts_ms, plot);
            let label = format_x_tick_cached(ts_ms, span_i, utc_offset, lang, cache);
            out.push(XTick { x, label });
            cur_local = cur_local.saturating_add(step);
        }
        if !out.is_empty() {
            return out;
        }
    }

    let mut out = Vec::with_capacity(max_ticks);
    for i in 0..max_ticks {
        let frac = if max_ticks == 1 {
            0.5
        } else {
            (i as f64 + 0.5) / (max_ticks as f64)
        };
        let ts_ms = (viewport.x_min_ms + frac * span).round() as i64;
        let x = viewport.ts_to_x(ts_ms, plot);
        let label = format_x_tick_cached(ts_ms, span_i, utc_offset, lang, cache);
        out.push(XTick { x, label });
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct HoverSeriesSample {
    pub leg: PredictionLegRef,
    pub label: SmolStr,
    pub color: Color,
    pub prob: f64,
    pub formatted_value: SmolStr,
    pub point_y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeRulerAnchor {
    pub ts_ms: i64,
    pub prob: f64,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeRulerEval {
    pub start_ts_ms: i64,
    pub end_ts_ms: i64,
    pub start_prob: f64,
    pub end_prob: f64,
    pub delta_pp: f64,
    pub duration_ms: i64,
    pub annualized_pp_per_day: Option<f64>,
    pub start_x: f32,
    pub end_x: f32,
    pub start_y: f32,
    pub end_y: f32,
}

#[derive(Clone, Debug)]
pub struct HoverEval {
    pub snapped_x: f32,
    pub snapped_ts_ms: i64,
    pub cursor_y: f32,
    pub cursor_prob: f64,
    pub future_dimming_x: Option<f32>,
    pub series_values: Vec<HoverSeriesSample>,
    pub ruler: Option<RangeRulerEval>,
    pub hover_content: CanvasContent,
    pub x_pill_label: SmolStr,
    pub y_pill_label: SmolStr,
}

pub fn evaluate_hover(
    series_inputs: &[SeriesSceneInput<'_>],
    base: &BaseScene,
    cursor_x: f32,
    cursor_y: f32,
    future_dimming: bool,
    ruler_anchor: Option<RangeRulerAnchor>,
    unit: OddsUnit,
    utc_offset: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
) -> Option<HoverEval> {
    if base.is_empty || series_inputs.is_empty() || !cursor_x.is_finite() || !cursor_y.is_finite() {
        return None;
    }
    let plot = base.plot;
    if !(plot.x.is_finite()
        && plot.y.is_finite()
        && plot.width.is_finite()
        && plot.width > 0.0
        && plot.height.is_finite()
        && plot.height > 0.0)
    {
        return None;
    }
    let clamped_y = clamp_f32(cursor_y, plot.y, plot.y + plot.height);
    let snapped_ts_ms = snap_hover_timestamp(
        series_inputs.iter().map(|i| {
            let n = i.buffer.timestamps_ms.len().min(i.buffer.probs.len());
            &i.buffer.timestamps_ms[..n]
        }),
        &base.viewport,
        plot,
        cursor_x,
    )?;

    let snapped_x = clamp_f32(
        base.viewport.ts_to_x(snapped_ts_ms, plot),
        plot.x,
        plot.x + plot.width,
    );
    let cursor_prob = base.y_transform.y_to_prob(clamped_y, plot);

    let mut hover_content = CanvasContent::new();

    let future_dimming_x = if future_dimming {
        let right = plot.x + plot.width;
        if right > snapped_x + 0.5 {
            hover_content.push_mesh(rect_mesh(
                snapped_x,
                plot.y,
                right,
                plot.y + plot.height,
                theme.palette.scrim.with_opacity(0.35),
            ));
        }
        Some(snapped_x)
    } else {
        None
    };

    let sample_ctx = CurveSampleCtx {
        viewport: &base.viewport,
        plot,
        y_transform: &base.y_transform,
        curve_style: base.curve_style,
    };
    let mut series_values = Vec::with_capacity(series_inputs.len());
    let mut discs = Vec::with_capacity(series_inputs.len());
    for input in series_inputs {
        let Some(sample) = sample_series_at_ts(
            &input.buffer.timestamps_ms,
            &input.buffer.probs,
            input.prob_scale,
            snapped_ts_ms,
            sample_ctx,
        ) else {
            continue;
        };
        let color = theme.series_color(usize::from(input.color_slot));
        discs.push(DiscInstance::new(
            LogicalPoint::new(px(snapped_x), px(sample.point_y)),
            4.0,
            color,
        ));
        series_values.push(HoverSeriesSample {
            leg: input.leg.clone(),
            label: input.label.clone(),
            color,
            prob: sample.prob,
            formatted_value: format_odds(sample.prob, unit),
            point_y: sample.point_y,
        });
    }

    let ruler = ruler_anchor.map(|anchor| {
        let end_prob = series_values
            .first()
            .map_or(cursor_prob, |sample| sample.prob);
        let end_y = series_values
            .first()
            .map_or(clamped_y, |sample| sample.point_y);
        let delta_pp = (end_prob - anchor.prob) * 100.0;
        let duration_ms = snapped_ts_ms.saturating_sub(anchor.ts_ms);
        let days = (duration_ms.abs() as f64) / 86_400_000.0;
        let annualized_pp_per_day = if days > 1e-4 {
            let rate = delta_pp / days;
            rate.is_finite().then_some(rate)
        } else {
            None
        };
        let rx0 = anchor.x.min(snapped_x);
        let rx1 = anchor.x.max(snapped_x);
        let shade_color = if delta_pp >= 0.0 {
            theme.palette.market_up.with_opacity(0.14)
        } else {
            theme.palette.market_down.with_opacity(0.14)
        };
        let line_color = if delta_pp >= 0.0 {
            theme.palette.market_up
        } else {
            theme.palette.market_down
        };
        if rx1 > rx0 + 0.5 {
            hover_content.push_mesh(rect_mesh(
                rx0,
                plot.y,
                rx1,
                plot.y + plot.height,
                shade_color,
            ));
        }
        hover_content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(anchor.x), px(anchor.y)),
                    LogicalPoint::new(px(snapped_x), px(end_y)),
                ],
                px(1.5),
                line_color,
            )
            .with_dash(4.0, 3.0),
        );
        RangeRulerEval {
            start_ts_ms: anchor.ts_ms,
            end_ts_ms: snapped_ts_ms,
            start_prob: anchor.prob,
            end_prob,
            delta_pp,
            duration_ms,
            annualized_pp_per_day,
            start_x: anchor.x,
            end_x: snapped_x,
            start_y: anchor.y,
            end_y,
        }
    });

    let mut crosshair_pool = LayerPool::new();
    push_vertical_crosshair(
        &mut hover_content,
        &mut crosshair_pool,
        plot,
        snapped_x,
        theme.palette.text_dim,
    );
    if !discs.is_empty() {
        hover_content.push_discs(discs);
    }

    let x_pill_label = format_local_hover_timestamp(snapped_ts_ms, utc_offset, lang);
    let y_pill_label = format_odds(cursor_prob, unit);

    Some(HoverEval {
        snapped_x,
        snapped_ts_ms,
        cursor_y: clamped_y,
        cursor_prob,
        future_dimming_x,
        series_values,
        ruler,
        hover_content,
        x_pill_label,
        y_pill_label,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct DistributionMarker {
    pub x: f32,
    pub label: SmolStr,
    pub value_label: SmolStr,
    pub color: Color,
}

#[derive(Clone, Debug)]
pub struct DistributionScene {
    pub content: CanvasContent,
    pub plot: PlotRect,
    pub x_ticks: Vec<XTick>,
    pub left_y_ticks: Vec<AxisTick>,
    pub right_y_ticks: Vec<AxisTick>,
    pub ev_marker: Option<DistributionMarker>,
    pub quantile_markers: [Option<DistributionMarker>; 3],
    pub has_24h_comparison: bool,
    pub is_empty: bool,
}

pub fn build_distribution_scene(
    dist: Option<&ImpliedDistribution>,
    plot: PlotRect,
    theme: &Theme,
    scratch: &mut PredictionSceneScratch,
) -> DistributionScene {
    scratch.clear();
    let mut content = CanvasContent::new();
    let Some(dist) = dist else {
        return DistributionScene {
            content,
            plot,
            x_ticks: Vec::new(),
            left_y_ticks: Vec::new(),
            right_y_ticks: Vec::new(),
            ev_marker: None,
            quantile_markers: [None, None, None],
            has_24h_comparison: false,
            is_empty: true,
        };
    };

    if dist.buckets.is_empty()
        || !(plot.width.is_finite()
            && plot.width > 1.0
            && plot.height.is_finite()
            && plot.height > 1.0)
    {
        return DistributionScene {
            content,
            plot,
            x_ticks: Vec::new(),
            left_y_ticks: Vec::new(),
            right_y_ticks: Vec::new(),
            ev_marker: None,
            quantile_markers: [None, None, None],
            has_24h_comparison: false,
            is_empty: true,
        };
    }

    let n = dist.buckets.len();
    let max_pdf = dist
        .buckets
        .iter()
        .map(|b| b.pdf.max(b.pdf_24h_ago.unwrap_or(0.0)))
        .fold(0.0f64, f64::max)
        .max(0.05);
    let pdf_top = (max_pdf * 1.15).min(1.0);

    let left_scale = compute_nice_scale(0.0, pdf_top * 100.0, 4, AxisScale::Linear);
    let left_y_ticks: Vec<AxisTick> = left_scale
        .ticks
        .iter()
        .map(|&pct| {
            let p = pct * 0.01;
            AxisTick {
                y: plot.value_to_y_linear(p, 0.0, pdf_top),
                label: format_odds_axis(p, OddsUnit::Percent),
            }
        })
        .collect();
    let right_y_ticks: Vec<AxisTick> = [0.0, 0.25, 0.50, 0.75, 1.0]
        .iter()
        .map(|&p| AxisTick {
            y: plot.value_to_y_linear(p, 0.0, 1.0),
            label: format_odds_axis(p, OddsUnit::Percent),
        })
        .collect();

    scratch.grid_ys.clear();
    for t in &right_y_ticks {
        scratch.grid_ys.push(t.y);
    }
    push_horizontal_grid(
        &mut content,
        &mut scratch.layer_pool,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        false,
    );

    let slot_w = plot.width / (n as f32);
    let bar_w = clamp_f32(slot_w * 0.56, 3.0, 36.0);
    let base_y = plot.y + plot.height;
    let has_24h_comparison = dist.buckets.iter().all(|b| b.pdf_24h_ago.is_some());

    scratch.bars.clear();
    let mut cdf_pts = Vec::with_capacity(n);
    let mut cdf_24h_pts = Vec::with_capacity(n);
    let mut x_ticks = Vec::with_capacity(n);

    for (idx, bucket) in dist.buckets.iter().enumerate() {
        let xc = plot.index_to_x(idx, n);
        if has_24h_comparison && let Some(p24) = bucket.pdf_24h_ago {
            let y24 = plot.value_to_y_linear(p24, 0.0, pdf_top);
            scratch.bars.push(BarInstance::volume_bar(
                xc - bar_w * 0.18,
                (bar_w * 0.55).max(2.0),
                y24,
                base_y,
                theme.palette.text_dim.with_opacity(0.45),
            ));
        }
        let y_pdf = plot.value_to_y_linear(bucket.pdf, 0.0, pdf_top);
        let pdf_x = if has_24h_comparison {
            xc + bar_w * 0.14
        } else {
            xc
        };
        let pdf_w = if has_24h_comparison {
            (bar_w * 0.65).max(2.0)
        } else {
            bar_w
        };
        scratch.bars.push(BarInstance::volume_bar(
            pdf_x,
            pdf_w,
            y_pdf,
            base_y,
            theme.series_color(0).with_opacity(0.75),
        ));

        let y_cdf = plot.value_to_y_linear(bucket.cdf, 0.0, 1.0);
        cdf_pts.push(LogicalPoint::new(px(xc), px(y_cdf)));
        if let Some(c24) = bucket.cdf_24h_ago {
            let y_c24 = plot.value_to_y_linear(c24, 0.0, 1.0);
            cdf_24h_pts.push(LogicalPoint::new(px(xc), px(y_c24)));
        }

        x_ticks.push(XTick {
            x: xc,
            label: bucket.label.clone(),
        });
    }

    if !scratch.bars.is_empty() {
        content.push_bars(scratch.bars.clone());
    }
    if cdf_24h_pts.len() >= 2 {
        content.push_polyline(
            PolylineLayer::new(
                cdf_24h_pts,
                px(1.25),
                theme.palette.text_muted.with_opacity(0.65),
            )
            .with_dash(3.0, 3.0),
        );
    }
    if cdf_pts.len() >= 2 {
        content.push_polyline(PolylineLayer::new(cdf_pts, px(2.0), theme.series_color(1)));
    }

    let ev_x = map_strike_to_x(dist, dist.expected_value, plot);
    content.push_polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(ev_x), px(plot.y)),
                LogicalPoint::new(px(ev_x), px(base_y)),
            ],
            px(1.5),
            theme.palette.accent,
        )
        .with_dash(4.0, 2.0),
    );
    let ev_marker = Some(DistributionMarker {
        x: ev_x,
        label: SmolStr::new_static("EV"),
        value_label: format_strike_value(dist.expected_value, dist.unit),
        color: theme.palette.accent,
    });

    let q_specs = [
        ("P25", dist.p25, theme.palette.text_secondary),
        ("P50", dist.p50, theme.palette.info),
        ("P75", dist.p75, theme.palette.text_secondary),
    ];
    let mut quantile_markers: [Option<DistributionMarker>; 3] = [None, None, None];
    for (i, (tag, val, col)) in q_specs.into_iter().enumerate() {
        let qx = map_strike_to_x(dist, val, plot);
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(qx), px(plot.y)),
                    LogicalPoint::new(px(qx), px(base_y)),
                ],
                px(1.0),
                col.with_opacity(0.65),
            )
            .with_dash(2.0, 3.0),
        );
        quantile_markers[i] = Some(DistributionMarker {
            x: qx,
            label: SmolStr::new_static(tag),
            value_label: format_strike_value(val, dist.unit),
            color: col,
        });
    }

    DistributionScene {
        content,
        plot,
        x_ticks,
        left_y_ticks,
        right_y_ticks,
        ev_marker,
        quantile_markers,
        has_24h_comparison,
        is_empty: false,
    }
}

fn map_strike_to_x(dist: &ImpliedDistribution, value: f64, plot: PlotRect) -> f32 {
    let n = dist.buckets.len();
    if n <= 1 {
        return plot.x + plot.width * 0.5;
    }
    let first = dist.buckets[0].strike_value;
    let last = dist.buckets[n - 1].strike_value;
    if value <= first {
        return plot.index_to_x(0, n);
    }
    if value >= last {
        return plot.index_to_x(n - 1, n);
    }
    for i in 0..(n - 1) {
        let a = dist.buckets[i].strike_value;
        let b = dist.buckets[i + 1].strike_value;
        if value >= a && value <= b {
            let frac = if (b - a).abs() > 1e-12 {
                clamp_f64((value - a) / (b - a), 0.0, 1.0) as f32
            } else {
                0.0
            };
            let xa = plot.index_to_x(i, n);
            let xb = plot.index_to_x(i + 1, n);
            return xa + frac * (xb - xa);
        }
    }
    plot.index_to_x(n - 1, n)
}

#[derive(Clone, Debug)]
pub struct DepthScene {
    pub content: CanvasContent,
    pub plot: PlotRect,
    pub x_ticks: Vec<XTick>,
    pub y_ticks: Vec<AxisTick>,
    pub bid_2pp_x: Option<f32>,
    pub ask_2pp_x: Option<f32>,
    pub mid_x: Option<f32>,
    pub is_empty: bool,
}

pub fn build_depth_scene(
    book: &GroupedBookSnapshot,
    plot: PlotRect,
    unit: OddsUnit,
    theme: &Theme,
    scratch: &mut PredictionSceneScratch,
) -> DepthScene {
    scratch.clear();
    let mut content = CanvasContent::new();

    if book.is_empty
        || (book.bid_prices.is_empty() && book.ask_prices.is_empty())
        || !(plot.width.is_finite()
            && plot.width > 1.0
            && plot.height.is_finite()
            && plot.height > 1.0)
    {
        return DepthScene {
            content,
            plot,
            x_ticks: Vec::new(),
            y_ticks: Vec::new(),
            bid_2pp_x: None,
            ask_2pp_x: None,
            mid_x: None,
            is_empty: true,
        };
    }

    let mut min_px = f64::INFINITY;
    let mut max_px = f64::NEG_INFINITY;
    let mut max_notional = 0.0f64;

    for (&p, &n) in book.bid_prices.iter().zip(book.bid_cum_notional.iter()) {
        if p.is_finite() {
            min_px = min_px.min(p);
            max_px = max_px.max(p);
        }
        if n.is_finite() {
            max_notional = max_notional.max(n);
        }
    }
    for (&p, &n) in book.ask_prices.iter().zip(book.ask_cum_notional.iter()) {
        if p.is_finite() {
            min_px = min_px.min(p);
            max_px = max_px.max(p);
        }
        if n.is_finite() {
            max_notional = max_notional.max(n);
        }
    }

    if !(min_px.is_finite() && max_px.is_finite() && max_notional.is_finite() && max_notional > 0.0)
    {
        return DepthScene {
            content,
            plot,
            x_ticks: Vec::new(),
            y_ticks: Vec::new(),
            bid_2pp_x: None,
            ask_2pp_x: None,
            mid_x: None,
            is_empty: true,
        };
    }

    if (max_px - min_px).abs() < 0.01 {
        let mid = 0.5 * (min_px + max_px);
        min_px = clamp_f64(mid - 0.05, 0.0, 1.0);
        max_px = clamp_f64(mid + 0.05, min_px + 0.01, 1.0);
    }
    let y_max = max_notional * 1.1;
    let base_y = plot.y + plot.height;
    let px_to_x = |price: f64| -> f32 {
        let norm = clamp_f64((price - min_px) / (max_px - min_px).max(1e-9), 0.0, 1.0) as f32;
        plot.x + norm * plot.width
    };

    let y_scale = compute_nice_scale(0.0, y_max, 4, AxisScale::Linear);
    let y_ticks: Vec<AxisTick> = y_scale
        .ticks
        .iter()
        .filter(|&&v| v >= 0.0 && v <= y_max + 1e-6)
        .map(|&v| AxisTick {
            y: plot.value_to_y_linear(v, 0.0, y_max),
            label: format_compact_usd(v),
        })
        .collect();
    scratch.grid_ys.clear();
    for t in &y_ticks {
        scratch.grid_ys.push(t.y);
    }
    push_horizontal_grid(
        &mut content,
        &mut scratch.layer_pool,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        false,
    );

    if !book.bid_prices.is_empty() {
        scratch.depth_bid_pts.clear();
        for (&p, &cum_n) in book
            .bid_prices
            .iter()
            .zip(book.bid_cum_notional.iter())
            .rev()
        {
            scratch.depth_bid_pts.push(LogicalPoint::new(
                px(px_to_x(p)),
                px(plot.value_to_y_linear(cum_n, 0.0, y_max)),
            ));
        }
        expand_step_points_into(&scratch.depth_bid_pts, &mut scratch.step_pts);
        if scratch.step_pts.len() >= 2 {
            content.push_mesh(ColoredMesh::area_strip(
                &scratch.step_pts,
                base_y,
                theme.palette.market_up.with_opacity(0.24),
                theme.palette.market_up.with_opacity(0.02),
            ));
            content.push_polyline(
                PolylineLayer::new(scratch.step_pts.clone(), px(1.75), theme.palette.market_up)
                    .with_glow(
                        theme.palette.glow.depth_width,
                        theme.palette.glow.depth_alpha,
                    ),
            );
        }
    }

    if !book.ask_prices.is_empty() {
        scratch.depth_ask_pts.clear();
        for (&p, &cum_n) in book.ask_prices.iter().zip(book.ask_cum_notional.iter()) {
            scratch.depth_ask_pts.push(LogicalPoint::new(
                px(px_to_x(p)),
                px(plot.value_to_y_linear(cum_n, 0.0, y_max)),
            ));
        }
        expand_step_points_into(&scratch.depth_ask_pts, &mut scratch.step_pts);
        if scratch.step_pts.len() >= 2 {
            content.push_mesh(ColoredMesh::area_strip(
                &scratch.step_pts,
                base_y,
                theme.palette.market_down.with_opacity(0.24),
                theme.palette.market_down.with_opacity(0.02),
            ));
            content.push_polyline(
                PolylineLayer::new(
                    scratch.step_pts.clone(),
                    px(1.75),
                    theme.palette.market_down,
                )
                .with_glow(
                    theme.palette.glow.depth_width,
                    theme.palette.glow.depth_alpha,
                ),
            );
        }
    }

    let (mid_x, bid_2pp_x, ask_2pp_x) = if let Some(mid) = book.mid.filter(|m| m.is_finite()) {
        let mx = px_to_x(mid);
        let b2_px = clamp_f64(mid - DEPTH_BAND_PP, LOGIT_PROB_MIN, LOGIT_PROB_MAX);
        let a2_px = clamp_f64(mid + DEPTH_BAND_PP, LOGIT_PROB_MIN, LOGIT_PROB_MAX);
        let b2x = (b2_px >= min_px && b2_px <= max_px).then(|| px_to_x(b2_px));
        let a2x = (a2_px >= min_px && a2_px <= max_px).then(|| px_to_x(a2_px));

        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(mx), px(plot.y)),
                    LogicalPoint::new(px(mx), px(base_y)),
                ],
                px(1.0),
                theme.palette.divider,
            )
            .with_dash(2.0, 3.0),
        );
        if let Some(bx) = b2x {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(bx), px(plot.y)),
                        LogicalPoint::new(px(bx), px(base_y)),
                    ],
                    px(1.0),
                    theme.palette.market_up.with_opacity(0.55),
                )
                .with_dash(3.0, 3.0),
            );
        }
        if let Some(ax) = a2x {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(ax), px(plot.y)),
                        LogicalPoint::new(px(ax), px(base_y)),
                    ],
                    px(1.0),
                    theme.palette.market_down.with_opacity(0.55),
                )
                .with_dash(3.0, 3.0),
            );
        }
        (Some(mx), b2x, a2x)
    } else {
        (None, None, None)
    };

    let x_scale = compute_nice_scale(min_px * 100.0, max_px * 100.0, 5, AxisScale::Linear);
    let x_ticks: Vec<XTick> = x_scale
        .ticks
        .into_iter()
        .map(|pct| pct * 0.01)
        .filter(|&p| p >= min_px - 1e-6 && p <= max_px + 1e-6)
        .map(|p| XTick {
            x: px_to_x(p),
            label: format_odds_axis(p, unit),
        })
        .collect();

    DepthScene {
        content,
        plot,
        x_ticks,
        y_ticks,
        bid_2pp_x,
        ask_2pp_x,
        mid_x,
        is_empty: false,
    }
}

fn rect_mesh(x0: f32, y0: f32, x1: f32, y1: f32, color: Color) -> ColoredMesh {
    ColoredMesh {
        vertices: vec![
            ColoredVertex::new(x0, y0, color),
            ColoredVertex::new(x1, y0, color),
            ColoredVertex::new(x1, y1, color),
            ColoredVertex::new(x0, y1, color),
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
    }
}
