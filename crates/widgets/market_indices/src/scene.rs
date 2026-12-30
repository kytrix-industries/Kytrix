use kytrix_model::domains::{MarketIndexAssetClass, MarketIndexIntradayPoint};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    canvas::{CanvasContent, CanvasLayer, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    controls::{
        plot::{
            scale::{AxisScale, NiceScale, PlotRect, compute_nice_scale},
            series::{LayerPool, push_horizontal_grid, push_vertical_crosshair},
        },
        sparkline::{SparklineData, SparklineStyle},
    },
    math::{LogicalPoint, clamp_f32, clamp_f64, px},
    theme::TerminalPalette,
};

use crate::{
    clock::format_hhmm,
    config::CompareAxis,
    format::{format_compare_value, format_price},
    model::{TopicIdx, TopicRecord},
};

const INSPECTOR_MAX_SAMPLES: usize = 96;
const INSPECTOR_X_LABEL_EST_W: f32 = 40.0;

#[derive(Clone, Copy, Debug)]
pub struct TopicSparkline<'a> {
    intraday: &'a [f64],
    fallback: [f64; 2],
    has_fallback: bool,
    pub reference: Option<f64>,
    pub style: SparklineStyle,
}

impl<'a> TopicSparkline<'a> {
    pub const fn is_empty(&self) -> bool {
        self.intraday.len() < 2 && !self.has_fallback
    }

    pub fn values(&self) -> &[f64] {
        if self.intraday.len() >= 2 {
            self.intraday
        } else if self.has_fallback {
            &self.fallback
        } else {
            &[]
        }
    }

    pub fn data(&self) -> SparklineData<'_> {
        SparklineData::new(self.values()).reference(self.reference)
    }
}

pub fn resolve_topic_sparkline<'a>(
    rec: &'a TopicRecord,
    palette: &TerminalPalette,
) -> TopicSparkline<'a> {
    let positive = rec.quote.is_none_or(|q| q.change_pct >= 0.0);
    let is_prev_session = rec.intraday.is_previous_session;
    let line_col = if is_prev_session {
        palette.text_muted
    } else if positive {
        palette.market_up
    } else {
        palette.market_down
    };
    let mut style = SparklineStyle::line(line_col);
    style.stroke_width = 1.4;
    style.area_top_alpha = if is_prev_session { 0.08 } else { 0.16 };
    style.baseline_color = Some(palette.divider);
    style.show_end_dot = true;

    let allow_non_pos = rec.asset_class == MarketIndexAssetClass::BondYield;
    let valid_ref = |v: f64| v.is_finite() && (allow_non_pos || v > 0.0);

    if rec.intraday.prices.len() >= 2 {
        let prev_close = if valid_ref(rec.intraday.prev_close_price) {
            Some(rec.intraday.prev_close_price)
        } else {
            rec.quote
                .map(|q| q.prev_close_price)
                .filter(|&v| valid_ref(v))
        };
        return TopicSparkline {
            intraday: &rec.intraday.prices,
            fallback: [0.0; 2],
            has_fallback: false,
            reference: prev_close,
            style,
        };
    }

    if let Some(q) = rec.quote {
        let p0 = if valid_ref(q.prev_close_price) {
            q.prev_close_price
        } else {
            q.last_price
        };
        let p1 = q.last_price;
        if p0.is_finite() && p1.is_finite() {
            return TopicSparkline {
                intraday: &[],
                fallback: [p0, p1],
                has_fallback: true,
                reference: Some(p0),
                style,
            };
        }
    }

    TopicSparkline {
        intraday: &[],
        fallback: [0.0; 2],
        has_fallback: false,
        reference: None,
        style,
    }
}

fn fill_area_strip(
    top: &[LogicalPoint],
    base_y: f32,
    top_col: Color,
    bot_col: Color,
    mesh: &mut ColoredMesh,
) {
    mesh.vertices.clear();
    mesh.indices.clear();
    if top.len() < 2 {
        return;
    }
    mesh.vertices.reserve(top.len() * 2);
    mesh.indices.reserve((top.len() - 1) * 6);
    for p in top {
        mesh.vertices
            .push(ColoredVertex::new(p.x.0, p.y.0, top_col));
        mesh.vertices
            .push(ColoredVertex::new(p.x.0, base_y, bot_col));
    }
    for i in 0..top.len() - 1 {
        let b = (i * 2) as u32;
        mesh.indices
            .extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CompareYAxisMode {
    PercentOnly {
        scale: NiceScale,
    },
    BpsOnly {
        scale: NiceScale,
    },
    DualPercentAndBps {
        left_pct: NiceScale,
        right_bps: NiceScale,
        zero_ratio: f64,
    },
}

impl Default for CompareYAxisMode {
    fn default() -> Self {
        Self::PercentOnly {
            scale: NiceScale {
                min: -1.0,
                max: 1.0,
                step: 1.0,
                scale: AxisScale::Linear,
                ticks: Vec::new(),
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CompareSeriesInput<'a> {
    pub topic: TopicIdx,
    pub code: &'a str,
    pub asset_class: MarketIndexAssetClass,
    pub color: Color,
    pub points: &'a [MarketIndexIntradayPoint],
    pub prev_close_price: f64,
    pub session_window_ms: Option<(i64, i64)>,
}

#[derive(Clone, Debug)]
pub struct CompareRenderedSeries {
    pub topic: TopicIdx,
    pub code: SmolStr,
    pub asset_class: MarketIndexAssetClass,
    pub color: Color,
    pub screen_pts: Vec<LogicalPoint>,
    pub timestamps_ms: Vec<i64>,
    pub values: Vec<f64>,
}

impl Default for CompareRenderedSeries {
    fn default() -> Self {
        Self {
            topic: TopicIdx(0),
            code: SmolStr::new_static(""),
            asset_class: MarketIndexAssetClass::EquityIndex,
            color: Color::TRANSPARENT,
            screen_pts: Vec::new(),
            timestamps_ms: Vec::new(),
            values: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ComparePlotData {
    pub plot: PlotRect,
    pub axis: CompareAxis,
    pub axis_mode: CompareYAxisMode,
    pub series: Vec<CompareRenderedSeries>,
    pub left_y_labels: Vec<(f32, SmolStr)>,
    pub right_y_labels: Vec<(f32, SmolStr)>,
    pub x_labels: Vec<(f32, SmolStr)>,
    tick_ys_scratch: Vec<f32>,
    end_discs_scratch: Vec<DiscInstance>,
    pool: LayerPool,
}

impl Default for ComparePlotData {
    fn default() -> Self {
        Self {
            plot: PlotRect::new(0.0, 0.0, 0.0, 0.0),
            axis: CompareAxis::Clock,
            axis_mode: CompareYAxisMode::default(),
            series: Vec::new(),
            left_y_labels: Vec::new(),
            right_y_labels: Vec::new(),
            x_labels: Vec::new(),
            tick_ys_scratch: Vec::new(),
            end_discs_scratch: Vec::new(),
            pool: LayerPool::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompareHoverItem {
    pub topic: TopicIdx,
    pub code: SmolStr,
    pub asset_class: MarketIndexAssetClass,
    pub color: Color,
    pub value: f64,
    pub point: LogicalPoint,
}

#[derive(Clone, Debug)]
pub struct CompareHoverSnapshot {
    pub crosshair_x: f32,
    pub x_label: SmolStr,
    pub items: Vec<CompareHoverItem>,
}

fn normalized_compare_val(
    price: f64,
    prev_close: f64,
    asset_class: MarketIndexAssetClass,
) -> Option<f64> {
    if !price.is_finite() || !prev_close.is_finite() {
        return None;
    }
    let val = if asset_class == MarketIndexAssetClass::BondYield {
        (price - prev_close) * 100.0
    } else {
        if prev_close <= 0.0 {
            return None;
        }
        ((price - prev_close) / prev_close) * 100.0
    };
    val.is_finite().then_some(val)
}

fn build_zero_aligned_scale(neg_span: f64, pos_span: f64) -> NiceScale {
    let min = -neg_span;
    let max = pos_span;
    let raw_scale = compute_nice_scale(min, max, 5, AxisScale::Linear);
    let step = raw_scale.step.max(1e-6);
    let mut ticks = Vec::with_capacity(9);
    let max_k = (pos_span / step).floor() as i64;
    let min_k = -(neg_span / step).floor() as i64;
    for k in min_k..=max_k {
        let v = if k == 0 { 0.0 } else { k as f64 * step };
        if v >= min - step * 1e-4 && v <= max + step * 1e-4 {
            ticks.push(v);
        }
    }
    if !ticks.iter().any(|t| t.abs() < 1e-9) {
        ticks.push(0.0);
        ticks.sort_by(f64::total_cmp);
    }
    NiceScale {
        min,
        max,
        step,
        scale: AxisScale::Linear,
        ticks,
    }
}

pub fn solve_compare_y_axes(series: &[CompareSeriesInput<'_>]) -> CompareYAxisMode {
    let mut has_pct = false;
    let mut pct_min = f64::INFINITY;
    let mut pct_max = f64::NEG_INFINITY;

    let mut has_bps = false;
    let mut bps_min = f64::INFINITY;
    let mut bps_max = f64::NEG_INFINITY;

    for s in series {
        for pt in s.points {
            let Some(val) =
                normalized_compare_val(pt.price.get(), s.prev_close_price, s.asset_class)
            else {
                continue;
            };
            if s.asset_class == MarketIndexAssetClass::BondYield {
                has_bps = true;
                bps_min = bps_min.min(val);
                bps_max = bps_max.max(val);
            } else {
                has_pct = true;
                pct_min = pct_min.min(val);
                pct_max = pct_max.max(val);
            }
        }
    }

    match (has_pct, has_bps) {
        (true, false) | (false, false) => {
            let (lo, hi) = if has_pct {
                (pct_min.min(0.0), pct_max.max(0.0))
            } else {
                (-1.0, 1.0)
            };
            CompareYAxisMode::PercentOnly {
                scale: compute_nice_scale(lo, hi, 5, AxisScale::Linear),
            }
        }
        (false, true) => {
            let (lo, hi) = (bps_min.min(0.0), bps_max.max(0.0));
            CompareYAxisMode::BpsOnly {
                scale: compute_nice_scale(lo, hi, 5, AxisScale::Linear),
            }
        }
        (true, true) => {
            let pos_a = pct_max.max(0.0);
            let neg_a = (-pct_min).max(0.0);
            let (pos_a, neg_a) = if pos_a + neg_a <= 1e-9 {
                (1.0, 1.0)
            } else {
                (pos_a, neg_a)
            };

            let pos_b = bps_max.max(0.0);
            let neg_b = (-bps_min).max(0.0);
            let (pos_b, neg_b) = if pos_b + neg_b <= 1e-9 {
                (1.0, 1.0)
            } else {
                (pos_b, neg_b)
            };

            let frac_a = pos_a / (pos_a + neg_a);
            let frac_b = pos_b / (pos_b + neg_b);
            let zero_ratio = clamp_f64(frac_a.max(frac_b), 0.15, 0.85);

            let pos_span_a = pos_a.max(neg_a * zero_ratio / (1.0 - zero_ratio)).max(1e-6);
            let neg_span_a = (pos_span_a * (1.0 - zero_ratio) / zero_ratio).max(neg_a);

            let pos_span_b = pos_b.max(neg_b * zero_ratio / (1.0 - zero_ratio)).max(1e-6);
            let neg_span_b = (pos_span_b * (1.0 - zero_ratio) / zero_ratio).max(neg_b);

            CompareYAxisMode::DualPercentAndBps {
                left_pct: build_zero_aligned_scale(neg_span_a, pos_span_a),
                right_bps: build_zero_aligned_scale(neg_span_b, pos_span_b),
                zero_ratio,
            }
        }
    }
}

pub fn build_compare_base(
    series: &[CompareSeriesInput<'_>],
    axis: CompareAxis,
    offset: UtcOffset,
    plot: PlotRect,
    palette: &TerminalPalette,
    out: &mut CanvasContent,
) -> ComparePlotData {
    let mut data = ComparePlotData::default();
    build_compare_base_into(series, axis, offset, plot, palette, &mut data, out);
    data
}

pub fn build_compare_base_into(
    series: &[CompareSeriesInput<'_>],
    axis: CompareAxis,
    offset: UtcOffset,
    plot: PlotRect,
    palette: &TerminalPalette,
    out_data: &mut ComparePlotData,
    out: &mut CanvasContent,
) {
    let prev_ver = out.version;
    out_data.pool.recycle(std::mem::take(out));
    out.layers = out_data.pool.take_layers(series.len() + 8);
    out.version = prev_ver.wrapping_add(1).max(1);

    out_data.plot = plot;
    out_data.axis = axis;
    out_data.axis_mode = solve_compare_y_axes(series);
    out_data.left_y_labels.clear();
    out_data.right_y_labels.clear();
    out_data.x_labels.clear();

    if !(plot.width.is_finite() && plot.height.is_finite() && plot.width > 4.0 && plot.height > 4.0)
    {
        out_data.series.clear();
        return;
    }

    let mut t_min = i64::MAX;
    let mut t_max = i64::MIN;
    for s in series {
        for pt in s.points {
            let ms = pt.timestamp_ms.as_i64();
            t_min = t_min.min(ms);
            t_max = t_max.max(ms);
        }
    }
    if t_min > t_max {
        t_min = 0;
        t_max = 1;
    } else if t_min == t_max {
        t_max = t_min + 60_000;
    }
    let clock_span = (t_max - t_min).max(1) as f64;

    let (left_scale, right_scale) = match &out_data.axis_mode {
        CompareYAxisMode::PercentOnly { scale } => (Some(scale), None),
        CompareYAxisMode::BpsOnly { scale } => (None, Some(scale)),
        CompareYAxisMode::DualPercentAndBps {
            left_pct,
            right_bps,
            ..
        } => (Some(left_pct), Some(right_bps)),
    };

    let grid_scale = left_scale.or(right_scale).expect("at least one scale");
    out_data.tick_ys_scratch.clear();
    out_data.tick_ys_scratch.extend(
        grid_scale
            .ticks
            .iter()
            .map(|&v| plot.value_to_y_linear(v, grid_scale.min, grid_scale.max)),
    );
    push_horizontal_grid(
        out,
        &mut out_data.pool,
        plot,
        &out_data.tick_ys_scratch,
        palette.grid_line,
        true,
    );

    if grid_scale.min <= 0.0 && grid_scale.max >= 0.0 {
        let zy = plot.value_to_y_linear(0.0, grid_scale.min, grid_scale.max);
        let mut pts = out_data.pool.take_points(2);
        pts.push(LogicalPoint::new(px(plot.x), px(zy)));
        pts.push(LogicalPoint::new(px(plot.x + plot.width), px(zy)));
        out.layers.push(CanvasLayer::Polyline(
            PolylineLayer::new(pts, px(1.0), palette.divider).with_dash(4.0, 3.0),
        ));
    }

    if out_data.series.len() < series.len() {
        out_data
            .series
            .resize_with(series.len(), CompareRenderedSeries::default);
    } else {
        out_data.series.truncate(series.len());
    }
    out_data.end_discs_scratch.clear();

    for (idx, s) in series.iter().enumerate() {
        let y_scale = if s.asset_class == MarketIndexAssetClass::BondYield {
            right_scale.or(left_scale).expect("bps scale")
        } else {
            left_scale.or(right_scale).expect("pct scale")
        };

        let (s_start, s_end) = match s.session_window_ms {
            Some((a, b)) if b > a => (a, b),
            _ => {
                let first = s.points.first().map_or(0, |p| p.timestamp_ms.as_i64());
                let last = s
                    .points
                    .last()
                    .map_or(first + 60_000, |p| p.timestamp_ms.as_i64());
                if last > first {
                    (first, last)
                } else {
                    (first, first + 60_000)
                }
            }
        };
        let sess_span = (s_end - s_start).max(1) as f64;

        let slot = &mut out_data.series[idx];
        slot.topic = s.topic;
        slot.code = SmolStr::new(s.code);
        slot.asset_class = s.asset_class;
        slot.color = s.color;
        slot.screen_pts.clear();
        slot.timestamps_ms.clear();
        slot.values.clear();
        slot.screen_pts.reserve(s.points.len());
        slot.timestamps_ms.reserve(s.points.len());
        slot.values.reserve(s.points.len());

        for pt in s.points {
            let Some(val) =
                normalized_compare_val(pt.price.get(), s.prev_close_price, s.asset_class)
            else {
                continue;
            };
            let ms = pt.timestamp_ms.as_i64();
            let norm_x = match axis {
                CompareAxis::Clock => clamp_f64((ms - t_min) as f64 / clock_span, 0.0, 1.0),
                CompareAxis::SessionProgress => {
                    clamp_f64((ms - s_start) as f64 / sess_span, 0.0, 1.0)
                }
            };
            let sx = plot.x + (norm_x as f32) * plot.width;
            let sy = plot.value_to_y_linear(val, y_scale.min, y_scale.max);
            slot.screen_pts.push(LogicalPoint::new(px(sx), px(sy)));
            slot.timestamps_ms.push(ms);
            slot.values.push(val);
        }

        if slot.screen_pts.len() >= 2 {
            let mut pts = out_data.pool.take_points(slot.screen_pts.len());
            pts.extend_from_slice(&slot.screen_pts);
            out.layers.push(CanvasLayer::Polyline(PolylineLayer::new(
                pts,
                px(1.6),
                s.color,
            )));
        }
        if let Some(&last_pt) = slot.screen_pts.last() {
            out_data
                .end_discs_scratch
                .push(DiscInstance::new(last_pt, 2.5, s.color));
        }
    }

    if !out_data.end_discs_scratch.is_empty() {
        let mut discs = out_data.pool.take_discs(out_data.end_discs_scratch.len());
        discs.extend_from_slice(&out_data.end_discs_scratch);
        out.layers.push(CanvasLayer::Discs(discs));
    }

    match &out_data.axis_mode {
        CompareYAxisMode::PercentOnly { scale } => {
            for &v in &scale.ticks {
                out_data.left_y_labels.push((
                    plot.value_to_y_linear(v, scale.min, scale.max),
                    format_compare_value(v, MarketIndexAssetClass::EquityIndex),
                ));
            }
        }
        CompareYAxisMode::DualPercentAndBps {
            left_pct,
            right_bps,
            ..
        } => {
            for &v in &left_pct.ticks {
                out_data.left_y_labels.push((
                    plot.value_to_y_linear(v, left_pct.min, left_pct.max),
                    format_compare_value(v, MarketIndexAssetClass::EquityIndex),
                ));
            }
            for &v in &right_bps.ticks {
                out_data.right_y_labels.push((
                    plot.value_to_y_linear(v, right_bps.min, right_bps.max),
                    format_compare_value(v, MarketIndexAssetClass::BondYield),
                ));
            }
        }
        CompareYAxisMode::BpsOnly { scale } => {
            for &v in &scale.ticks {
                out_data.right_y_labels.push((
                    plot.value_to_y_linear(v, scale.min, scale.max),
                    format_compare_value(v, MarketIndexAssetClass::BondYield),
                ));
            }
        }
    }

    match axis {
        CompareAxis::Clock => {
            for frac in [0.0f32, 0.5, 1.0] {
                let ts = t_min + ((clock_span * f64::from(frac)).round() as i64);
                let pos_x = plot.x + frac * plot.width;
                out_data.x_labels.push((pos_x, format_hhmm(ts, offset)));
            }
        }
        CompareAxis::SessionProgress => {
            for (frac, label) in [(0.0f32, "0%"), (0.5, "50%"), (1.0, "100%")] {
                let pos_x = plot.x + frac * plot.width;
                out_data.x_labels.push((pos_x, SmolStr::new_static(label)));
            }
        }
    }
}

pub fn build_compare_hover(
    data: &ComparePlotData,
    hover_x: f32,
    offset: UtcOffset,
    palette: &TerminalPalette,
    out: &mut CanvasContent,
) -> Option<CompareHoverSnapshot> {
    out.version = out.version.wrapping_add(1).max(1);

    if !(hover_x.is_finite()
        && data.plot.width.is_finite()
        && data.plot.width > 0.0
        && hover_x >= data.plot.x
        && hover_x <= data.plot.x + data.plot.width)
    {
        out.layers.clear();
        return None;
    }

    let mut items = Vec::with_capacity(data.series.len());
    let mut best_x = hover_x;
    let mut best_dist = f32::INFINITY;
    let mut ref_ts = None;

    let mut reusable_discs = if out.layers.len() == 2
        && matches!(out.layers[0], CanvasLayer::Polyline(_))
        && matches!(out.layers[1], CanvasLayer::Discs(_))
    {
        if let Some(CanvasLayer::Discs(mut d)) = out.layers.pop() {
            d.clear();
            Some(d)
        } else {
            None
        }
    } else {
        out.layers.clear();
        None
    };

    let mut discs = reusable_discs
        .take()
        .unwrap_or_else(|| Vec::with_capacity(data.series.len()));

    for s in &data.series {
        if s.screen_pts.is_empty() {
            continue;
        }
        let pos = s.screen_pts.partition_point(|pt| pt.x.0 < hover_x);
        let idx = if pos == 0 {
            0
        } else if pos >= s.screen_pts.len() {
            s.screen_pts.len() - 1
        } else {
            let d_prev = (hover_x - s.screen_pts[pos - 1].x.0).abs();
            let d_next = (s.screen_pts[pos].x.0 - hover_x).abs();
            if d_prev <= d_next { pos - 1 } else { pos }
        };
        let pt = s.screen_pts[idx];
        let dist = (pt.x.0 - hover_x).abs();
        if dist < best_dist {
            best_dist = dist;
            best_x = pt.x.0;
            ref_ts = Some(s.timestamps_ms[idx]);
        }
        discs.push(DiscInstance::new(pt, 3.5, s.color));
        items.push(CompareHoverItem {
            topic: s.topic,
            code: s.code.clone(),
            asset_class: s.asset_class,
            color: s.color,
            value: s.values[idx],
            point: pt,
        });
    }

    if items.is_empty() {
        out.layers.clear();
        return None;
    }

    let clamped_x = clamp_f32(best_x, data.plot.x, data.plot.x + data.plot.width);
    if let Some(CanvasLayer::Polyline(line)) = out.layers.first_mut() {
        line.points.clear();
        line.points
            .push(LogicalPoint::new(px(clamped_x), px(data.plot.y)));
        line.points.push(LogicalPoint::new(
            px(clamped_x),
            px(data.plot.y + data.plot.height),
        ));
        line.color = palette.text_muted;
    } else {
        let mut pool = LayerPool::default();
        push_vertical_crosshair(out, &mut pool, data.plot, clamped_x, palette.text_muted);
    }
    out.layers.push(CanvasLayer::Discs(discs));

    let x_label = match data.axis {
        CompareAxis::Clock => ref_ts
            .map(|ts| format_hhmm(ts, offset))
            .unwrap_or_else(|| SmolStr::new_static("--:--")),
        CompareAxis::SessionProgress => {
            let frac = clamp_f32(
                (clamped_x - data.plot.x) / data.plot.width.max(1.0),
                0.0,
                1.0,
            );
            format_smolstr!("{:.0}%", frac * 100.0)
        }
    };

    Some(CompareHoverSnapshot {
        crosshair_x: clamped_x,
        x_label,
        items,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InspectorLabelKey {
    plot_x: u32,
    plot_y: u32,
    plot_w: u32,
    plot_h: u32,
    scale_min: u64,
    scale_max: u64,
    scale_step: u64,
    decimals: u8,
    is_bond: bool,
    t0: i64,
    t1: i64,
    offset_secs: i32,
    pts_len: usize,
}

#[derive(Clone, Debug)]
pub struct InspectorPlotData {
    pub plot: PlotRect,
    pub y_scale: NiceScale,
    pub y_labels: Vec<(f32, SmolStr)>,
    pub x_labels: Vec<(f32, SmolStr)>,
    pub screen_pts: Vec<LogicalPoint>,
    pub timestamps_ms: Vec<i64>,
    pub prices: Vec<f64>,
    label_key: Option<InspectorLabelKey>,
    pool: LayerPool,
}

impl Default for InspectorPlotData {
    fn default() -> Self {
        Self {
            plot: PlotRect::new(0.0, 0.0, 0.0, 0.0),
            y_scale: NiceScale {
                min: 0.0,
                max: 1.0,
                step: 1.0,
                scale: AxisScale::Linear,
                ticks: Vec::new(),
            },
            y_labels: Vec::new(),
            x_labels: Vec::new(),
            screen_pts: Vec::new(),
            timestamps_ms: Vec::new(),
            prices: Vec::new(),
            label_key: None,
            pool: LayerPool::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InspectorHoverPoint {
    pub x: f32,
    pub y: f32,
    pub timestamp_ms: i64,
    pub price: f64,
}

pub fn build_inspector_base(
    points: &[MarketIndexIntradayPoint],
    prev_close: f64,
    decimals: u8,
    asset_class: MarketIndexAssetClass,
    positive: bool,
    is_prev_session: bool,
    offset: UtcOffset,
    plot: PlotRect,
    palette: &TerminalPalette,
    out: &mut CanvasContent,
) -> InspectorPlotData {
    let mut data = InspectorPlotData::default();
    build_inspector_base_into(
        points,
        prev_close,
        decimals,
        asset_class,
        positive,
        is_prev_session,
        offset,
        plot,
        palette,
        &mut data,
        out,
    );
    data
}

pub fn build_inspector_base_into(
    points: &[MarketIndexIntradayPoint],
    prev_close: f64,
    decimals: u8,
    asset_class: MarketIndexAssetClass,
    positive: bool,
    is_prev_session: bool,
    offset: UtcOffset,
    plot: PlotRect,
    palette: &TerminalPalette,
    out_data: &mut InspectorPlotData,
    out: &mut CanvasContent,
) {
    let prev_ver = out.version;
    out_data.pool.recycle(std::mem::take(out));
    out.layers = out_data.pool.take_layers(10);
    out.version = prev_ver.wrapping_add(1).max(1);

    out_data.plot = plot;
    out_data.screen_pts.clear();
    out_data.timestamps_ms.clear();
    out_data.prices.clear();

    if points.is_empty()
        || !(plot.width.is_finite()
            && plot.height.is_finite()
            && plot.width > 4.0
            && plot.height > 4.0)
    {
        out_data.y_labels.clear();
        out_data.x_labels.clear();
        out_data.label_key = None;
        out_data.y_scale = compute_nice_scale(0.0, 1.0, 4, AxisScale::Linear);
        return;
    }

    let allow_non_pos = asset_class == MarketIndexAssetClass::BondYield;
    let has_prev = prev_close.is_finite() && (allow_non_pos || prev_close > 0.0);

    let mut min_p = f64::INFINITY;
    let mut max_p = f64::NEG_INFINITY;
    for pt in points {
        let price = pt.price.get();
        min_p = min_p.min(price);
        max_p = max_p.max(price);
    }
    if has_prev {
        min_p = min_p.min(prev_close);
        max_p = max_p.max(prev_close);
    }
    if !min_p.is_finite() || !max_p.is_finite() {
        min_p = 0.0;
        max_p = 1.0;
    }

    let y_scale = compute_nice_scale(min_p, max_p, 4, AxisScale::Linear);
    let mut tick_ys = [0.0f32; 24];
    let tick_len = y_scale.ticks.len().min(tick_ys.len());
    for (dst, &v) in tick_ys[..tick_len].iter_mut().zip(y_scale.ticks.iter()) {
        *dst = plot.value_to_y_linear(v, y_scale.min, y_scale.max);
    }
    push_horizontal_grid(
        out,
        &mut out_data.pool,
        plot,
        &tick_ys[..tick_len],
        palette.grid_line,
        true,
    );

    if has_prev && prev_close >= y_scale.min && prev_close <= y_scale.max {
        let prev_y = plot.value_to_y_linear(prev_close, y_scale.min, y_scale.max);
        let mut pts = out_data.pool.take_points(2);
        pts.push(LogicalPoint::new(px(plot.x), px(prev_y)));
        pts.push(LogicalPoint::new(px(plot.x + plot.width), px(prev_y)));
        out.layers.push(CanvasLayer::Polyline(
            PolylineLayer::new(pts, px(1.0), palette.divider).with_dash(3.0, 3.0),
        ));
    }

    let t0 = points[0].timestamp_ms.as_i64();
    let t1 = points[points.len() - 1].timestamp_ms.as_i64();
    let use_time_x = t1 > t0;
    let span_ms = (t1 - t0).max(1) as f64;

    let sample_count = points.len().min(INSPECTOR_MAX_SAMPLES);
    out_data.screen_pts.reserve(sample_count);
    out_data.timestamps_ms.reserve(sample_count);
    out_data.prices.reserve(sample_count);

    for i in 0..sample_count {
        let src_idx = if sample_count == points.len() {
            i
        } else {
            ((i as f64 * (points.len() - 1) as f64) / (sample_count - 1) as f64).round() as usize
        };
        let pt = points[src_idx.min(points.len() - 1)];
        let price = pt.price.get();
        let ms = pt.timestamp_ms.as_i64();
        let sx = if use_time_x {
            let norm = clamp_f64((ms - t0) as f64 / span_ms, 0.0, 1.0) as f32;
            plot.x + norm * plot.width
        } else {
            plot.index_to_x(i, sample_count)
        };
        let sy = plot.value_to_y_linear(price, y_scale.min, y_scale.max);
        out_data.screen_pts.push(LogicalPoint::new(px(sx), px(sy)));
        out_data.timestamps_ms.push(ms);
        out_data.prices.push(price);
    }

    let line_col = if is_prev_session {
        palette.text_muted
    } else if positive {
        palette.market_up
    } else {
        palette.market_down
    };

    if out_data.screen_pts.len() >= 2 {
        let mut mesh = out_data.pool.take_mesh(
            out_data.screen_pts.len() * 2,
            (out_data.screen_pts.len() - 1) * 6,
        );
        fill_area_strip(
            &out_data.screen_pts,
            plot.y + plot.height,
            line_col.with_opacity(if is_prev_session { 0.10 } else { 0.18 }),
            line_col.with_opacity(0.0),
            &mut mesh,
        );
        out.layers.push(CanvasLayer::Mesh(mesh));

        let mut pts = out_data.pool.take_points(out_data.screen_pts.len());
        pts.extend_from_slice(&out_data.screen_pts);
        out.layers.push(CanvasLayer::Polyline(PolylineLayer::new(
            pts,
            px(1.6),
            line_col,
        )));
    }
    if let Some(&last_pt) = out_data.screen_pts.last() {
        let mut discs = out_data.pool.take_discs(1);
        discs.push(DiscInstance::new(last_pt, 2.5, line_col));
        out.layers.push(CanvasLayer::Discs(discs));
    }

    let next_label_key = InspectorLabelKey {
        plot_x: plot.x.to_bits(),
        plot_y: plot.y.to_bits(),
        plot_w: plot.width.to_bits(),
        plot_h: plot.height.to_bits(),
        scale_min: y_scale.min.to_bits(),
        scale_max: y_scale.max.to_bits(),
        scale_step: y_scale.step.to_bits(),
        decimals,
        is_bond: allow_non_pos,
        t0,
        t1,
        offset_secs: offset.whole_seconds(),
        pts_len: out_data.timestamps_ms.len(),
    };
    if out_data.label_key != Some(next_label_key) {
        out_data.y_labels.clear();
        for (idx, &v) in y_scale.ticks.iter().enumerate() {
            let y = if idx < tick_len {
                tick_ys[idx]
            } else {
                plot.value_to_y_linear(v, y_scale.min, y_scale.max)
            };
            out_data
                .y_labels
                .push((y, format_price(v, decimals, asset_class)));
        }

        out_data.x_labels.clear();
        if !out_data.timestamps_ms.is_empty() {
            let max_label_x = plot.x + (plot.width - INSPECTOR_X_LABEL_EST_W).max(0.0);
            for (frac, align_f) in [(0.0f32, 0.0f32), (0.5, 0.5), (1.0, 1.0)] {
                let ts = if use_time_x {
                    t0 + ((span_ms * f64::from(frac)).round() as i64)
                } else {
                    let idx = ((out_data.timestamps_ms.len() - 1) as f32 * frac).round() as usize;
                    out_data.timestamps_ms[idx.min(out_data.timestamps_ms.len() - 1)]
                };
                let raw_x = plot.x + frac * plot.width - INSPECTOR_X_LABEL_EST_W * align_f;
                let clamped_x = clamp_f32(raw_x, plot.x, max_label_x);
                out_data.x_labels.push((clamped_x, format_hhmm(ts, offset)));
            }
        }
        out_data.label_key = Some(next_label_key);
    }

    out_data.y_scale = y_scale;
}

pub fn build_inspector_hover(
    data: &InspectorPlotData,
    hover_x: f32,
    positive: bool,
    palette: &TerminalPalette,
    out: &mut CanvasContent,
) -> Option<InspectorHoverPoint> {
    out.version = out.version.wrapping_add(1).max(1);

    if data.screen_pts.is_empty()
        || !(hover_x.is_finite()
            && data.plot.width.is_finite()
            && data.plot.width > 0.0
            && hover_x >= data.plot.x
            && hover_x <= data.plot.x + data.plot.width)
    {
        out.layers.clear();
        return None;
    }

    let pos = data.screen_pts.partition_point(|pt| pt.x.0 < hover_x);
    let idx = if pos == 0 {
        0
    } else if pos >= data.screen_pts.len() {
        data.screen_pts.len() - 1
    } else {
        let d_prev = (hover_x - data.screen_pts[pos - 1].x.0).abs();
        let d_next = (data.screen_pts[pos].x.0 - hover_x).abs();
        if d_prev <= d_next { pos - 1 } else { pos }
    };

    let pt = data.screen_pts[idx];
    let color = if positive {
        palette.market_up
    } else {
        palette.market_down
    };

    if out.layers.len() == 2
        && matches!(out.layers[0], CanvasLayer::Polyline(_))
        && matches!(out.layers[1], CanvasLayer::Discs(_))
    {
        if let CanvasLayer::Polyline(line) = &mut out.layers[0] {
            line.points.clear();
            line.points
                .push(LogicalPoint::new(px(pt.x.0), px(data.plot.y)));
            line.points.push(LogicalPoint::new(
                px(pt.x.0),
                px(data.plot.y + data.plot.height),
            ));
            line.color = palette.text_muted;
        }
        if let CanvasLayer::Discs(discs) = &mut out.layers[1] {
            discs.clear();
            discs.push(DiscInstance::new(pt, 3.5, color));
        }
    } else {
        out.layers.clear();
        let mut pool = LayerPool::default();
        push_vertical_crosshair(out, &mut pool, data.plot, pt.x.0, palette.text_muted);
        out.layers
            .push(CanvasLayer::Discs(vec![DiscInstance::new(pt, 3.5, color)]));
    }

    Some(InspectorHoverPoint {
        x: pt.x.0,
        y: pt.y.0,
        timestamp_ms: data.timestamps_ms[idx],
        price: data.prices[idx],
    })
}
