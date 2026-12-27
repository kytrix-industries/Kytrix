use market_model::prediction::PredictionLegRef;
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::{BarInstance, ChartContent, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    finance::plot_frame::{
        PlotRect, compute_nice_scale, push_horizontal_grid, push_vertical_crosshair,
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
pub const MIN_X_TICK_SPACING_PX: f32 = 76.0;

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
        plot.value_to_y(val, self.lo, self.hi)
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
        if !(plot.height.is_finite() && plot.height > 12.0) {
            return Vec::new();
        }
        match self.scale {
            ChartScale::ZeroToHundred => {
                const LEVELS: [f64; 5] = [0.0, 0.25, 0.50, 0.75, 1.0];
                LEVELS
                    .iter()
                    .map(|&p| AxisTick {
                        y: self.prob_to_y(p, plot),
                        label: format_odds_axis(p, unit),
                    })
                    .collect()
            }
            ChartScale::Auto => {
                let nice = compute_nice_scale(self.lo * 100.0, self.hi * 100.0, 5);
                nice.ticks
                    .into_iter()
                    .map(|pct| pct * 0.01)
                    .filter(|&p| {
                        p >= self.lo - 1e-6 && p <= self.hi + 1e-6 && (0.0..=1.0).contains(&p)
                    })
                    .map(|p| AxisTick {
                        y: self.prob_to_y(p, plot),
                        label: format_odds_axis(p, unit),
                    })
                    .collect()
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
                        && (prev_y - y).abs() < 22.0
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
    pub content: ChartContent,
    pub plot: PlotRect,
    pub viewport: ChartViewport,
    pub y_transform: YScaleTransform,
    pub y_ticks: Vec<AxisTick>,
    pub x_ticks: Vec<XTick>,
    pub end_pills: Vec<EndPillGeometry>,
    pub is_empty: bool,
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
    out.clear();
    let len = timestamps_ms.len().min(probs.len());
    if len == 0 || !(plot.width.is_finite() && plot.width > 0.0) {
        return;
    }

    let x_min_i = viewport.x_min_ms.floor() as i64;
    let x_max_i = viewport.x_max_ms.ceil() as i64;
    let first_ge = timestamps_ms[..len].partition_point(|&ts| ts < x_min_i);
    let start = first_ge.saturating_sub(1);
    let last_le = timestamps_ms[..len].partition_point(|&ts| ts <= x_max_i);
    let end = (last_le + 1).min(len);
    if start >= end {
        return;
    }

    let vis_len = end - start;
    let buckets = (plot.width.ceil() as usize).max(1);
    let max_points = buckets.saturating_mul(4);
    let scale = if prob_scale.is_finite() && prob_scale > 0.0 {
        prob_scale
    } else {
        1.0
    };

    if vis_len <= max_points {
        if out.capacity() < vis_len {
            out.reserve(vis_len - out.capacity());
        }
        for i in start..end {
            let p = clamp_f64(f64::from(probs[i]) * scale, 0.0, 1.0);
            let x = viewport.ts_to_x(timestamps_ms[i], plot);
            let y = y_transform.prob_to_y(p, plot);
            out.push(LogicalPoint::new(px(x), px(y)));
        }
        return;
    }

    if out.capacity() < max_points {
        out.reserve(max_points - out.capacity());
    }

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

        let mut picked = [first_idx, min_idx, max_idx, last_idx];
        picked.sort_unstable();
        let mut prev_emitted = usize::MAX;
        for idx in picked {
            if idx == prev_emitted {
                continue;
            }
            prev_emitted = idx;
            let p = clamp_f64(f64::from(probs[idx]) * scale, 0.0, 1.0);
            let x = viewport.ts_to_x(timestamps_ms[idx], plot);
            let y = y_transform.prob_to_y(p, plot);
            out.push(LogicalPoint::new(px(x), px(y)));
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
    let mut content = ChartContent::new();

    if series_inputs.is_empty()
        || !viewport.has_data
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
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            end_pills: Vec::new(),
            is_empty: true,
        };
    }

    let (mut min_p, mut max_p) = (f64::INFINITY, f64::NEG_INFINITY);
    let x_min_i = viewport.x_min_ms.floor() as i64;
    let x_max_i = viewport.x_max_ms.ceil() as i64;

    for input in series_inputs {
        let scale = if input.prob_scale.is_finite() && input.prob_scale > 0.0 {
            input.prob_scale
        } else {
            1.0
        };
        let ts = &input.buffer.timestamps_ms;
        let len = ts.len().min(input.buffer.probs.len());
        if len > 0 {
            let s = ts[..len]
                .partition_point(|&t| t < x_min_i)
                .saturating_sub(1);
            let e = (ts[..len].partition_point(|&t| t <= x_max_i) + 1).min(len);
            for &raw_p in &input.buffer.probs[s..e] {
                let p = clamp_f64(f64::from(raw_p) * scale, 0.0, 1.0);
                min_p = min_p.min(p);
                max_p = max_p.max(p);
            }
        }
        if opts.show_candles {
            for c in &input.buffer.candles {
                let ct = c.timestamp.as_i64();
                if ct < x_min_i || ct > x_max_i {
                    continue;
                }
                if let Some(lo) = c.low.to_f64()
                    && lo.is_finite()
                {
                    min_p = min_p.min(clamp_f64(lo * scale, 0.0, 1.0));
                }
                if let Some(hi) = c.high.to_f64()
                    && hi.is_finite()
                {
                    max_p = max_p.max(clamp_f64(hi * scale, 0.0, 1.0));
                }
            }
        }
    }

    if !min_p.is_finite() || !max_p.is_finite() {
        return BaseScene {
            content,
            plot,
            viewport: *viewport,
            y_transform: YScaleTransform::from_data(opts.scale, 0.0, 1.0),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            end_pills: Vec::new(),
            is_empty: true,
        };
    }

    let y_transform = YScaleTransform::from_data(opts.scale, min_p, max_p);
    let y_ticks = y_transform.generate_ticks(plot, opts.unit);

    scratch.grid_ys.clear();
    for t in &y_ticks {
        scratch.grid_ys.push(t.y);
    }
    push_horizontal_grid(
        &mut content,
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
        && !primary.buffer.candles.is_empty()
    {
        let scale = if primary.prob_scale.is_finite() && primary.prob_scale > 0.0 {
            primary.prob_scale
        } else {
            1.0
        };
        let candles = &primary.buffer.candles;
        let vis_start = candles.partition_point(|c| c.timestamp.as_i64() < x_min_i);
        let vis_end = candles.partition_point(|c| c.timestamp.as_i64() <= x_max_i);
        let vis_slice = &candles[vis_start..vis_end];

        if !vis_slice.is_empty() {
            let bar_w = if vis_slice.len() >= 2 {
                let dx = (plot.width / (vis_slice.len() as f32)) * 0.68;
                clamp_f32(dx, 2.0, 14.0)
            } else {
                8.0
            };

            if opts.show_volume {
                let max_vol = vis_slice
                    .iter()
                    .filter_map(|c| c.volume.to_f64())
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .fold(0.0f64, f64::max);
                if max_vol > 0.0 {
                    let base_y = plot.y + plot.height;
                    let max_h = plot.height * VOLUME_BAND_HEIGHT_FRAC;
                    scratch.volume_bars.clear();
                    for c in vis_slice {
                        let vol = c.volume.to_f64().unwrap_or(0.0);
                        if !(vol.is_finite() && vol > 0.0) {
                            continue;
                        }
                        let frac = clamp_f64(vol / max_vol, 0.0, 1.0) as f32;
                        let h = (frac * max_h).max(1.0);
                        let xc = viewport.ts_to_x(c.timestamp.as_i64(), plot);
                        let is_up = c.close >= c.open;
                        let col = if is_up {
                            theme.palette.market_up.with_opacity(0.26)
                        } else {
                            theme.palette.market_down.with_opacity(0.26)
                        };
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
                for c in vis_slice {
                    let (Some(o), Some(h), Some(l), Some(cl)) = (
                        c.open.to_f64(),
                        c.high.to_f64(),
                        c.low.to_f64(),
                        c.close.to_f64(),
                    ) else {
                        continue;
                    };
                    let xc = viewport.ts_to_x(c.timestamp.as_i64(), plot);
                    let oy = y_transform.prob_to_y(clamp_f64(o * scale, 0.0, 1.0), plot);
                    let cy = y_transform.prob_to_y(clamp_f64(cl * scale, 0.0, 1.0), plot);
                    let hy = y_transform.prob_to_y(clamp_f64(h * scale, 0.0, 1.0), plot);
                    let ly = y_transform.prob_to_y(clamp_f64(l * scale, 0.0, 1.0), plot);
                    let col = if cl >= o {
                        theme.palette.market_up
                    } else {
                        theme.palette.market_down
                    };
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
    let mut end_pills = Vec::with_capacity(series_inputs.len());
    scratch.discs.clear();

    for input in series_inputs {
        let color = theme.series_color(usize::from(input.color_slot));
        decimate_series_4pt_into(
            &input.buffer.timestamps_ms,
            &input.buffer.probs,
            input.prob_scale,
            viewport,
            plot,
            &y_transform,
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

        if let Some(last_pt) = scratch.decimated_pts.last().copied() {
            scratch
                .discs
                .push(DiscInstance::new(last_pt, 3.0, color).with_glow(
                    theme.palette.glow.beacon_width,
                    theme.palette.glow.beacon_alpha,
                ));
            let latest_p = input
                .buffer
                .latest_prob()
                .map(|p| clamp_f64(f64::from(p) * input.prob_scale, 0.0, 1.0))
                .unwrap_or(0.0);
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

    if !scratch.discs.is_empty() {
        content.push_discs(scratch.discs.clone());
    }

    resolve_end_pill_positions(
        &mut end_pills,
        plot.y,
        plot.y + plot.height,
        END_PILL_HEIGHT_PX,
        END_PILL_MIN_GAP_PX,
    );

    let x_ticks = build_local_x_ticks(viewport, plot, opts.utc_offset, lang);

    BaseScene {
        content,
        plot,
        viewport: *viewport,
        y_transform,
        y_ticks,
        x_ticks,
        end_pills,
        is_empty: false,
    }
}

fn build_local_x_ticks(
    viewport: &ChartViewport,
    plot: PlotRect,
    utc_offset: UtcOffset,
    lang: &LanguageState,
) -> Vec<XTick> {
    if !viewport.has_data || !(plot.width.is_finite() && plot.width > 16.0) {
        return Vec::new();
    }
    let span = viewport.span_ms();
    if !(span.is_finite() && span > 1.0) {
        return Vec::new();
    }
    let max_ticks = ((plot.width / MIN_X_TICK_SPACING_PX).floor() as usize).clamp(2, 8);
    let mut out = Vec::with_capacity(max_ticks);
    let span_i = span.round() as i64;
    for i in 0..max_ticks {
        let frac = if max_ticks == 1 {
            0.5
        } else {
            (i as f64 + 0.5) / (max_ticks as f64)
        };
        let ts_ms = (viewport.x_min_ms + frac * span).round() as i64;
        let x = viewport.ts_to_x(ts_ms, plot);
        let label = format_local_axis_tick(ts_ms, span_i, utc_offset, lang);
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
    pub hover_content: ChartContent,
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
    if !(plot.width > 0.0 && plot.height > 0.0) {
        return None;
    }
    let clamped_x = clamp_f32(cursor_x, plot.x, plot.x + plot.width);
    let clamped_y = clamp_f32(cursor_y, plot.y, plot.y + plot.height);
    let target_ts = base.viewport.x_to_ts(clamped_x, plot)?.round() as i64;

    let mut snapped_ts_ms = target_ts;
    let mut best_dist = i64::MAX;
    for input in series_inputs {
        if let Some(idx) = nearest_timestamp_index(&input.buffer.timestamps_ms, target_ts) {
            let ts = input.buffer.timestamps_ms[idx];
            let dist = ts.abs_diff(target_ts) as i64;
            if dist < best_dist {
                best_dist = dist;
                snapped_ts_ms = ts;
            }
        }
    }

    let snapped_x = clamp_f32(
        base.viewport.ts_to_x(snapped_ts_ms, plot),
        plot.x,
        plot.x + plot.width,
    );
    let cursor_prob = base.y_transform.y_to_prob(clamped_y, plot);

    let mut hover_content = ChartContent::new();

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

    let mut series_values = Vec::with_capacity(series_inputs.len());
    let mut discs = Vec::with_capacity(series_inputs.len());
    for input in series_inputs {
        let Some(idx) = nearest_timestamp_index(&input.buffer.timestamps_ms, snapped_ts_ms) else {
            continue;
        };
        let raw_p = input.buffer.probs[idx];
        let scale = if input.prob_scale.is_finite() && input.prob_scale > 0.0 {
            input.prob_scale
        } else {
            1.0
        };
        let prob = clamp_f64(f64::from(raw_p) * scale, 0.0, 1.0);
        let py = base.y_transform.prob_to_y(prob, plot);
        let color = theme.series_color(usize::from(input.color_slot));
        discs.push(DiscInstance::new(
            LogicalPoint::new(px(snapped_x), px(py)),
            4.0,
            color,
        ));
        series_values.push(HoverSeriesSample {
            leg: input.leg.clone(),
            label: input.label.clone(),
            color,
            prob,
            formatted_value: format_odds(prob, unit),
            point_y: py,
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

    push_vertical_crosshair(&mut hover_content, plot, snapped_x, theme.palette.text_dim);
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

fn nearest_timestamp_index(timestamps: &[i64], target_ts: i64) -> Option<usize> {
    if timestamps.is_empty() {
        return None;
    }
    let pos = timestamps.partition_point(|&ts| ts < target_ts);
    if pos == 0 {
        Some(0)
    } else if pos >= timestamps.len() {
        Some(timestamps.len() - 1)
    } else {
        let d_left = target_ts.abs_diff(timestamps[pos - 1]);
        let d_right = timestamps[pos].abs_diff(target_ts);
        if d_left <= d_right {
            Some(pos - 1)
        } else {
            Some(pos)
        }
    }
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
    pub content: ChartContent,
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
    let mut content = ChartContent::new();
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

    let left_scale = compute_nice_scale(0.0, pdf_top * 100.0, 4);
    let left_y_ticks: Vec<AxisTick> = left_scale
        .ticks
        .iter()
        .map(|&pct| {
            let p = pct * 0.01;
            AxisTick {
                y: plot.value_to_y(p, 0.0, pdf_top),
                label: format_odds_axis(p, OddsUnit::Percent),
            }
        })
        .collect();
    let right_y_ticks: Vec<AxisTick> = [0.0, 0.25, 0.50, 0.75, 1.0]
        .iter()
        .map(|&p| AxisTick {
            y: plot.value_to_y(p, 0.0, 1.0),
            label: format_odds_axis(p, OddsUnit::Percent),
        })
        .collect();

    scratch.grid_ys.clear();
    for t in &right_y_ticks {
        scratch.grid_ys.push(t.y);
    }
    push_horizontal_grid(
        &mut content,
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
            let y24 = plot.value_to_y(p24, 0.0, pdf_top);
            scratch.bars.push(BarInstance::volume_bar(
                xc - bar_w * 0.18,
                (bar_w * 0.55).max(2.0),
                y24,
                base_y,
                theme.palette.text_dim.with_opacity(0.45),
            ));
        }
        let y_pdf = plot.value_to_y(bucket.pdf, 0.0, pdf_top);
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

        let y_cdf = plot.value_to_y(bucket.cdf, 0.0, 1.0);
        cdf_pts.push(LogicalPoint::new(px(xc), px(y_cdf)));
        if let Some(c24) = bucket.cdf_24h_ago {
            let y_c24 = plot.value_to_y(c24, 0.0, 1.0);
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
    pub content: ChartContent,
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
    let mut content = ChartContent::new();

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

    let y_scale = compute_nice_scale(0.0, y_max, 4);
    let y_ticks: Vec<AxisTick> = y_scale
        .ticks
        .iter()
        .filter(|&&v| v >= 0.0 && v <= y_max + 1e-6)
        .map(|&v| AxisTick {
            y: plot.value_to_y(v, 0.0, y_max),
            label: format_compact_usd(v),
        })
        .collect();
    scratch.grid_ys.clear();
    for t in &y_ticks {
        scratch.grid_ys.push(t.y);
    }
    push_horizontal_grid(
        &mut content,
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
                px(plot.value_to_y(cum_n, 0.0, y_max)),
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
                px(plot.value_to_y(cum_n, 0.0, y_max)),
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

    let x_scale = compute_nice_scale(min_px * 100.0, max_px * 100.0, 5);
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
