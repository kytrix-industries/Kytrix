use kytrix_model::domains::CnnIndicatorKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, ChartContent, ColoredMesh, ColoredVertex, DiscInstance,
        PolylineLayer,
    },
    color::Color,
    finance::plot_frame::{NiceScale, PlotRect, compute_nice_scale, push_horizontal_grid},
    math::{LogicalPoint, clamp_f32, clamp_f64, px},
    theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    analytics::{AlignedPriceSeries, CnnFactorStore, DualMarketAnalytics, MarketSeriesStore},
    config::SentimentMarket,
    model::{
        SentimentLevel, cnn_indicator_name_key, cnn_indicator_ref_label_key,
        format_indicator_value, format_point_date, format_score_hover, format_short_date,
        score_bps_to_f64,
    },
    viewport::{SentimentViewport, SentimentXProjection},
};

pub const HUD_TOP_CLEARANCE_PX: f32 = 24.0;
pub const PLOT_PAD_LEFT: f32 = 8.0;
pub const PLOT_PAD_RIGHT: f32 = 8.0;
pub const PLOT_PAD_BOTTOM: f32 = 8.0;
pub const MAX_OVERVIEW_LEGEND_ITEMS: usize = 5;
pub const MAX_FACTOR_LEGEND_ITEMS: usize = 2;

#[derive(Clone, Debug, Default)]
pub struct SentimentSceneScratch {
    pub primary_decimated: Vec<(usize, f32, f64, f32)>,
    pub run_points: Vec<LogicalPoint>,
    pub points_a: Vec<LogicalPoint>,
    pub points_b: Vec<LogicalPoint>,
    pub discs: Vec<DiscInstance>,
    pub grid_ys: Vec<f32>,
    pub mesh_vertices: Vec<ColoredVertex>,
    pub mesh_indices: Vec<u32>,
}

impl SentimentSceneScratch {
    pub fn clear(&mut self) {
        self.primary_decimated.clear();
        self.run_points.clear();
        self.points_a.clear();
        self.points_b.clear();
        self.discs.clear();
        self.grid_ys.clear();
        self.mesh_vertices.clear();
        self.mesh_indices.clear();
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
pub struct YAxisGeometry {
    pub ticks: Vec<AxisTick>,
    pub accent_color: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LegendItem {
    pub swatch: Color,
    pub dashed: bool,
    pub label: SmolStr,
}

impl Default for LegendItem {
    fn default() -> Self {
        Self {
            swatch: Color::TRANSPARENT,
            dashed: false,
            label: SmolStr::new_static(""),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChartLegend<const N: usize> {
    pub items: [LegendItem; N],
    pub len: usize,
}

impl<const N: usize> Default for ChartLegend<N> {
    fn default() -> Self {
        Self {
            items: std::array::from_fn(|_| LegendItem::default()),
            len: 0,
        }
    }
}

impl<const N: usize> ChartLegend<N> {
    pub fn as_slice(&self) -> &[LegendItem] {
        &self.items[..self.len.min(N)]
    }

    fn push(&mut self, item: LegendItem) {
        if self.len < N {
            self.items[self.len] = item;
            self.len += 1;
        }
    }
}

pub type OverviewLegend = ChartLegend<MAX_OVERVIEW_LEGEND_ITEMS>;
pub type FactorLegend = ChartLegend<MAX_FACTOR_LEGEND_ITEMS>;

#[derive(Clone, Debug)]
pub struct OverviewBaseScene {
    pub content: ChartContent,
    pub right_axis: YAxisGeometry,
    pub left_axis: Option<YAxisGeometry>,
    pub x_ticks: Vec<XTick>,
    pub latest_right_badge: Option<(f32, SmolStr, Color)>,
    pub latest_left_badge: Option<(f32, SmolStr, Color)>,
    pub legend: OverviewLegend,
    pub proj: SentimentXProjection,
    pub visible: (usize, usize),
    pub plot: PlotRect,
    pub min_idx: Option<usize>,
    pub max_idx: Option<usize>,
    pub price_bounds: Option<(f64, f64, bool)>,
    pub price_scale: Option<NiceScale>,
    pub show_ma7: bool,
    pub show_ma30: bool,
    pub show_cross_market: bool,
    pub show_price_overlay: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverviewHoverPayload {
    pub history_idx: usize,
    pub date_label: SmolStr,
    pub score_bps: u16,
    pub score_label: SmolStr,
    pub level: SentimentLevel,
    pub ma7_bps: Option<u16>,
    pub ma30_bps: Option<u16>,
    pub comparison_market: SentimentMarket,
    pub comparison_score_bps: Option<u16>,
    pub comparison_level: Option<SentimentLevel>,
    pub price_symbol: Option<SmolStr>,
    pub price_value: Option<f64>,
    pub price_return_pct: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct OverviewHoverFrame {
    pub history_idx: usize,
    pub snapped_x: f32,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub crosshair_y: f32,
    pub hover_content: ChartContent,
    pub right_pill: (f32, SmolStr, Color),
    pub left_pill: Option<(f32, SmolStr, Color)>,
    pub x_pill: (f32, SmolStr),
    pub payload: OverviewHoverPayload,
}

#[derive(Clone, Debug)]
pub struct FactorBaseScene {
    pub content: ChartContent,
    pub right_axis: YAxisGeometry,
    pub x_ticks: Vec<XTick>,
    pub latest_right_badge: Option<(f32, SmolStr, Color)>,
    pub legend: FactorLegend,
    pub proj: SentimentXProjection,
    pub plot: PlotRect,
    pub scale: NiceScale,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FactorHoverPayload {
    pub point_idx: usize,
    pub date_label: SmolStr,
    pub value_label: SmolStr,
    pub reference_label: Option<SmolStr>,
    pub delta_label: Option<SmolStr>,
}

#[derive(Clone, Debug)]
pub struct FactorHoverFrame {
    pub point_idx: usize,
    pub snapped_x: f32,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub crosshair_y: f32,
    pub hover_content: ChartContent,
    pub right_pill: (f32, SmolStr, Color),
    pub x_pill: (f32, SmolStr),
    pub payload: FactorHoverPayload,
}

pub fn make_plot_rect(canvas_w: f32, canvas_h: f32) -> PlotRect {
    let w = (canvas_w - PLOT_PAD_LEFT - PLOT_PAD_RIGHT).max(24.0);
    let h = (canvas_h - HUD_TOP_CLEARANCE_PX - PLOT_PAD_BOTTOM).max(24.0);
    PlotRect::new(PLOT_PAD_LEFT, HUD_TOP_CLEARANCE_PX, w, h)
}

pub fn level_color(level: SentimentLevel, theme: &Theme) -> Color {
    theme.palette.sentiment_scale[level.index()]
}

pub fn score_to_y(score: f64, plot: PlotRect) -> f32 {
    plot.value_to_y(clamp_f64(score, 0.0, 100.0), 0.0, 100.0)
}

pub fn y_to_score(y: f32, plot: PlotRect) -> f64 {
    if !(plot.height.is_finite() && plot.height > 0.0) {
        return 50.0;
    }
    let norm = clamp_f64(
        1.0 - f64::from(y - plot.y) / f64::from(plot.height),
        0.0,
        1.0,
    );
    norm * 100.0
}

fn y_to_value(y: f32, min: f64, max: f64, plot: PlotRect) -> f64 {
    if !(plot.height.is_finite() && plot.height > 0.0 && min.is_finite() && max.is_finite()) {
        return min;
    }
    let (lo, hi) = (min.min(max), min.max(max));
    let norm = clamp_f64(
        1.0 - f64::from(y - plot.y) / f64::from(plot.height),
        0.0,
        1.0,
    );
    lo + norm * (hi - lo)
}

fn market_legend_key(market: SentimentMarket) -> &'static str {
    match market {
        SentimentMarket::Crypto => "widget.fear_and_greed.legend.crypto",
        SentimentMarket::UsStocks => "widget.fear_and_greed.legend.us_stocks",
    }
}

pub fn build_overview_base_scene(
    store: &MarketSeriesStore,
    analytics: &DualMarketAnalytics,
    price_series: Option<&AlignedPriceSeries>,
    viewport: &SentimentViewport,
    canvas_w: f32,
    canvas_h: f32,
    show_zone_bands: bool,
    show_ma7: bool,
    show_ma30: bool,
    show_cross_market: bool,
    show_price_overlay: bool,
    price_log_scale: bool,
    theme: &Theme,
    lang: &LanguageState,
    scratch: &mut SentimentSceneScratch,
) -> OverviewBaseScene {
    scratch.clear();
    let palette = theme.palette;
    let plot = make_plot_rect(canvas_w, canvas_h);
    let proj = viewport.projection(plot.x, plot.width);
    let (vis_start, vis_end) = proj.visible_slice_bounds();
    let thresholds = store.market.thresholds();

    let mut content = ChartContent::new();

    if show_zone_bands {
        let edges = [
            0.0_f64,
            f64::from(thresholds[0]),
            f64::from(thresholds[1]),
            f64::from(thresholds[2]),
            f64::from(thresholds[3]),
            100.0_f64,
        ];
        for band_idx in 0..5 {
            let y_bottom = score_to_y(edges[band_idx], plot);
            let y_top = score_to_y(edges[band_idx + 1], plot);
            let col = palette.sentiment_scale[band_idx].with_opacity(0.065);
            let base = scratch.mesh_vertices.len() as u32;
            scratch
                .mesh_vertices
                .push(ColoredVertex::new(plot.x, y_top, col));
            scratch
                .mesh_vertices
                .push(ColoredVertex::new(plot.x + plot.width, y_top, col));
            scratch
                .mesh_vertices
                .push(ColoredVertex::new(plot.x, y_bottom, col));
            scratch
                .mesh_vertices
                .push(ColoredVertex::new(plot.x + plot.width, y_bottom, col));
            scratch.mesh_indices.extend_from_slice(&[
                base,
                base + 2,
                base + 1,
                base + 1,
                base + 2,
                base + 3,
            ]);
        }
        if !scratch.mesh_vertices.is_empty() {
            content.push_mesh(ColoredMesh {
                vertices: scratch.mesh_vertices.clone(),
                indices: scratch.mesh_indices.clone(),
            });
        }
    }

    for &t in &thresholds {
        scratch.grid_ys.push(score_to_y(f64::from(t), plot));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        palette.divider.with_opacity(0.42),
        true,
    );

    let right_ticks = [
        100,
        thresholds[3],
        thresholds[2],
        thresholds[1],
        thresholds[0],
        0,
    ]
    .into_iter()
    .map(|v| AxisTick {
        y: score_to_y(f64::from(v), plot),
        label: format_smolstr!("{v}"),
    })
    .collect();
    let right_axis = YAxisGeometry {
        ticks: right_ticks,
        accent_color: palette.text_secondary,
    };

    let price_scale = if show_price_overlay {
        price_series.and_then(|series| {
            let (min_v, max_v) =
                series.price_range_for_window(vis_start, vis_end, price_log_scale)?;
            Some(compute_padded_scale(min_v, max_v, !price_log_scale, 5))
        })
    } else {
        None
    };

    let price_color = theme.series_color(4);
    let left_axis = price_scale.as_ref().map(|scale| {
        let ticks = scale
            .ticks
            .iter()
            .rev()
            .map(|&v| AxisTick {
                y: plot.value_to_y(v, scale.min, scale.max),
                label: if price_log_scale {
                    format_price_tick(v.exp())
                } else {
                    format_price_tick(v)
                },
            })
            .collect();
        YAxisGeometry {
            ticks,
            accent_color: price_color,
        }
    });

    if let (Some(series), Some(scale)) = (price_series, price_scale.as_ref()) {
        let values = if price_log_scale {
            &series.log_closes
        } else {
            &series.closes
        };
        if vis_end > vis_start {
            for idx in vis_start..vis_end {
                if let Some(val) = values.get(idx).and_then(|v| *v) {
                    let x = proj.index_to_x(idx as f64);
                    let y = plot.value_to_y(val, scale.min, scale.max);
                    scratch.points_b.push(LogicalPoint::new(px(x), px(y)));
                } else {
                    flush_polyline(
                        &mut content,
                        &mut scratch.points_b,
                        1.4,
                        price_color.with_opacity(0.85),
                        None,
                    );
                }
            }
            flush_polyline(
                &mut content,
                &mut scratch.points_b,
                1.4,
                price_color.with_opacity(0.85),
                None,
            );
        }
    }

    let comp_store = show_cross_market
        .then(|| analytics.comparison_store(store.market))
        .flatten();
    if let Some(comp_store) = comp_store {
        let alignment = analytics.comparison_alignment(store.market);
        let comp_color = theme.series_color(2).with_opacity(0.82);
        if vis_end > vis_start {
            for idx in vis_start..vis_end {
                if let Some(comp_idx) = alignment.get(idx).and_then(|v| *v)
                    && let Some(&comp_bps) = comp_store.scores_bps.get(comp_idx)
                {
                    let x = proj.index_to_x(idx as f64);
                    let y = score_to_y(score_bps_to_f64(comp_bps), plot);
                    scratch.points_b.push(LogicalPoint::new(px(x), px(y)));
                } else {
                    flush_polyline(
                        &mut content,
                        &mut scratch.points_b,
                        1.4,
                        comp_color,
                        Some((4.0, 3.0)),
                    );
                }
            }
            flush_polyline(
                &mut content,
                &mut scratch.points_b,
                1.4,
                comp_color,
                Some((4.0, 3.0)),
            );
        }
    }

    if show_ma30 && vis_end > vis_start {
        let ma30_color = theme.series_color(3).with_opacity(0.88);
        for idx in vis_start..vis_end {
            if let Some(bps) = store.ma30_bps.get(idx).and_then(|v| *v) {
                let x = proj.index_to_x(idx as f64);
                let y = score_to_y(score_bps_to_f64(bps), plot);
                scratch.points_b.push(LogicalPoint::new(px(x), px(y)));
            } else {
                flush_polyline(&mut content, &mut scratch.points_b, 1.4, ma30_color, None);
            }
        }
        flush_polyline(&mut content, &mut scratch.points_b, 1.4, ma30_color, None);
    }

    if show_ma7 && vis_end > vis_start {
        let ma7_color = theme.series_color(1).with_opacity(0.92);
        for idx in vis_start..vis_end {
            if let Some(bps) = store.ma7_bps.get(idx).and_then(|v| *v) {
                let x = proj.index_to_x(idx as f64);
                let y = score_to_y(score_bps_to_f64(bps), plot);
                scratch.points_b.push(LogicalPoint::new(px(x), px(y)));
            } else {
                flush_polyline(&mut content, &mut scratch.points_b, 1.5, ma7_color, None);
            }
        }
        flush_polyline(&mut content, &mut scratch.points_b, 1.5, ma7_color, None);
    }

    let (min_idx, max_idx) = build_decimated_primary_points(
        store,
        &proj,
        plot,
        vis_start,
        vis_end,
        &mut scratch.primary_decimated,
    );

    push_threshold_colored_curve(
        &scratch.primary_decimated,
        &thresholds,
        plot,
        theme,
        &mut scratch.run_points,
        &mut content,
    );

    if let Some(focused_i) = viewport.focused_idx
        && focused_i >= vis_start
        && focused_i < vis_end
        && let Some(&bps) = store.scores_bps.get(focused_i)
    {
        let x = proj.index_to_x(focused_i as f64);
        let y = score_to_y(score_bps_to_f64(bps), plot);
        scratch.discs.push(
            DiscInstance::new(LogicalPoint::new(px(x), px(y)), 4.2, palette.text_primary)
                .with_glow(4.0, 0.35),
        );
    }

    if !store.is_empty() && vis_end == store.len() {
        let last_i = store.len() - 1;
        let last_score = score_bps_to_f64(store.scores_bps[last_i]);
        let tip = LogicalPoint::new(
            px(proj.index_to_x(last_i as f64)),
            px(score_to_y(last_score, plot)),
        );
        let last_col = level_color(store.levels[last_i], theme);
        scratch.discs.push(DiscInstance::new(tip, 3.6, last_col));
        let prev_pt = if scratch.primary_decimated.len() >= 2 {
            let prev = scratch.primary_decimated[scratch.primary_decimated.len() - 2];
            Some(LogicalPoint::new(px(prev.1), px(prev.3)))
        } else {
            None
        };
        content.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SegmentTip {
                tip,
                tip_radius: 4.0,
                stroke_width: 2.0,
                seg1_start: prev_pt,
                seg2_start: None,
            },
            color: last_col,
            inner_sigma: 2.5,
            outer_sigma: 6.0,
            inner_alpha: 0.48,
            outer_alpha: 0.18,
        });
    }

    if !scratch.discs.is_empty() {
        content.push_discs(scratch.discs.clone());
    }

    let latest_right_badge = store.scores_bps.last().map(|&bps| {
        let y = score_to_y(score_bps_to_f64(bps), plot);
        let lvl = SentimentLevel::from_score_bps(bps, store.market);
        (
            y,
            format_smolstr!("{}", ((u32::from(bps) + 50) / 100).min(100)),
            level_color(lvl, theme),
        )
    });

    let latest_left_badge =
        match (price_series, price_scale.as_ref()) {
            (Some(series), Some(scale)) => series
                .closes
                .iter()
                .rev()
                .flatten()
                .next()
                .copied()
                .map(|close| {
                    let mapped = if price_log_scale { close.ln() } else { close };
                    let y = plot.value_to_y(mapped, scale.min, scale.max);
                    (y, format_price_tick(close), price_color)
                }),
            _ => None,
        };

    let mut legend = OverviewLegend::default();
    if !store.is_empty() {
        let primary_col = store.levels.last().copied().map_or_else(
            || level_color(store.current_level(), theme),
            |lvl| level_color(lvl, theme),
        );
        legend.push(LegendItem {
            swatch: primary_col,
            dashed: false,
            label: lang.text(market_legend_key(store.market)),
        });
        if show_ma7 {
            legend.push(LegendItem {
                swatch: theme.series_color(1),
                dashed: false,
                label: lang.text("widget.fear_and_greed.legend.ma7"),
            });
        }
        if show_ma30 {
            legend.push(LegendItem {
                swatch: theme.series_color(3),
                dashed: false,
                label: lang.text("widget.fear_and_greed.legend.ma30"),
            });
        }
        if comp_store.is_some() {
            legend.push(LegendItem {
                swatch: theme.series_color(2),
                dashed: true,
                label: lang.text(market_legend_key(store.market.other())),
            });
        }
        if show_price_overlay
            && price_scale.is_some()
            && let Some(series) = price_series
        {
            legend.push(LegendItem {
                swatch: price_color,
                dashed: false,
                label: series.symbol.clone(),
            });
        }
    }

    let price_bounds = price_scale
        .as_ref()
        .map(|scale| (scale.min, scale.max, price_log_scale));
    let x_ticks = build_date_x_ticks(&store.dates, &proj, vis_start, vis_end);

    OverviewBaseScene {
        content,
        right_axis,
        left_axis,
        x_ticks,
        latest_right_badge,
        latest_left_badge,
        legend,
        proj,
        visible: (vis_start, vis_end),
        plot,
        min_idx,
        max_idx,
        price_bounds,
        price_scale,
        show_ma7,
        show_ma30,
        show_cross_market,
        show_price_overlay,
    }
}

pub fn evaluate_overview_cursor_y(
    base: &OverviewBaseScene,
    market: SentimentMarket,
    local_y: f32,
    theme: &Theme,
) -> (f32, (f32, SmolStr, Color), Option<(f32, SmolStr, Color)>) {
    let plot_top = if base.plot.y.is_finite() {
        base.plot.y
    } else {
        0.0
    };
    let plot_bottom = if base.plot.height.is_finite() {
        (plot_top + base.plot.height.max(0.0)).max(plot_top)
    } else {
        plot_top
    };
    let cursor_y = if local_y.is_finite() {
        clamp_f32(local_y, plot_top, plot_bottom)
    } else {
        plot_top
    };
    let score = y_to_score(cursor_y, base.plot);
    let score_bps = clamp_f64(score * 100.0, 0.0, 10_000.0).round() as u16;
    let right_pill = (
        cursor_y,
        format_score_hover(score_bps, market),
        theme.palette.text_primary,
    );
    let left_pill = if base.show_price_overlay
        && let Some((min_v, max_v, log_scale)) = base.price_bounds
    {
        let raw_val = y_to_value(cursor_y, min_v, max_v, base.plot);
        let price = if log_scale { raw_val.exp() } else { raw_val };
        Some((
            cursor_y,
            format_price_tick(price),
            theme.palette.text_primary,
        ))
    } else {
        None
    };
    (cursor_y, right_pill, left_pill)
}

pub fn evaluate_overview_hover(
    store: &MarketSeriesStore,
    analytics: &DualMarketAnalytics,
    price_series: Option<&AlignedPriceSeries>,
    base: &OverviewBaseScene,
    local_x: f32,
    local_y: f32,
    theme: &Theme,
) -> Option<OverviewHoverFrame> {
    if store.is_empty()
        || !local_x.is_finite()
        || !local_y.is_finite()
        || local_x < base.plot.x
        || local_x > base.plot.x + base.plot.width
        || local_y < base.plot.y
        || local_y > base.plot.y + base.plot.height
    {
        return None;
    }

    let idx = base.proj.x_to_nearest_index(local_x)?;
    let bps = *store.scores_bps.get(idx)?;
    let date = *store.dates.get(idx)?;
    let level = SentimentLevel::from_score_bps(bps, store.market);
    let snapped_x = base.proj.index_to_x(idx as f64);
    let cursor_x = clamp_f32(
        local_x,
        base.plot.x,
        (base.plot.x + base.plot.width.max(0.0)).max(base.plot.x),
    );
    let (cursor_y, right_pill, cursor_left_pill) =
        evaluate_overview_cursor_y(base, store.market, local_y, theme);
    let score_y = score_to_y(score_bps_to_f64(bps), base.plot);

    let mut hover_content = ChartContent::new();
    let active_col = level_color(level, theme);
    let mut discs = vec![
        DiscInstance::new(
            LogicalPoint::new(px(snapped_x), px(score_y)),
            4.2,
            active_col,
        )
        .with_glow(4.0, 0.35),
    ];

    let comparison_market = store.market.other();
    let (comparison_score_bps, comparison_level) = if base.show_cross_market
        && let Some(comp_store) = analytics.comparison_store(store.market)
    {
        let aligned = analytics
            .comparison_alignment(store.market)
            .get(idx)
            .and_then(|v| *v);
        if let Some(ci) = aligned
            && let Some(&comp_bps) = comp_store.scores_bps.get(ci)
        {
            let comp_lvl = SentimentLevel::from_score_bps(comp_bps, comparison_market);
            let comp_y = score_to_y(score_bps_to_f64(comp_bps), base.plot);
            discs.push(DiscInstance::new(
                LogicalPoint::new(px(snapped_x), px(comp_y)),
                3.2,
                theme.series_color(2),
            ));
            (Some(comp_bps), Some(comp_lvl))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let (price_symbol, price_value, price_return_pct, left_pill) = if base.show_price_overlay {
        match (price_series, base.price_scale.as_ref(), base.price_bounds) {
            (Some(series), Some(scale), Some((_, _, log_scale))) => {
                let close_opt = series.closes.get(idx).and_then(|v| *v);
                let ret_opt = series.daily_returns_pct.get(idx).and_then(|v| *v);
                if let Some(close) = close_opt {
                    let mapped = if log_scale { close.ln() } else { close };
                    let py = base.plot.value_to_y(mapped, scale.min, scale.max);
                    discs.push(DiscInstance::new(
                        LogicalPoint::new(px(snapped_x), px(py)),
                        3.0,
                        theme.series_color(4),
                    ));
                    (
                        Some(series.symbol.clone()),
                        Some(close),
                        ret_opt,
                        cursor_left_pill,
                    )
                } else {
                    (Some(series.symbol.clone()), None, None, None)
                }
            }
            _ => (None, None, None, None),
        }
    } else {
        (None, None, None, None)
    };

    hover_content.push_discs(discs);

    let payload = OverviewHoverPayload {
        history_idx: idx,
        date_label: format_point_date(date),
        score_bps: bps,
        score_label: format_score_hover(bps, store.market),
        level,
        ma7_bps: if base.show_ma7 {
            store.ma7_bps.get(idx).and_then(|v| *v)
        } else {
            None
        },
        ma30_bps: if base.show_ma30 {
            store.ma30_bps.get(idx).and_then(|v| *v)
        } else {
            None
        },
        comparison_market,
        comparison_score_bps,
        comparison_level,
        price_symbol,
        price_value,
        price_return_pct,
    };

    let x_pill = (snapped_x, format_point_date(date));

    Some(OverviewHoverFrame {
        history_idx: idx,
        snapped_x,
        cursor_x,
        cursor_y,
        crosshair_y: cursor_y,
        hover_content,
        right_pill,
        left_pill,
        x_pill,
        payload,
    })
}

pub fn build_factor_base_scene(
    factor: &CnnFactorStore,
    canvas_w: f32,
    canvas_h: f32,
    theme: &Theme,
    lang: &LanguageState,
    scratch: &mut SentimentSceneScratch,
) -> FactorBaseScene {
    scratch.clear();
    let palette = theme.palette;
    let plot = make_plot_rect(canvas_w, canvas_h);
    let len = factor.len();
    let proj = SentimentXProjection {
        plot_x: plot.x,
        plot_w: plot.width,
        start_idx: 0.0,
        end_idx: len.saturating_sub(1) as f64,
        total_len: len,
    };

    let (min_v, max_v) = factor.value_bounds().unwrap_or((0.0, 1.0));
    let scale = compute_padded_scale(min_v, max_v, false, 5);
    let mut content = ChartContent::new();

    for &tick in &scale.ticks {
        scratch
            .grid_ys
            .push(plot.value_to_y(tick, scale.min, scale.max));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        palette.divider.with_opacity(0.42),
        true,
    );

    let ref_color = theme.series_color(1).with_opacity(0.85);
    let mut has_ref = false;
    for (idx, ref_opt) in factor.references.iter().enumerate() {
        if let Some(ref_v) = ref_opt {
            has_ref = true;
            let x = proj.index_to_x(idx as f64);
            let y = plot.value_to_y(*ref_v, scale.min, scale.max);
            scratch.points_b.push(LogicalPoint::new(px(x), px(y)));
        } else {
            flush_polyline(
                &mut content,
                &mut scratch.points_b,
                1.4,
                ref_color,
                Some((4.0, 3.0)),
            );
        }
    }
    flush_polyline(
        &mut content,
        &mut scratch.points_b,
        1.4,
        ref_color,
        Some((4.0, 3.0)),
    );

    let main_color = level_color(factor.level(), theme);
    for (idx, &val) in factor.values.iter().enumerate() {
        let x = proj.index_to_x(idx as f64);
        let y = plot.value_to_y(val, scale.min, scale.max);
        scratch.points_a.push(LogicalPoint::new(px(x), px(y)));
    }
    if scratch.points_a.len() >= 2 {
        content.push_mesh(ColoredMesh::area_strip(
            &scratch.points_a,
            plot.y + plot.height,
            main_color.with_opacity(0.18),
            main_color.with_opacity(0.01),
        ));
    }
    flush_polyline(&mut content, &mut scratch.points_a, 1.8, main_color, None);

    if let Some(&last_val) = factor.values.last() {
        let last_i = len - 1;
        let tip = LogicalPoint::new(
            px(proj.index_to_x(last_i as f64)),
            px(plot.value_to_y(last_val, scale.min, scale.max)),
        );
        content.push_discs(vec![DiscInstance::new(tip, 3.5, main_color)]);
    }

    let right_ticks = scale
        .ticks
        .iter()
        .rev()
        .map(|&v| AxisTick {
            y: plot.value_to_y(v, scale.min, scale.max),
            label: format_indicator_value(factor.kind, v),
        })
        .collect();
    let right_axis = YAxisGeometry {
        ticks: right_ticks,
        accent_color: palette.text_secondary,
    };

    let latest_right_badge = factor.values.last().map(|&val| {
        (
            plot.value_to_y(val, scale.min, scale.max),
            format_indicator_value(factor.kind, val),
            main_color,
        )
    });

    let mut legend = FactorLegend::default();
    if !factor.is_empty() {
        legend.push(LegendItem {
            swatch: main_color,
            dashed: false,
            label: lang.text(cnn_indicator_name_key(factor.kind)),
        });
        if has_ref && let Some(ref_key) = cnn_indicator_ref_label_key(factor.kind) {
            legend.push(LegendItem {
                swatch: theme.series_color(1),
                dashed: true,
                label: lang.text(ref_key),
            });
        }
    }

    let x_ticks = build_date_x_ticks(&factor.dates, &proj, 0, len);

    FactorBaseScene {
        content,
        right_axis,
        x_ticks,
        latest_right_badge,
        legend,
        proj,
        plot,
        scale,
    }
}

pub fn evaluate_factor_cursor_y(
    base: &FactorBaseScene,
    kind: CnnIndicatorKind,
    local_y: f32,
    theme: &Theme,
) -> (f32, (f32, SmolStr, Color)) {
    let plot_top = if base.plot.y.is_finite() {
        base.plot.y
    } else {
        0.0
    };
    let plot_bottom = if base.plot.height.is_finite() {
        (plot_top + base.plot.height.max(0.0)).max(plot_top)
    } else {
        plot_top
    };
    let cursor_y = if local_y.is_finite() {
        clamp_f32(local_y, plot_top, plot_bottom)
    } else {
        plot_top
    };
    let value = y_to_value(cursor_y, base.scale.min, base.scale.max, base.plot);
    let right_pill = (
        cursor_y,
        format_indicator_value(kind, value),
        theme.palette.text_primary,
    );
    (cursor_y, right_pill)
}

pub fn evaluate_factor_hover(
    factor: &CnnFactorStore,
    base: &FactorBaseScene,
    local_x: f32,
    local_y: f32,
    theme: &Theme,
) -> Option<FactorHoverFrame> {
    if factor.is_empty()
        || !local_x.is_finite()
        || !local_y.is_finite()
        || local_x < base.plot.x
        || local_x > base.plot.x + base.plot.width
        || local_y < base.plot.y
        || local_y > base.plot.y + base.plot.height
    {
        return None;
    }

    let idx = base.proj.x_to_nearest_index(local_x)?;
    let value = *factor.values.get(idx)?;
    let date = *factor.dates.get(idx)?;
    let snapped_x = base.proj.index_to_x(idx as f64);
    let cursor_x = clamp_f32(
        local_x,
        base.plot.x,
        (base.plot.x + base.plot.width.max(0.0)).max(base.plot.x),
    );
    let (cursor_y, right_pill) = evaluate_factor_cursor_y(base, factor.kind, local_y, theme);
    let y = base.plot.value_to_y(value, base.scale.min, base.scale.max);
    let active_col = level_color(factor.level(), theme);

    let mut hover_content = ChartContent::new();
    let mut discs = vec![
        DiscInstance::new(LogicalPoint::new(px(snapped_x), px(y)), 4.0, active_col)
            .with_glow(4.0, 0.35),
    ];
    let ref_val = factor.references.get(idx).and_then(|r| *r);
    if let Some(rv) = ref_val {
        let ry = base.plot.value_to_y(rv, base.scale.min, base.scale.max);
        discs.push(DiscInstance::new(
            LogicalPoint::new(px(snapped_x), px(ry)),
            3.0,
            theme.series_color(1),
        ));
    }
    hover_content.push_discs(discs);

    let value_label = format_indicator_value(factor.kind, value);
    let reference_label = ref_val.map(|rv| format_indicator_value(factor.kind, rv));
    let delta_label = ref_val.map(|rv| {
        let diff = value - rv;
        if diff >= 0.0 {
            format_smolstr!("+{}", format_indicator_value(factor.kind, diff))
        } else {
            format_indicator_value(factor.kind, diff)
        }
    });

    let payload = FactorHoverPayload {
        point_idx: idx,
        date_label: format_point_date(date),
        value_label,
        reference_label,
        delta_label,
    };

    Some(FactorHoverFrame {
        point_idx: idx,
        snapped_x,
        cursor_x,
        cursor_y,
        crosshair_y: cursor_y,
        hover_content,
        right_pill,
        x_pill: (snapped_x, format_point_date(date)),
        payload,
    })
}

pub fn build_factor_sparkline(
    factor: &CnnFactorStore,
    width: f32,
    height: f32,
    theme: &Theme,
) -> ChartContent {
    let mut content = ChartContent::new();
    let len = factor.len();
    if len == 0 || !(width.is_finite() && width > 4.0) || !(height.is_finite() && height > 4.0) {
        return content;
    }
    let (min_v, max_v) = factor.value_bounds().unwrap_or((0.0, 1.0));
    let span = (max_v - min_v).abs().max(1e-9);
    let pad_x = 2.0_f32;
    let pad_y = 3.0_f32;
    let w = (width - pad_x * 2.0).max(1.0);
    let h = (height - pad_y * 2.0).max(1.0);
    let max_cols = (w.ceil() as usize * 2).max(16);
    let step = (len / max_cols).max(1);

    let mut points = Vec::with_capacity(len.min(max_cols) + 2);
    for (idx, &val) in factor.values.iter().enumerate() {
        if idx != 0 && idx + 1 != len && idx % step != 0 {
            continue;
        }
        let tx = if len <= 1 {
            0.5
        } else {
            idx as f32 / (len - 1) as f32
        };
        let ty = clamp_f64((val - min_v) / span, 0.0, 1.0) as f32;
        points.push(LogicalPoint::new(
            px(pad_x + tx * w),
            px(pad_y + (1.0 - ty) * h),
        ));
    }

    let line_color = level_color(factor.level(), theme);
    if let Some(last) = points.last().copied() {
        if points.len() >= 2 {
            content.push_mesh(ColoredMesh::area_strip(
                &points,
                pad_y + h,
                line_color.with_opacity(0.16),
                line_color.with_opacity(0.01),
            ));
            content.push_polyline(PolylineLayer::new(points, px(1.4), line_color));
        }
        content.push_discs(vec![DiscInstance::new(last, 2.4, line_color)]);
    }
    content
}

pub fn build_decimated_primary_points(
    store: &MarketSeriesStore,
    proj: &SentimentXProjection,
    plot: PlotRect,
    vis_start: usize,
    vis_end: usize,
    out: &mut Vec<(usize, f32, f64, f32)>,
) -> (Option<usize>, Option<usize>) {
    out.clear();
    if vis_end <= vis_start {
        return (None, None);
    }

    let count = vis_end - vis_start;
    let max_columns = (plot.width.ceil() as usize).max(16);
    let mut min_idx = vis_start;
    let mut max_idx = vis_start;

    for idx in vis_start..vis_end {
        if store.scores_bps[idx] < store.scores_bps[min_idx] {
            min_idx = idx;
        }
        if store.scores_bps[idx] > store.scores_bps[max_idx] {
            max_idx = idx;
        }
    }

    if count <= max_columns * 2 {
        out.reserve(count);
        for (offset, &bps) in store.scores_bps[vis_start..vis_end].iter().enumerate() {
            let idx = vis_start + offset;
            let score = score_bps_to_f64(bps);
            let x = proj.index_to_x(idx as f64);
            let y = score_to_y(score, plot);
            out.push((idx, x, score, y));
        }
        return (Some(min_idx), Some(max_idx));
    }

    let mut bucket_start = vis_start;
    while bucket_start < vis_end {
        let cur_col = ((proj.index_to_x(bucket_start as f64) - plot.x).floor() as i32).max(0);
        let mut bucket_end = bucket_start + 1;
        while bucket_end < vis_end {
            let col = ((proj.index_to_x(bucket_end as f64) - plot.x).floor() as i32).max(0);
            if col != cur_col {
                break;
            }
            bucket_end += 1;
        }

        let b_first = bucket_start;
        let b_last = bucket_end - 1;
        let mut b_min = b_first;
        let mut b_max = b_first;
        for i in bucket_start..bucket_end {
            if store.scores_bps[i] < store.scores_bps[b_min] {
                b_min = i;
            }
            if store.scores_bps[i] > store.scores_bps[b_max] {
                b_max = i;
            }
        }

        let mut picks = [b_first, b_min, b_max, b_last];
        picks.sort_unstable();
        let mut prev_pushed = usize::MAX;
        for p in picks {
            if p != prev_pushed {
                let score = score_bps_to_f64(store.scores_bps[p]);
                let x = proj.index_to_x(p as f64);
                let y = score_to_y(score, plot);
                out.push((p, x, score, y));
                prev_pushed = p;
            }
        }
        bucket_start = bucket_end;
    }

    (Some(min_idx), Some(max_idx))
}

fn band_for_score(score: f64, thresholds: &[u8; 4]) -> usize {
    if score < f64::from(thresholds[0]) {
        0
    } else if score < f64::from(thresholds[1]) {
        1
    } else if score < f64::from(thresholds[2]) {
        2
    } else if score < f64::from(thresholds[3]) {
        3
    } else {
        4
    }
}

fn push_threshold_colored_curve(
    points: &[(usize, f32, f64, f32)],
    thresholds: &[u8; 4],
    plot: PlotRect,
    theme: &Theme,
    run_points: &mut Vec<LogicalPoint>,
    content: &mut ChartContent,
) {
    if points.len() < 2 {
        return;
    }
    run_points.clear();
    let mut active_band = band_for_score(points[0].2, thresholds);
    run_points.push(LogicalPoint::new(px(points[0].1), px(points[0].3)));

    for w in points.windows(2) {
        let (_, x0, s0, y0) = w[0];
        let (_, x1, s1, y1) = w[1];
        let b0 = band_for_score(s0, thresholds);
        let b1 = band_for_score(s1, thresholds);

        if b0 == b1 {
            if b0 != active_band {
                flush_polyline(
                    content,
                    run_points,
                    1.9,
                    theme.palette.sentiment_scale[active_band],
                    None,
                );
                run_points.push(LogicalPoint::new(px(x0), px(y0)));
                active_band = b0;
            }
            run_points.push(LogicalPoint::new(px(x1), px(y1)));
            continue;
        }

        let dir: isize = if s1 > s0 { 1 } else { -1 };
        let mut cur_band = b0;
        let mut cur_x = x0;
        let mut cur_y = y0;
        let ds = s1 - s0;

        while cur_band != b1 {
            let next_band = (cur_band as isize + dir) as usize;
            let threshold_val = if dir > 0 {
                f64::from(thresholds[cur_band])
            } else {
                f64::from(thresholds[next_band])
            };
            let t = if ds.abs() > 1e-9 {
                clamp_f64((threshold_val - s0) / ds, 0.0, 1.0) as f32
            } else {
                0.5
            };
            let cross_x = x0 + (x1 - x0) * t;
            let cross_y = score_to_y(threshold_val, plot);

            if cur_band != active_band {
                flush_polyline(
                    content,
                    run_points,
                    1.9,
                    theme.palette.sentiment_scale[active_band],
                    None,
                );
                run_points.push(LogicalPoint::new(px(cur_x), px(cur_y)));
                active_band = cur_band;
            }
            run_points.push(LogicalPoint::new(px(cross_x), px(cross_y)));
            flush_polyline(
                content,
                run_points,
                1.9,
                theme.palette.sentiment_scale[active_band],
                None,
            );

            active_band = next_band;
            run_points.push(LogicalPoint::new(px(cross_x), px(cross_y)));
            cur_x = cross_x;
            cur_y = cross_y;
            cur_band = next_band;
        }

        if b1 != active_band {
            flush_polyline(
                content,
                run_points,
                1.9,
                theme.palette.sentiment_scale[active_band],
                None,
            );
            run_points.push(LogicalPoint::new(px(cur_x), px(cur_y)));
            active_band = b1;
        }
        run_points.push(LogicalPoint::new(px(x1), px(y1)));
    }

    flush_polyline(
        content,
        run_points,
        1.9,
        theme.palette.sentiment_scale[active_band],
        None,
    );
}

fn flush_polyline(
    content: &mut ChartContent,
    points: &mut Vec<LogicalPoint>,
    stroke_width: f32,
    color: Color,
    dash: Option<(f32, f32)>,
) {
    if points.len() >= 2 {
        let mut layer = PolylineLayer::new(points.clone(), px(stroke_width), color);
        if let Some((d, g)) = dash {
            layer = layer.with_dash(d, g);
        }
        content.push_polyline(layer);
    }
    points.clear();
}

pub fn compute_padded_scale(
    min_v: f64,
    max_v: f64,
    clamp_non_negative: bool,
    max_ticks: usize,
) -> NiceScale {
    if !min_v.is_finite() || !max_v.is_finite() {
        return compute_nice_scale(0.0, 1.0, max_ticks);
    }
    let span = (max_v - min_v).abs();
    let pad = if span < 1e-9 {
        min_v.abs().max(1.0) * 0.08
    } else {
        span * 0.08
    };
    let lo = if clamp_non_negative {
        (min_v - pad).max(0.0)
    } else {
        min_v - pad
    };
    let hi = max_v + pad;
    compute_nice_scale(lo, hi, max_ticks)
}

pub fn format_price_tick(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("—");
    }
    let abs = value.abs();
    if abs >= 1_000_000.0 {
        format_smolstr!("{:.2}M", value / 1_000_000.0)
    } else if abs >= 10_000.0 {
        format_smolstr!("{:.1}K", value / 1_000.0)
    } else if abs >= 100.0 {
        format_smolstr!("{value:.0}")
    } else if abs >= 1.0 {
        format_smolstr!("{value:.2}")
    } else {
        format_smolstr!("{value:.4}")
    }
}

fn build_date_x_ticks(
    dates: &[kytrix_model::domains::CalendarDate],
    proj: &SentimentXProjection,
    vis_start: usize,
    vis_end: usize,
) -> Vec<XTick> {
    if vis_end <= vis_start || !(proj.plot_w.is_finite() && proj.plot_w > 20.0) {
        return Vec::new();
    }
    let max_labels = ((proj.plot_w / 76.0).floor() as usize).clamp(2, 7);
    let span = vis_end - vis_start;
    let mut ticks = Vec::with_capacity(max_labels);
    let mut last_x = f32::NEG_INFINITY;

    for slot in 0..max_labels {
        let idx = if max_labels <= 1 || span <= 1 {
            vis_start
        } else {
            vis_start + (slot * (span - 1)) / (max_labels - 1)
        };
        let Some(&date) = dates.get(idx) else {
            continue;
        };
        let x = proj.index_to_x(idx as f64);
        if x - last_x < 54.0 {
            continue;
        }
        ticks.push(XTick {
            x,
            label: format_short_date(date),
        });
        last_x = x;
    }
    ticks
}
