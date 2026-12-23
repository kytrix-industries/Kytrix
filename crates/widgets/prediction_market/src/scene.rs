use smol_str::SmolStr;
use time::{OffsetDateTime, UtcOffset};
use ui::{
    chart::{ChartContent, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalPoint, clamp_f32, px},
    theme::{Theme, relative_luminance},
};

use crate::{
    config::{CurveStyle, DepthYAxisUnit, MAX_CHART_CURVES, OddsDisplayUnit, ProbabilityScaleMode},
    math::{
        DecimateTarget, DepthCurvePoint, YRange, adaptive_probability_ticks, decimate_column_4pt,
        format_compact_shares, format_compact_usdc, format_odds, format_prob_delta, map_prob_to_y,
        y_to_prob,
    },
    store::{PredictionBookEngine, SeriesStore},
    viewport::{ChartViewport, PlotRect},
};

pub const AXIS_RIGHT_WIDTH: f32 = 58.0;
pub const AXIS_BOTTOM_HEIGHT: f32 = 22.0;
pub const PLOT_TOP_PAD: f32 = 6.0;
pub const PILL_HEIGHT: f32 = 18.0;
pub const PILL_MIN_SPACING: f32 = 20.0;
pub const DEPTH_AXIS_LEFT_WIDTH: f32 = 54.0;

pub fn curve_color(theme: &Theme, color_idx: u8) -> Color {
    let idx = usize::from(color_idx) % MAX_CHART_CURVES;
    if idx < 6 {
        theme.palette.chart_series[idx]
    } else {
        theme.palette.follow_groups[idx - 6].dot
    }
}

pub fn contrast_fg(theme: &Theme, bg: Color) -> Color {
    if relative_luminance(bg) > 0.36 {
        theme.palette.chart_contrast_ink
    } else {
        theme.palette.text_primary
    }
}

pub fn compute_plot_rect(total_w: f32, total_h: f32) -> PlotRect {
    let w = (total_w - AXIS_RIGHT_WIDTH).max(40.0);
    let h = (total_h - AXIS_BOTTOM_HEIGHT - PLOT_TOP_PAD).max(40.0);
    PlotRect::new(0.0, PLOT_TOP_PAD, w, h)
}

pub fn compute_depth_plot_rect(total_w: f32, total_h: f32) -> PlotRect {
    let w = (total_w - DEPTH_AXIS_LEFT_WIDTH - 8.0).max(40.0);
    let h = (total_h - AXIS_BOTTOM_HEIGHT - PLOT_TOP_PAD).max(40.0);
    PlotRect::new(DEPTH_AXIS_LEFT_WIDTH, PLOT_TOP_PAD, w, h)
}

#[derive(Clone, Debug, Default)]
pub struct SceneScratch {
    pub points: Vec<LogicalPoint>,
    pub y_ticks: Vec<f64>,
    pub pill_candidates: Vec<PillCandidate>,
    pub depth_bid_pts: Vec<LogicalPoint>,
    pub depth_ask_pts: Vec<LogicalPoint>,
}

#[derive(Clone, Copy, Debug)]
pub struct PillCandidate {
    pub curve_idx: usize,
    pub y_raw: f32,
    pub y_placed: f32,
    pub prob: f64,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct YTickLabel {
    pub y: f32,
    pub text: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XTickLabel {
    pub x: f32,
    pub text: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RightPillLayout {
    pub curve_idx: usize,
    pub y_placed: f32,
    pub label: SmolStr,
    pub bg: Color,
    pub fg: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BaseChartOutput {
    pub content: ChartContent,
    pub plot: PlotRect,
    pub y_range: YRange,
    pub y_ticks: Vec<YTickLabel>,
    pub x_ticks: Vec<XTickLabel>,
    pub right_pills: Vec<RightPillLayout>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HoverCurveReadout {
    pub curve_idx: usize,
    pub label: SmolStr,
    pub value_text: SmolStr,
    pub prob: f64,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RulerReadout {
    pub delta_prob_text: SmolStr,
    pub delta_pct_text: SmolStr,
    pub delta_time_text: SmolStr,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HoverOverlayOutput {
    pub content: ChartContent,
    pub hover_x: Option<f32>,
    pub hover_y: Option<f32>,
    pub hover_ts_text: Option<SmolStr>,
    pub hover_prob_text: Option<SmolStr>,
    pub curve_readouts: Vec<HoverCurveReadout>,
    pub ruler_readout: Option<RulerReadout>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CachedBaseCurve {
    pub curve_idx: usize,
    pub points: Vec<LogicalPoint>,
    pub base_color: Color,
    pub has_beacon: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CachedBaseChart {
    pub static_layers: ChartContent,
    pub curves: Vec<CachedBaseCurve>,
    pub single_curve: bool,
    pub show_area_fill: bool,
    pub plot_bottom: f32,
    pub beacon_width: f32,
    pub beacon_alpha: f32,
}

impl CachedBaseChart {
    pub fn compose_content(&self, hovered_curve_idx: Option<usize>) -> ChartContent {
        let mut content = self.static_layers.clone();
        let mut beacons: Vec<DiscInstance> = Vec::with_capacity(self.curves.len());
        for curve in &self.curves {
            let is_dimmed = hovered_curve_idx.is_some_and(|h| h != curve.curve_idx);
            let color = if is_dimmed {
                curve.base_color.with_opacity(0.28)
            } else {
                curve.base_color
            };
            if self.single_curve && self.show_area_fill && curve.points.len() >= 2 {
                content.push_mesh(ColoredMesh::area_strip(
                    &curve.points,
                    self.plot_bottom,
                    color.with_opacity(0.24),
                    color.with_opacity(0.01),
                ));
            }
            let stroke_w = if self.single_curve || hovered_curve_idx == Some(curve.curve_idx) {
                2.2
            } else {
                1.75
            };
            content.push_polyline(PolylineLayer::new(
                curve.points.clone(),
                px(stroke_w),
                color,
            ));
            if curve.has_beacon
                && !is_dimmed
                && let Some(&last_pt) = curve.points.last()
            {
                beacons.push(
                    DiscInstance::new(last_pt, 3.2, color)
                        .with_glow(self.beacon_width, self.beacon_alpha),
                );
            }
        }
        if !beacons.is_empty() {
            content.push_discs(beacons);
        }
        content
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthBaseMeta {
    pub plot: PlotRect,
    pub x_min: f64,
    pub x_max: f64,
    pub y_max: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DepthBaseOutput {
    pub content: ChartContent,
    pub plot: PlotRect,
    pub x_min: f64,
    pub x_max: f64,
    pub y_max: f64,
    pub y_ticks: Vec<YTickLabel>,
    pub x_ticks: Vec<XTickLabel>,
    pub mid_x: Option<f32>,
}

impl DepthBaseOutput {
    pub const fn meta(&self) -> DepthBaseMeta {
        DepthBaseMeta {
            plot: self.plot,
            x_min: self.x_min,
            x_max: self.x_max,
            y_max: self.y_max,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DepthHoverOutput {
    pub content: ChartContent,
    pub hover_x: Option<f32>,
    pub hover_y: Option<f32>,
    pub side_is_bid: bool,
    pub price_text: SmolStr,
    pub cum_text: SmolStr,
    pub avg_price_text: SmolStr,
}

pub fn resolve_pill_collisions(items: &mut [PillCandidate], top: f32, bottom: f32) {
    if items.is_empty() || !top.is_finite() || !bottom.is_finite() {
        return;
    }
    let half = PILL_HEIGHT * 0.5;
    let lo = top + half;
    let hi = (bottom - half).max(lo);
    items.sort_by(|a, b| a.y_raw.total_cmp(&b.y_raw));

    for item in items.iter_mut() {
        item.y_placed = clamp_f32(item.y_raw, lo, hi);
    }
    if items.len() == 1 {
        return;
    }

    let available = (hi - lo).max(0.0);
    let min_gap = if available >= PILL_MIN_SPACING * ((items.len() - 1) as f32) {
        PILL_MIN_SPACING
    } else {
        (available / ((items.len() - 1) as f32)).max(PILL_HEIGHT)
    };

    for i in 1..items.len() {
        let min_y = items[i - 1].y_placed + min_gap;
        if items[i].y_placed < min_y {
            items[i].y_placed = min_y;
        }
    }

    if let Some(last) = items.last_mut()
        && last.y_placed > hi
    {
        last.y_placed = hi;
        for i in (0..items.len() - 1).rev() {
            let max_y = items[i + 1].y_placed - min_gap;
            if items[i].y_placed > max_y {
                items[i].y_placed = max_y;
            }
        }
    }

    if items[0].y_placed < lo {
        items[0].y_placed = lo;
        for i in 1..items.len() {
            let min_y = items[i - 1].y_placed + min_gap;
            if items[i].y_placed < min_y {
                items[i].y_placed = min_y.min(hi);
            }
        }
    }

    for item in items.iter_mut() {
        item.y_placed = clamp_f32(item.y_placed, lo, hi);
    }
}

pub fn compute_y_range(
    series: &SeriesStore,
    visible_indices: &[usize],
    viewport: &ChartViewport,
    mode: ProbabilityScaleMode,
) -> YRange {
    if let Some(custom) = viewport.user_y_range {
        return custom;
    }
    match mode {
        ProbabilityScaleMode::Full01 => YRange::sanitized(0.0, 1.0),
        ProbabilityScaleMode::Auto => {
            if let Some((min_p, max_p)) =
                series.y_bounds(visible_indices, viewport.view_x_min, viewport.view_x_max)
            {
                let span = (max_p - min_p).max(0.08);
                let pad = span * 0.12;
                let lo = (min_p - pad).max(0.0);
                let hi = (max_p + pad).min(1.0);
                YRange::sanitized(lo, hi)
            } else {
                YRange::sanitized(0.0, 1.0)
            }
        }
        ProbabilityScaleMode::Logit => {
            if let Some((min_p, max_p)) =
                series.y_bounds(visible_indices, viewport.view_x_min, viewport.view_x_max)
            {
                let lo = (min_p * 0.85).clamp(0.001, 0.99);
                let hi = (1.0 - (1.0 - max_p) * 0.85).clamp(0.01, 0.999);
                YRange::sanitized(lo, hi)
            } else {
                YRange::sanitized(0.01, 0.99)
            }
        }
    }
}

pub fn format_time_tick(ts_ms: i64, span_ms: i64) -> SmolStr {
    let secs = ts_ms / 1_000;
    let Ok(dt) = OffsetDateTime::from_unix_timestamp(secs) else {
        return SmolStr::new_static("--:--");
    };
    let utc = dt.to_offset(UtcOffset::UTC);
    if span_ms <= 2 * 86_400_000 {
        SmolStr::from(format!("{:02}:{:02}", utc.hour(), utc.minute()))
    } else if span_ms <= 60 * 86_400_000 {
        SmolStr::from(format!("{:02}/{:02}", u8::from(utc.month()), utc.day()))
    } else {
        SmolStr::from(format!(
            "{:02}-{:02}",
            utc.year() % 100,
            u8::from(utc.month())
        ))
    }
}

pub fn format_hover_time(ts_ms: i64) -> SmolStr {
    let secs = ts_ms / 1_000;
    let Ok(dt) = OffsetDateTime::from_unix_timestamp(secs) else {
        return SmolStr::new_static("--:--");
    };
    let utc = dt.to_offset(UtcOffset::UTC);
    SmolStr::from(format!(
        "{:02}/{:02} {:02}:{:02}",
        u8::from(utc.month()),
        utc.day(),
        utc.hour(),
        utc.minute()
    ))
}

pub fn format_duration_delta(delta_ms: i64) -> SmolStr {
    let abs_secs = delta_ms.abs() / 1_000;
    let sign = if delta_ms >= 0 { "+" } else { "-" };
    if abs_secs < 3_600 {
        SmolStr::from(format!("{sign}{}m", abs_secs / 60))
    } else if abs_secs < 86_400 {
        let h = abs_secs / 3_600;
        let m = (abs_secs % 3_600) / 60;
        SmolStr::from(format!("{sign}{h}h {m}m"))
    } else {
        let d = abs_secs / 86_400;
        let h = (abs_secs % 86_400) / 3_600;
        SmolStr::from(format!("{sign}{d}d {h}h"))
    }
}

#[derive(Clone, Copy)]
pub struct BaseChartParams<'a> {
    pub theme: &'a Theme,
    pub total_w: f32,
    pub total_h: f32,
    pub scale_mode: ProbabilityScaleMode,
    pub odds_unit: OddsDisplayUnit,
    pub curve_style: CurveStyle,
    pub show_area_fill: bool,
    pub show_spread_guides: bool,
    pub show_midline_50: bool,
    pub visible_indices: &'a [usize],
    pub hovered_curve_idx: Option<usize>,
    pub best_bid: Option<f64>,
    pub best_ask: Option<f64>,
}

pub fn build_base_chart_scene(
    series: &SeriesStore,
    viewport: &ChartViewport,
    params: BaseChartParams<'_>,
    scratch: &mut SceneScratch,
) -> BaseChartOutput {
    build_base_chart_scene_inner(series, viewport, params, scratch, None)
}

pub fn build_base_chart_scene_with_cache(
    series: &SeriesStore,
    viewport: &ChartViewport,
    params: BaseChartParams<'_>,
    scratch: &mut SceneScratch,
    cache: &mut CachedBaseChart,
) -> BaseChartOutput {
    build_base_chart_scene_inner(series, viewport, params, scratch, Some(cache))
}

fn build_base_chart_scene_inner(
    series: &SeriesStore,
    viewport: &ChartViewport,
    params: BaseChartParams<'_>,
    scratch: &mut SceneScratch,
    mut cache_out: Option<&mut CachedBaseChart>,
) -> BaseChartOutput {
    let BaseChartParams {
        theme,
        total_w,
        total_h,
        scale_mode,
        odds_unit,
        curve_style,
        show_area_fill,
        show_spread_guides,
        show_midline_50,
        visible_indices,
        hovered_curve_idx,
        best_bid,
        best_ask,
    } = params;

    let plot = compute_plot_rect(total_w, total_h);
    let capped_count = visible_indices.len().min(MAX_CHART_CURVES);
    let active_indices = &visible_indices[..capped_count];
    let y_range = compute_y_range(series, active_indices, viewport, scale_mode);

    let mut content = ChartContent::new();
    let has_series_data = active_indices.iter().any(|&idx| {
        series
            .curves
            .get(idx)
            .is_some_and(|c| !c.timestamps.is_empty())
    });

    if !has_series_data {
        if let Some(cache) = cache_out.as_deref_mut() {
            cache.static_layers = ChartContent::new();
            cache.curves.clear();
        }
        return BaseChartOutput {
            content,
            plot,
            y_range,
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            right_pills: Vec::new(),
        };
    }

    adaptive_probability_ticks(scale_mode, y_range, plot.h, 28.0, &mut scratch.y_ticks);
    let mut raw_y_ticks = Vec::with_capacity(scratch.y_ticks.len());
    for &p in &scratch.y_ticks {
        let y = map_prob_to_y(p, scale_mode, y_range, plot.top(), plot.bottom());
        raw_y_ticks.push(YTickLabel {
            y,
            text: format_odds(p, odds_unit),
        });
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(plot.left()), px(y)),
                LogicalPoint::new(px(plot.right()), px(y)),
            ],
            px(1.0),
            theme.palette.grid_line,
        ));
    }

    let span_ms = (viewport.view_x_max - viewport.view_x_min).max(1);
    let x_tick_count = ((plot.w / 110.0).floor() as usize).clamp(2, 7);
    let mut x_ticks = Vec::with_capacity(x_tick_count);
    let mut last_x_px = f32::NEG_INFINITY;
    for i in 0..x_tick_count {
        let frac = (i as f64 + 0.5) / x_tick_count as f64;
        let ts = viewport.view_x_min + (span_ms as f64 * frac).round() as i64;
        let x = viewport.ts_to_x(ts, plot);
        if x < plot.left() + 18.0 || x > plot.right() - 22.0 || x - last_x_px < 56.0 {
            continue;
        }
        last_x_px = x;
        x_ticks.push(XTickLabel {
            x,
            text: format_time_tick(ts, span_ms),
        });
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(x), px(plot.top())),
                LogicalPoint::new(px(x), px(plot.bottom())),
            ],
            px(1.0),
            theme.palette.grid_line,
        ));
    }

    if show_midline_50 && 0.5 >= y_range.min && 0.5 <= y_range.max {
        let y_50 = map_prob_to_y(0.5, scale_mode, y_range, plot.top(), plot.bottom());
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(plot.left()), px(y_50)),
                    LogicalPoint::new(px(plot.right()), px(y_50)),
                ],
                px(1.0),
                theme.palette.text_muted.with_opacity(0.45),
            )
            .with_dash(4.0, 4.0),
        );
    }

    let single_curve = active_indices.len() == 1;
    if show_spread_guides && single_curve {
        if let Some(bid) = best_bid
            && bid >= y_range.min
            && bid <= y_range.max
        {
            let y_bid = map_prob_to_y(bid, scale_mode, y_range, plot.top(), plot.bottom());
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(plot.left()), px(y_bid)),
                        LogicalPoint::new(px(plot.right()), px(y_bid)),
                    ],
                    px(1.0),
                    theme.palette.market_up.with_opacity(0.60),
                )
                .with_dash(3.0, 3.0),
            );
        }
        if let Some(ask) = best_ask
            && ask >= y_range.min
            && ask <= y_range.max
        {
            let y_ask = map_prob_to_y(ask, scale_mode, y_range, plot.top(), plot.bottom());
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(plot.left()), px(y_ask)),
                        LogicalPoint::new(px(plot.right()), px(y_ask)),
                    ],
                    px(1.0),
                    theme.palette.market_down.with_opacity(0.60),
                )
                .with_dash(3.0, 3.0),
            );
        }
    }

    if let Some(cache) = cache_out.as_deref_mut() {
        cache.static_layers = content.clone();
        cache.curves.clear();
        cache.single_curve = single_curve;
        cache.show_area_fill = show_area_fill;
        cache.plot_bottom = plot.bottom();
        cache.beacon_width = theme.palette.glow.beacon_width;
        cache.beacon_alpha = theme.palette.glow.beacon_alpha;
    }

    scratch.pill_candidates.clear();
    let mut beacons: Vec<DiscInstance> = Vec::with_capacity(active_indices.len());

    for &curve_idx in active_indices {
        let Some(curve) = series.curves.get(curve_idx) else {
            continue;
        };
        decimate_column_4pt(
            &curve.timestamps,
            &curve.probs,
            DecimateTarget {
                x_min: viewport.view_x_min,
                x_max: viewport.view_x_max,
                plot_left: plot.left(),
                plot_width: plot.w,
                mode: scale_mode,
                y_range,
                plot_top: plot.top(),
                plot_bottom: plot.bottom(),
                style: curve_style,
            },
            &mut scratch.points,
        );
        if scratch.points.is_empty() {
            continue;
        }
        let base_color = curve_color(theme, curve.color_idx);
        let is_dimmed = hovered_curve_idx.is_some_and(|h| h != curve_idx);
        let color = if is_dimmed {
            base_color.with_opacity(0.28)
        } else {
            base_color
        };
        let has_beacon = scratch
            .points
            .last()
            .is_some_and(|p| p.x.0 >= plot.left() - 2.0 && p.x.0 <= plot.right() + 2.0);
        if single_curve && show_area_fill && scratch.points.len() >= 2 {
            content.push_mesh(ColoredMesh::area_strip(
                &scratch.points,
                plot.bottom(),
                color.with_opacity(0.24),
                color.with_opacity(0.01),
            ));
        }
        let stroke_w = if single_curve || hovered_curve_idx == Some(curve_idx) {
            2.2
        } else {
            1.75
        };
        let line_pts = scratch.points.clone();
        if let Some(cache) = cache_out.as_deref_mut() {
            cache.curves.push(CachedBaseCurve {
                curve_idx,
                points: line_pts.clone(),
                base_color,
                has_beacon,
            });
        }
        content.push_polyline(PolylineLayer::new(line_pts, px(stroke_w), color));
        if has_beacon
            && !is_dimmed
            && let Some(&last_pt) = scratch.points.last()
        {
            beacons.push(DiscInstance::new(last_pt, 3.2, color).with_glow(
                theme.palette.glow.beacon_width,
                theme.palette.glow.beacon_alpha,
            ));
        }

        if let Some(last_prob) = curve.last_prob {
            let y_raw = map_prob_to_y(last_prob, scale_mode, y_range, plot.top(), plot.bottom());
            scratch.pill_candidates.push(PillCandidate {
                curve_idx,
                y_raw,
                y_placed: y_raw,
                prob: last_prob,
                color: base_color,
            });
        }
    }

    if !beacons.is_empty() {
        content.push_discs(beacons);
    }

    let max_pills = ((plot.h / PILL_MIN_SPACING).floor() as usize).max(1);
    if scratch.pill_candidates.len() > max_pills {
        scratch
            .pill_candidates
            .sort_by(|a, b| b.prob.total_cmp(&a.prob));
        scratch.pill_candidates.truncate(max_pills);
    }
    resolve_pill_collisions(&mut scratch.pill_candidates, plot.top(), plot.bottom());
    let right_pills: Vec<RightPillLayout> = scratch
        .pill_candidates
        .iter()
        .map(|cand| RightPillLayout {
            curve_idx: cand.curve_idx,
            y_placed: cand.y_placed,
            label: format_odds(cand.prob, odds_unit),
            bg: cand.color,
            fg: contrast_fg(theme, cand.color),
        })
        .collect();

    let y_ticks: Vec<YTickLabel> = raw_y_ticks
        .into_iter()
        .filter(|tick| {
            tick.y >= plot.top() + 7.0
                && tick.y <= plot.bottom() - 7.0
                && !right_pills
                    .iter()
                    .any(|p| (p.y_placed - tick.y).abs() < PILL_HEIGHT)
        })
        .collect();

    BaseChartOutput {
        content,
        plot,
        y_range,
        y_ticks,
        x_ticks,
        right_pills,
    }
}

#[derive(Clone, Copy)]
pub struct HoverOverlayParams<'a> {
    pub theme: &'a Theme,
    pub plot: PlotRect,
    pub y_range: YRange,
    pub scale_mode: ProbabilityScaleMode,
    pub odds_unit: OddsDisplayUnit,
    pub visible_indices: &'a [usize],
}

pub fn build_hover_overlay_scene(
    series: &SeriesStore,
    viewport: &ChartViewport,
    params: HoverOverlayParams<'_>,
) -> HoverOverlayOutput {
    let HoverOverlayParams {
        theme,
        plot,
        y_range,
        scale_mode,
        odds_unit,
        visible_indices,
    } = params;

    let mut content = ChartContent::new();
    let mut curve_readouts = Vec::new();
    let mut hover_x = None;
    let mut hover_y = None;
    let mut hover_ts_text = None;
    let mut hover_prob_text = None;
    let mut ruler_readout = None;

    if let Some(book_p) = viewport.book_hover_price
        && book_p >= y_range.min
        && book_p <= y_range.max
    {
        let y = map_prob_to_y(book_p, scale_mode, y_range, plot.top(), plot.bottom());
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(plot.left()), px(y)),
                    LogicalPoint::new(px(plot.right()), px(y)),
                ],
                px(1.25),
                theme.palette.accent.with_opacity(0.78),
            )
            .with_dash(5.0, 4.0),
        );
    }

    if let Some(cursor) = viewport.hover_pos
        && plot.contains(cursor)
    {
        let x_h = cursor.x.0.clamp(plot.left(), plot.right());
        let y_h = cursor.y.0.clamp(plot.top(), plot.bottom());
        let ts_h = viewport.x_to_ts(x_h, plot);
        let prob_h = y_to_prob(y_h, scale_mode, y_range, plot.top(), plot.bottom());

        hover_x = Some(x_h);
        hover_y = Some(y_h);
        hover_ts_text = Some(format_hover_time(ts_h));
        hover_prob_text = Some(format_odds(prob_h, odds_unit));

        if x_h < plot.right() - 1.0 {
            let mask_color = theme.palette.chart_contrast_ink.with_opacity(0.64);
            content.push_mesh(ColoredMesh {
                vertices: vec![
                    ColoredVertex::new(x_h, plot.top(), mask_color),
                    ColoredVertex::new(plot.right(), plot.top(), mask_color),
                    ColoredVertex::new(plot.right(), plot.bottom(), mask_color),
                    ColoredVertex::new(x_h, plot.bottom(), mask_color),
                ],
                indices: vec![0, 1, 2, 0, 2, 3],
            });
        }

        let cross_color = theme.palette.text_muted.with_opacity(0.55);
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(x_h), px(plot.top())),
                    LogicalPoint::new(px(x_h), px(plot.bottom())),
                ],
                px(1.0),
                cross_color,
            )
            .with_dash(4.0, 4.0),
        );
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(plot.left()), px(y_h)),
                    LogicalPoint::new(px(plot.right()), px(y_h)),
                ],
                px(1.0),
                cross_color,
            )
            .with_dash(4.0, 4.0),
        );

        let capped = visible_indices.len().min(MAX_CHART_CURVES);
        let mut dots = Vec::with_capacity(capped);
        for &curve_idx in &visible_indices[..capped] {
            let Some(curve) = series.curves.get(curve_idx) else {
                continue;
            };
            let Some((_ts, prob)) = series.sample_at_or_before(curve_idx, ts_h) else {
                continue;
            };
            let y_dot = map_prob_to_y(prob, scale_mode, y_range, plot.top(), plot.bottom());
            let color = curve_color(theme, curve.color_idx);
            dots.push(DiscInstance::new(
                LogicalPoint::new(px(x_h), px(y_dot)),
                3.6,
                color,
            ));
            curve_readouts.push(HoverCurveReadout {
                curve_idx,
                label: curve.label.clone(),
                value_text: format_odds(prob, odds_unit),
                prob,
                color,
            });
        }
        curve_readouts.sort_by(|a, b| b.prob.total_cmp(&a.prob));
        if !dots.is_empty() {
            content.push_discs(dots);
        }

        if let Some((t0, p0)) = viewport.ruler_anchor {
            let x0 = viewport.ts_to_x(t0, plot).clamp(plot.left(), plot.right());
            let y0 = map_prob_to_y(p0, scale_mode, y_range, plot.top(), plot.bottom());
            let left_x = x0.min(x_h);
            let right_x = x0.max(x_h);
            let band_color = theme.palette.accent.with_opacity(0.10);
            content.push_mesh(ColoredMesh {
                vertices: vec![
                    ColoredVertex::new(left_x, plot.top(), band_color),
                    ColoredVertex::new(right_x, plot.top(), band_color),
                    ColoredVertex::new(right_x, plot.bottom(), band_color),
                    ColoredVertex::new(left_x, plot.bottom(), band_color),
                ],
                indices: vec![0, 1, 2, 0, 2, 3],
            });
            let accent = theme.palette.accent;
            content.push_polyline(PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(x0), px(plot.top())),
                    LogicalPoint::new(px(x0), px(plot.bottom())),
                ],
                px(1.25),
                accent,
            ));
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(x0), px(y0)),
                        LogicalPoint::new(px(x_h), px(y_h)),
                    ],
                    px(1.5),
                    accent,
                )
                .with_dash(4.0, 3.0),
            );
            let rel_pct = ((prob_h - p0) / p0.max(1e-4)) * 100.0;
            let pct_sign = if rel_pct > 0.0 { "+" } else { "" };
            ruler_readout = Some(RulerReadout {
                delta_prob_text: format_prob_delta(prob_h - p0, odds_unit),
                delta_pct_text: SmolStr::from(format!("{pct_sign}{rel_pct:.1}%")),
                delta_time_text: format_duration_delta(ts_h - t0),
                x: (x0 + x_h) * 0.5,
                y: (y0 + y_h) * 0.5,
            });
        }
    }

    HoverOverlayOutput {
        content,
        hover_x,
        hover_y,
        hover_ts_text,
        hover_prob_text,
        curve_readouts,
        ruler_readout,
    }
}

pub fn build_depth_base_scene(
    book: &PredictionBookEngine,
    theme: &Theme,
    total_w: f32,
    total_h: f32,
    odds_unit: OddsDisplayUnit,
    depth_unit: DepthYAxisUnit,
    scratch: &mut SceneScratch,
) -> DepthBaseOutput {
    let plot = compute_depth_plot_rect(total_w, total_h);
    let mut content = ChartContent::new();

    let mut x_min = 1.0f64;
    let mut x_max = 0.0f64;
    let mut y_max = 0.0f64;

    for pt in &book.depth_bids {
        x_min = x_min.min(pt.price);
        x_max = x_max.max(pt.price);
        y_max = y_max.max(pt.cum_y);
    }
    for pt in &book.depth_asks {
        x_min = x_min.min(pt.price);
        x_max = x_max.max(pt.price);
        y_max = y_max.max(pt.cum_y);
    }

    if x_max <= x_min {
        x_min = 0.0;
        x_max = 1.0;
    } else {
        let pad = ((x_max - x_min) * 0.04).max(0.01);
        x_min = (x_min - pad).max(0.0);
        x_max = (x_max + pad).min(1.0);
    }
    if y_max <= 0.0 {
        y_max = 100.0;
    } else {
        y_max *= 1.1;
    }

    let x_span = (x_max - x_min).max(1e-6);
    let map_x = |price: f64| -> f32 { plot.left() + (((price - x_min) / x_span) as f32) * plot.w };
    let map_y =
        |cum: f64| -> f32 { plot.bottom() - ((cum / y_max).clamp(0.0, 1.0) as f32) * plot.h };

    let y_tick_count = 4usize;
    let mut y_ticks = Vec::with_capacity(y_tick_count);
    let mut last_dy = f32::INFINITY;
    for i in 1..=y_tick_count {
        let val = y_max * (i as f64 / y_tick_count as f64);
        let y = map_y(val);
        if y < plot.top() + 6.0 || (last_dy - y).abs() < 18.0 {
            continue;
        }
        last_dy = y;
        let text = match depth_unit {
            DepthYAxisUnit::Shares => format_compact_shares(val),
            DepthYAxisUnit::NotionalUsdc => format_compact_usdc(val),
        };
        y_ticks.push(YTickLabel { y, text });
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(plot.left()), px(y)),
                LogicalPoint::new(px(plot.right()), px(y)),
            ],
            px(1.0),
            theme.palette.grid_line,
        ));
    }

    let x_tick_count = 5usize;
    let mut x_ticks = Vec::with_capacity(x_tick_count);
    let mut last_dx = f32::NEG_INFINITY;
    for i in 0..x_tick_count {
        let frac = (i as f64 + 0.5) / x_tick_count as f64;
        let price = x_min + x_span * frac;
        let x = map_x(price);
        if x < plot.left() + 14.0 || x > plot.right() - 20.0 || x - last_dx < 52.0 {
            continue;
        }
        last_dx = x;
        x_ticks.push(XTickLabel {
            x,
            text: format_odds(price, odds_unit),
        });
    }

    scratch.depth_bid_pts.clear();
    if let Some(first) = book.depth_bids.first() {
        let mut prev_y = map_y(0.0);
        let mut prev_x = map_x(first.price);
        scratch
            .depth_bid_pts
            .push(LogicalPoint::new(px(prev_x), px(prev_y)));
        for pt in &book.depth_bids {
            let x = map_x(pt.price);
            let y = map_y(pt.cum_y);
            if (x - prev_x).abs() > 0.01 {
                scratch
                    .depth_bid_pts
                    .push(LogicalPoint::new(px(x), px(prev_y)));
            }
            scratch.depth_bid_pts.push(LogicalPoint::new(px(x), px(y)));
            prev_x = x;
            prev_y = y;
        }
        scratch.depth_bid_pts.reverse();
    }

    if scratch.depth_bid_pts.len() >= 2 {
        content.push_mesh(ColoredMesh::area_strip(
            &scratch.depth_bid_pts,
            plot.bottom(),
            theme.palette.market_up.with_opacity(0.28),
            theme.palette.market_up.with_opacity(0.03),
        ));
        content.push_polyline(PolylineLayer::new(
            scratch.depth_bid_pts.clone(),
            px(1.75),
            theme.palette.market_up,
        ));
    }

    scratch.depth_ask_pts.clear();
    if let Some(first) = book.depth_asks.first() {
        let mut prev_y = map_y(0.0);
        let mut prev_x = map_x(first.price);
        scratch
            .depth_ask_pts
            .push(LogicalPoint::new(px(prev_x), px(prev_y)));
        for pt in &book.depth_asks {
            let x = map_x(pt.price);
            let y = map_y(pt.cum_y);
            if (x - prev_x).abs() > 0.01 {
                scratch
                    .depth_ask_pts
                    .push(LogicalPoint::new(px(x), px(prev_y)));
            }
            scratch.depth_ask_pts.push(LogicalPoint::new(px(x), px(y)));
            prev_x = x;
            prev_y = y;
        }
    }

    if scratch.depth_ask_pts.len() >= 2 {
        content.push_mesh(ColoredMesh::area_strip(
            &scratch.depth_ask_pts,
            plot.bottom(),
            theme.palette.market_down.with_opacity(0.28),
            theme.palette.market_down.with_opacity(0.03),
        ));
        content.push_polyline(PolylineLayer::new(
            scratch.depth_ask_pts.clone(),
            px(1.75),
            theme.palette.market_down,
        ));
    }

    let mid_x = book.mid_price.map(|mid| {
        let mx = map_x(mid);
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(mx), px(plot.top())),
                    LogicalPoint::new(px(mx), px(plot.bottom())),
                ],
                px(1.0),
                theme.palette.text_muted.with_opacity(0.55),
            )
            .with_dash(4.0, 4.0),
        );
        mx
    });

    DepthBaseOutput {
        content,
        plot,
        x_min,
        x_max,
        y_max,
        y_ticks,
        x_ticks,
        mid_x,
    }
}

pub fn build_depth_hover_scene(
    book: &PredictionBookEngine,
    base: DepthBaseMeta,
    hover_pos: Option<LogicalPoint>,
    theme: &Theme,
    odds_unit: OddsDisplayUnit,
    depth_unit: DepthYAxisUnit,
) -> DepthHoverOutput {
    let mut content = ChartContent::new();
    let Some(cursor) = hover_pos else {
        return DepthHoverOutput {
            content,
            hover_x: None,
            hover_y: None,
            side_is_bid: true,
            price_text: SmolStr::new_static(""),
            cum_text: SmolStr::new_static(""),
            avg_price_text: SmolStr::new_static(""),
        };
    };
    if !base.plot.contains(cursor) {
        return DepthHoverOutput {
            content,
            hover_x: None,
            hover_y: None,
            side_is_bid: true,
            price_text: SmolStr::new_static(""),
            cum_text: SmolStr::new_static(""),
            avg_price_text: SmolStr::new_static(""),
        };
    }

    let x = clamp_f32(cursor.x.0, base.plot.left(), base.plot.right());
    let norm_x = f64::from((x - base.plot.left()) / base.plot.w.max(1.0));
    let target_price = base.x_min + norm_x * (base.x_max - base.x_min);

    let (side_is_bid, nearest): (bool, Option<&DepthCurvePoint>) = match book.mid_price {
        Some(mid) if target_price <= mid => (
            true,
            find_nearest_depth_desc(&book.depth_bids, target_price),
        ),
        Some(_) => (
            false,
            find_nearest_depth_asc(&book.depth_asks, target_price),
        ),
        None => (
            true,
            find_nearest_depth_desc(&book.depth_bids, target_price)
                .or_else(|| find_nearest_depth_asc(&book.depth_asks, target_price)),
        ),
    };

    let Some(pt) = nearest else {
        return DepthHoverOutput {
            content,
            hover_x: None,
            hover_y: None,
            side_is_bid,
            price_text: SmolStr::new_static(""),
            cum_text: SmolStr::new_static(""),
            avg_price_text: SmolStr::new_static(""),
        };
    };

    let snap_x = base.plot.left()
        + (((pt.price - base.x_min) / (base.x_max - base.x_min).max(1e-6)) as f32) * base.plot.w;
    let snap_y = base.plot.bottom()
        - ((pt.cum_y / base.y_max.max(1e-6)).clamp(0.0, 1.0) as f32) * base.plot.h;

    let color = if side_is_bid {
        theme.palette.market_up
    } else {
        theme.palette.market_down
    };
    let cross = theme.palette.text_muted.with_opacity(0.5);
    content.push_polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(snap_x), px(base.plot.top())),
                LogicalPoint::new(px(snap_x), px(base.plot.bottom())),
            ],
            px(1.0),
            cross,
        )
        .with_dash(4.0, 4.0),
    );
    content.push_polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(base.plot.left()), px(snap_y)),
                LogicalPoint::new(px(base.plot.right()), px(snap_y)),
            ],
            px(1.0),
            cross,
        )
        .with_dash(4.0, 4.0),
    );
    content.push_discs(vec![DiscInstance::new(
        LogicalPoint::new(px(snap_x), px(snap_y)),
        4.0,
        color,
    )]);

    let cum_text = match depth_unit {
        DepthYAxisUnit::Shares => format_compact_shares(pt.cum_y),
        DepthYAxisUnit::NotionalUsdc => format_compact_usdc(pt.cum_y),
    };

    DepthHoverOutput {
        content,
        hover_x: Some(snap_x),
        hover_y: Some(snap_y),
        side_is_bid,
        price_text: format_odds(pt.price, odds_unit),
        cum_text,
        avg_price_text: format_odds(pt.avg_price, odds_unit),
    }
}

fn find_nearest_depth_desc(
    points: &[DepthCurvePoint],
    target_price: f64,
) -> Option<&DepthCurvePoint> {
    if points.is_empty() {
        return None;
    }
    let pos = points.partition_point(|pt| pt.price > target_price);
    if pos == 0 {
        Some(&points[0])
    } else if pos >= points.len() {
        Some(&points[points.len() - 1])
    } else {
        let left = &points[pos - 1];
        let right = &points[pos];
        if (left.price - target_price).abs() <= (right.price - target_price).abs() {
            Some(left)
        } else {
            Some(right)
        }
    }
}

fn find_nearest_depth_asc(
    points: &[DepthCurvePoint],
    target_price: f64,
) -> Option<&DepthCurvePoint> {
    if points.is_empty() {
        return None;
    }
    let pos = points.partition_point(|pt| pt.price < target_price);
    if pos == 0 {
        Some(&points[0])
    } else if pos >= points.len() {
        Some(&points[points.len() - 1])
    } else {
        let left = &points[pos - 1];
        let right = &points[pos];
        if (left.price - target_price).abs() <= (right.price - target_price).abs() {
            Some(left)
        } else {
            Some(right)
        }
    }
}
