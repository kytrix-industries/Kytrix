use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    canvas::{BarInstance, CanvasContent, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    controls::{
        plot::{
            scale::{AxisScale, PlotRect, compute_nice_scale},
            series::{LayerPool, push_horizontal_grid, push_vertical_crosshair},
        },
        treemap::{TreemapColorValue, TreemapItem},
    },
    math::{LogicalPoint, clamp_f32, px},
    theme::TerminalPalette,
};

use crate::{
    analytics::{CoinPnlAttribution, DailyPnlBucket, DrawdownPoint, ExposureRiskSummary},
    format::{format_compact_usd, format_date_short, format_pct, format_signed_pct},
    viewport::{make_plot_rect, timestamp_to_plot_x},
};

const PAD_LEFT: f32 = 58.0;
const PAD_RIGHT: f32 = 12.0;
const PAD_TOP: f32 = 10.0;
const PAD_BOTTOM: f32 = 22.0;

#[derive(Clone, Debug, PartialEq)]
pub struct AxisTick {
    pub coord: f32,
    pub value: f64,
    pub label: SmolStr,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartAxisLabels {
    pub y_ticks: Vec<AxisTick>,
    pub x_ticks: Vec<AxisTick>,
}

#[derive(Clone, Debug)]
pub struct ChartBuildOutput {
    pub content: CanvasContent,
    pub plot: PlotRect,
    pub axes: ChartAxisLabels,
    pub y_min: f64,
    pub y_max: f64,
    pub ts_min: i64,
    pub ts_max: i64,
}

impl Default for ChartBuildOutput {
    fn default() -> Self {
        Self {
            content: CanvasContent::new(),
            plot: PlotRect::new(0.0, 0.0, 0.0, 0.0),
            axes: ChartAxisLabels::default(),
            y_min: 0.0,
            y_max: 1.0,
            ts_min: 0,
            ts_max: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CoinBarHitBox {
    pub coin: SmolStr,
    pub x_min: f32,
    pub x_max: f32,
    pub net_pnl: f64,
}

#[derive(Clone, Debug, Default)]
pub struct ExposureChartData {
    pub long_ratio: f32,
    pub margin_usage_pct: f64,
    pub ltv_pct: Option<f64>,
    pub eff_leverage: f64,
    pub treemap_items: Vec<TreemapItem>,
}

#[derive(Default)]
pub struct SceneScratch {
    pub points_buf: Vec<LogicalPoint>,
    pub mesh_verts: Vec<ColoredVertex>,
    pub mesh_inds: Vec<u32>,
    pub bars_buf: Vec<BarInstance>,
    pub discs_buf: Vec<DiscInstance>,
    pub grid_ys: Vec<f32>,
    pub y_ticks: Vec<AxisTick>,
    pub x_ticks: Vec<AxisTick>,
    pub layer_pool: LayerPool,
}

impl SceneScratch {
    pub fn clear(&mut self) {
        self.points_buf.clear();
        self.mesh_verts.clear();
        self.mesh_inds.clear();
        self.bars_buf.clear();
        self.discs_buf.clear();
        self.grid_ys.clear();
        self.y_ticks.clear();
        self.x_ticks.clear();
    }
}

#[inline(always)]
fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() { v } else { cold_zero() }
}

#[cold]
#[inline(never)]
fn cold_zero() -> f64 {
    0.0
}

fn push_zero_baseline(
    content: &mut CanvasContent,
    plot: PlotRect,
    y_min: f64,
    y_max: f64,
    color: Color,
) {
    if y_min < 0.0 && y_max > 0.0 {
        let zy = plot.value_to_y_linear(0.0, y_min, y_max);
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(plot.x), px(zy)),
                LogicalPoint::new(px(plot.x + plot.width), px(zy)),
            ],
            px(1.0),
            color,
        ));
    }
}

fn build_time_x_ticks(
    plot: PlotRect,
    ts_min: i64,
    ts_max: i64,
    max_ticks: usize,
    tz: UtcOffset,
    out: &mut Vec<AxisTick>,
) {
    out.clear();
    let count = max_ticks.clamp(2, 6);
    if ts_max <= ts_min {
        out.push(AxisTick {
            coord: plot.x + plot.width * 0.5,
            value: ts_min as f64,
            label: format_date_short(ts_min, tz),
        });
        return;
    }
    let span = ts_max.saturating_sub(ts_min);
    for i in 0..count {
        let frac = i as f64 / (count - 1) as f64;
        let ts = ts_min.saturating_add((span as f64 * frac).round() as i64);
        let x = timestamp_to_plot_x(plot, ts, ts_min, ts_max);
        out.push(AxisTick {
            coord: x,
            value: ts as f64,
            label: format_date_short(ts, tz),
        });
    }
}

fn build_area_mesh_from_scratch(
    points: &[LogicalPoint],
    base_y: f32,
    top_col: Color,
    bot_col: Color,
    verts: &mut Vec<ColoredVertex>,
    inds: &mut Vec<u32>,
) -> ColoredMesh {
    verts.clear();
    inds.clear();
    if points.len() < 2 {
        return ColoredMesh::default();
    }
    verts.reserve(points.len() * 2);
    inds.reserve((points.len() - 1) * 6);
    for p in points {
        verts.push(ColoredVertex::new(p.x.0, p.y.0, top_col));
        verts.push(ColoredVertex::new(p.x.0, base_y, bot_col));
    }
    for i in 0..points.len() - 1 {
        let b = (i * 2) as u32;
        inds.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }
    ColoredMesh {
        vertices: verts.clone(),
        indices: inds.clone(),
    }
}

pub fn build_equity_pnl_chart(
    points: &[(i64, f64)],
    canvas_w: f32,
    canvas_h: f32,
    palette: &TerminalPalette,
    is_pnl_mode: bool,
    privacy: bool,
    tz: UtcOffset,
    scratch: &mut SceneScratch,
) -> ChartBuildOutput {
    scratch.clear();
    let Some(plot) = make_plot_rect(canvas_w, canvas_h, PAD_LEFT, PAD_TOP, PAD_RIGHT, PAD_BOTTOM)
    else {
        return ChartBuildOutput::default();
    };
    if points.is_empty() {
        return ChartBuildOutput {
            plot,
            ..ChartBuildOutput::default()
        };
    }

    let mut raw_min = f64::INFINITY;
    let mut raw_max = f64::NEG_INFINITY;
    let mut ts_min = i64::MAX;
    let mut ts_max = i64::MIN;
    for &(ts, val) in points {
        let v = finite_or_zero(val);
        if v < raw_min {
            raw_min = v;
        }
        if v > raw_max {
            raw_max = v;
        }
        if ts < ts_min {
            ts_min = ts;
        }
        if ts > ts_max {
            ts_max = ts;
        }
    }
    if is_pnl_mode {
        raw_min = raw_min.min(0.0);
        raw_max = raw_max.max(0.0);
    }

    let scale = compute_nice_scale(raw_min, raw_max, 5, AxisScale::Linear);
    let mut content = CanvasContent::new();

    for &tick in &scale.ticks {
        let y = plot.value_to_y_linear(tick, scale.min, scale.max);
        scratch.grid_ys.push(y);
        scratch.y_ticks.push(AxisTick {
            coord: y,
            value: tick,
            label: format_compact_usd(tick, privacy),
        });
    }
    push_horizontal_grid(
        &mut content,
        &mut scratch.layer_pool,
        plot,
        &scratch.grid_ys,
        palette.grid_line,
        true,
    );
    push_zero_baseline(&mut content, plot, scale.min, scale.max, palette.divider);

    scratch.points_buf.reserve(points.len());
    for &(ts, val) in points {
        let x = timestamp_to_plot_x(plot, ts, ts_min, ts_max);
        let y = plot.value_to_y_linear(finite_or_zero(val), scale.min, scale.max);
        scratch.points_buf.push(LogicalPoint::new(px(x), px(y)));
    }

    let first_v = finite_or_zero(points.first().map_or(0.0, |p| p.1));
    let last_v = finite_or_zero(points.last().map_or(0.0, |p| p.1));
    let stroke = if is_pnl_mode {
        if last_v >= 0.0 {
            palette.market_up
        } else {
            palette.market_down
        }
    } else if last_v >= first_v {
        palette.market_up
    } else {
        palette.market_down
    };

    let base_y = if is_pnl_mode && scale.min < 0.0 && scale.max > 0.0 {
        plot.value_to_y_linear(0.0, scale.min, scale.max)
    } else {
        plot.y + plot.height
    };
    if scratch.points_buf.len() >= 2 {
        let mesh = build_area_mesh_from_scratch(
            &scratch.points_buf,
            base_y,
            stroke.with_opacity(0.20),
            stroke.with_opacity(0.02),
            &mut scratch.mesh_verts,
            &mut scratch.mesh_inds,
        );
        content.push_mesh(mesh);
        content.push_polyline(
            PolylineLayer::new(scratch.points_buf.clone(), px(1.8), stroke)
                .with_glow(palette.glow.line_width, palette.glow.line_alpha),
        );
    } else if let Some(&pt) = scratch.points_buf.first() {
        content.push_discs(vec![DiscInstance::new(pt, 3.0, stroke)]);
    }

    let max_x_ticks = if plot.width < 220.0 { 3 } else { 5 };
    build_time_x_ticks(plot, ts_min, ts_max, max_x_ticks, tz, &mut scratch.x_ticks);

    ChartBuildOutput {
        content,
        plot,
        axes: ChartAxisLabels {
            y_ticks: scratch.y_ticks.clone(),
            x_ticks: scratch.x_ticks.clone(),
        },
        y_min: scale.min,
        y_max: scale.max,
        ts_min,
        ts_max,
    }
}

pub fn build_drawdown_chart(
    points: &[DrawdownPoint],
    canvas_w: f32,
    canvas_h: f32,
    palette: &TerminalPalette,
    tz: UtcOffset,
    scratch: &mut SceneScratch,
) -> ChartBuildOutput {
    scratch.clear();
    let Some(plot) = make_plot_rect(canvas_w, canvas_h, PAD_LEFT, 8.0, PAD_RIGHT, 20.0) else {
        return ChartBuildOutput::default();
    };
    if points.is_empty() {
        return ChartBuildOutput {
            plot,
            ..ChartBuildOutput::default()
        };
    }

    let mut min_dd = 0.0f64;
    let mut ts_min = i64::MAX;
    let mut ts_max = i64::MIN;
    for pt in points {
        let v = finite_or_zero(pt.drawdown_pct).min(0.0);
        if v < min_dd {
            min_dd = v;
        }
        if pt.timestamp_ms < ts_min {
            ts_min = pt.timestamp_ms;
        }
        if pt.timestamp_ms > ts_max {
            ts_max = pt.timestamp_ms;
        }
    }
    let raw_min = if min_dd > -1.0 { -1.0 } else { min_dd };
    let scale = compute_nice_scale(raw_min, 0.0, 3, AxisScale::Linear);
    let mut content = CanvasContent::new();

    for &tick in &scale.ticks {
        let y = plot.value_to_y_linear(tick, scale.min, scale.max);
        scratch.grid_ys.push(y);
        scratch.y_ticks.push(AxisTick {
            coord: y,
            value: tick,
            label: format_pct(tick),
        });
    }

    scratch.points_buf.reserve(points.len());
    for pt in points {
        let x = timestamp_to_plot_x(plot, pt.timestamp_ms, ts_min, ts_max);
        let y = plot.value_to_y_linear(finite_or_zero(pt.drawdown_pct), scale.min, scale.max);
        scratch.points_buf.push(LogicalPoint::new(px(x), px(y)));
    }
    let zero_y = plot.value_to_y_linear(0.0, scale.min, scale.max);
    if scratch.points_buf.len() >= 2 {
        let mesh = build_area_mesh_from_scratch(
            &scratch.points_buf,
            zero_y,
            palette.market_down.with_opacity(0.24),
            palette.market_down.with_opacity(0.04),
            &mut scratch.mesh_verts,
            &mut scratch.mesh_inds,
        );
        content.push_mesh(mesh);
        content.push_polyline(PolylineLayer::new(
            scratch.points_buf.clone(),
            px(1.5),
            palette.market_down,
        ));
    }
    push_horizontal_grid(
        &mut content,
        &mut scratch.layer_pool,
        plot,
        &scratch.grid_ys,
        palette.grid_line,
        true,
    );
    build_time_x_ticks(plot, ts_min, ts_max, 4, tz, &mut scratch.x_ticks);

    ChartBuildOutput {
        content,
        plot,
        axes: ChartAxisLabels {
            y_ticks: scratch.y_ticks.clone(),
            x_ticks: scratch.x_ticks.clone(),
        },
        y_min: scale.min,
        y_max: scale.max,
        ts_min,
        ts_max,
    }
}

pub fn build_exposure_chart_data(
    summary: &ExposureRiskSummary,
    privacy: bool,
) -> ExposureChartData {
    let treemap_items = summary
        .treemap_tiles
        .iter()
        .map(|tile| TreemapItem {
            id: tile.coin.clone(),
            title: tile.coin.clone(),
            subtitle: format_signed_pct(tile.roe_pct),
            detail: format_compact_usd(tile.notional_usd, privacy),
            weight: tile.notional_usd.max(0.0),
            color: TreemapColorValue::diverging(tile.roe_pct, 25.0),
            highlighted: false,
            dimmed: false,
        })
        .collect();
    ExposureChartData {
        long_ratio: summary.long_ratio,
        margin_usage_pct: summary.margin_usage_pct,
        ltv_pct: summary.ltv_pct,
        eff_leverage: summary.eff_leverage,
        treemap_items,
    }
}

pub fn build_daily_net_pnl_chart(
    buckets: &[DailyPnlBucket],
    canvas_w: f32,
    canvas_h: f32,
    palette: &TerminalPalette,
    privacy: bool,
    tz: UtcOffset,
    scratch: &mut SceneScratch,
) -> ChartBuildOutput {
    scratch.clear();
    let Some(plot) = make_plot_rect(canvas_w, canvas_h, PAD_LEFT, PAD_TOP, PAD_RIGHT, PAD_BOTTOM)
    else {
        return ChartBuildOutput::default();
    };
    if buckets.is_empty() {
        return ChartBuildOutput {
            plot,
            ..ChartBuildOutput::default()
        };
    }

    let mut raw_min = 0.0f64;
    let mut raw_max = 0.0f64;
    for b in buckets {
        let v = finite_or_zero(b.net_pnl);
        if v < raw_min {
            raw_min = v;
        }
        if v > raw_max {
            raw_max = v;
        }
    }
    let scale = compute_nice_scale(raw_min, raw_max, 5, AxisScale::Linear);
    let mut content = CanvasContent::new();

    for &tick in &scale.ticks {
        let y = plot.value_to_y_linear(tick, scale.min, scale.max);
        scratch.grid_ys.push(y);
        scratch.y_ticks.push(AxisTick {
            coord: y,
            value: tick,
            label: format_compact_usd(tick, privacy),
        });
    }
    push_horizontal_grid(
        &mut content,
        &mut scratch.layer_pool,
        plot,
        &scratch.grid_ys,
        palette.grid_line,
        true,
    );
    let zero_y = plot.value_to_y_linear(0.0, scale.min, scale.max);
    push_zero_baseline(&mut content, plot, scale.min, scale.max, palette.divider);

    let count = buckets.len();
    let step_w = plot.width / (count.max(1) as f32);
    let bar_w = clamp_f32(step_w * 0.68, 2.0, 28.0);
    scratch.bars_buf.reserve(count);

    for (idx, bucket) in buckets.iter().enumerate() {
        let val = finite_or_zero(bucket.net_pnl);
        let xc = plot.index_to_x(idx, count);
        let top_y = plot.value_to_y_linear(val, scale.min, scale.max);
        let color = if val >= 0.0 {
            palette.market_up
        } else {
            palette.market_down
        };
        scratch
            .bars_buf
            .push(BarInstance::volume_bar(xc, bar_w, top_y, zero_y, color));
    }
    content.push_bars(scratch.bars_buf.clone());

    let x_step = (count / 5).max(1);
    for (idx, bucket) in buckets.iter().enumerate() {
        if idx % x_step == 0 || idx + 1 == count {
            scratch.x_ticks.push(AxisTick {
                coord: plot.index_to_x(idx, count),
                value: bucket.day_start_ms as f64,
                label: format_date_short(bucket.day_start_ms, tz),
            });
        }
    }

    ChartBuildOutput {
        content,
        plot,
        axes: ChartAxisLabels {
            y_ticks: scratch.y_ticks.clone(),
            x_ticks: scratch.x_ticks.clone(),
        },
        y_min: scale.min,
        y_max: scale.max,
        ts_min: buckets.first().map_or(0, |b| b.day_start_ms),
        ts_max: buckets.last().map_or(0, |b| b.day_start_ms),
    }
}

pub fn build_coin_net_pnl_chart(
    coins: &[CoinPnlAttribution],
    max_bars: usize,
    canvas_w: f32,
    canvas_h: f32,
    palette: &TerminalPalette,
    privacy: bool,
    scratch: &mut SceneScratch,
) -> (ChartBuildOutput, Vec<CoinBarHitBox>) {
    scratch.clear();
    let Some(plot) = make_plot_rect(canvas_w, canvas_h, PAD_LEFT, PAD_TOP, PAD_RIGHT, PAD_BOTTOM)
    else {
        return (ChartBuildOutput::default(), Vec::new());
    };
    let slice_len = coins.len().min(max_bars.max(1));
    if slice_len == 0 {
        return (
            ChartBuildOutput {
                plot,
                ..ChartBuildOutput::default()
            },
            Vec::new(),
        );
    }
    let slice = &coins[..slice_len];

    let mut raw_min = 0.0f64;
    let mut raw_max = 0.0f64;
    for c in slice {
        let v = finite_or_zero(c.net_pnl);
        if v < raw_min {
            raw_min = v;
        }
        if v > raw_max {
            raw_max = v;
        }
    }
    let scale = compute_nice_scale(raw_min, raw_max, 5, AxisScale::Linear);
    let mut content = CanvasContent::new();

    for &tick in &scale.ticks {
        let y = plot.value_to_y_linear(tick, scale.min, scale.max);
        scratch.grid_ys.push(y);
        scratch.y_ticks.push(AxisTick {
            coord: y,
            value: tick,
            label: format_compact_usd(tick, privacy),
        });
    }
    push_horizontal_grid(
        &mut content,
        &mut scratch.layer_pool,
        plot,
        &scratch.grid_ys,
        palette.grid_line,
        true,
    );
    let zero_y = plot.value_to_y_linear(0.0, scale.min, scale.max);
    push_zero_baseline(&mut content, plot, scale.min, scale.max, palette.divider);

    let step_w = plot.width / (slice_len as f32);
    let bar_w = clamp_f32(step_w * 0.64, 4.0, 36.0);
    let mut hit_boxes = Vec::with_capacity(slice_len);
    scratch.bars_buf.reserve(slice_len);

    for (idx, item) in slice.iter().enumerate() {
        let val = finite_or_zero(item.net_pnl);
        let xc = plot.index_to_x(idx, slice_len);
        let top_y = plot.value_to_y_linear(val, scale.min, scale.max);
        let color = if val >= 0.0 {
            palette.market_up
        } else {
            palette.market_down
        };
        scratch
            .bars_buf
            .push(BarInstance::volume_bar(xc, bar_w, top_y, zero_y, color));
        hit_boxes.push(CoinBarHitBox {
            coin: item.coin.clone(),
            x_min: xc - step_w * 0.5,
            x_max: xc + step_w * 0.5,
            net_pnl: val,
        });
        scratch.x_ticks.push(AxisTick {
            coord: xc,
            value: idx as f64,
            label: item.coin.clone(),
        });
    }
    content.push_bars(scratch.bars_buf.clone());

    let output = ChartBuildOutput {
        content,
        plot,
        axes: ChartAxisLabels {
            y_ticks: scratch.y_ticks.clone(),
            x_ticks: scratch.x_ticks.clone(),
        },
        y_min: scale.min,
        y_max: scale.max,
        ts_min: 0,
        ts_max: slice_len as i64,
    };
    (output, hit_boxes)
}

pub fn build_compact_overview_curve(
    points: &[(i64, f64)],
    canvas_w: f32,
    canvas_h: f32,
    palette: &TerminalPalette,
    privacy: bool,
    tz: UtcOffset,
    scratch: &mut SceneScratch,
) -> ChartBuildOutput {
    build_equity_pnl_chart(
        points, canvas_w, canvas_h, palette, false, privacy, tz, scratch,
    )
}

pub fn build_hover_overlay(
    plot: PlotRect,
    x: f32,
    y: f32,
    accent: Color,
    crosshair_color: Color,
) -> CanvasContent {
    let mut content = CanvasContent::new();
    if !(x.is_finite() && y.is_finite() && plot.width > 0.0 && plot.height > 0.0) {
        return content;
    }
    let cx = clamp_f32(x, plot.x, (plot.x + plot.width).max(plot.x));
    let cy = clamp_f32(y, plot.y, (plot.y + plot.height).max(plot.y));
    let mut pool = LayerPool::new();
    push_vertical_crosshair(&mut content, &mut pool, plot, cx, crosshair_color);
    content.push_discs(vec![
        DiscInstance::new(LogicalPoint::new(px(cx), px(cy)), 3.5, accent).with_glow(4.0, 0.35),
    ]);
    content
}

pub fn snap_hover_timestamp(
    points: &[(i64, f64)],
    plot: PlotRect,
    y_min: f64,
    y_max: f64,
    local_x: f32,
) -> Option<(usize, f32, f32)> {
    if points.is_empty()
        || !local_x.is_finite()
        || !(plot.width.is_finite() && plot.width > 0.0)
        || local_x < plot.x
        || local_x > plot.x + plot.width
    {
        return None;
    }
    if points.len() == 1 {
        let x = plot.x + plot.width * 0.5;
        let y = plot.value_to_y_linear(finite_or_zero(points[0].1), y_min, y_max);
        return Some((0, x, y));
    }
    let ts_min = points[0].0;
    let ts_max = points[points.len() - 1].0;
    let span = ts_max.saturating_sub(ts_min);
    if span <= 0 {
        let idx = plot.x_to_index(local_x, points.len())?;
        let x = plot.index_to_x(idx, points.len());
        let y = plot.value_to_y_linear(finite_or_zero(points[idx].1), y_min, y_max);
        return Some((idx, x, y));
    }
    let norm = clamp_f32((local_x - plot.x) / plot.width, 0.0, 1.0);
    let target_ts = ts_min.saturating_add((span as f64 * f64::from(norm)).round() as i64);
    let pos = points.partition_point(|&(ts, _)| ts < target_ts);
    let idx = if pos == 0 {
        0
    } else if pos >= points.len() {
        points.len() - 1
    } else {
        let left_dist = target_ts.saturating_sub(points[pos - 1].0).abs();
        let right_dist = points[pos].0.saturating_sub(target_ts).abs();
        if left_dist <= right_dist {
            pos - 1
        } else {
            pos
        }
    };
    let x = timestamp_to_plot_x(plot, points[idx].0, ts_min, ts_max);
    let y = plot.value_to_y_linear(finite_or_zero(points[idx].1), y_min, y_max);
    Some((idx, x, y))
}

pub fn hit_test_bar_index(count: usize, plot: PlotRect, local_x: f32) -> Option<usize> {
    plot.x_to_index(local_x, count)
}

pub fn hit_test_coin_bar(boxes: &[CoinBarHitBox], local_x: f32) -> Option<usize> {
    if !local_x.is_finite() || boxes.is_empty() {
        return None;
    }
    boxes
        .iter()
        .position(|b| local_x >= b.x_min && local_x <= b.x_max)
}
