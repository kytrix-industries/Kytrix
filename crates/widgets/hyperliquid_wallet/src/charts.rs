use market_model::hyperliquid::{HyperliquidPerpetualState, HyperliquidSpotState};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    chart::{BarInstance, ChartContent, ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer},
    color::Color,
    finance::{
        plot_frame::{
            NiceScale, PlotRect, PlotTooltipLine, compute_nice_scale, push_horizontal_grid,
            push_vertical_crosshair,
        },
        treemap::{TreemapColor, TreemapItem},
    },
    math::{LogicalPoint, clamp_f32, px},
    theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    analytics::{
        CoinPnlAttribution, DailyPnlBar, ExecutionTimelineModel, ExposureBreakdown,
        PortfolioAnalytics,
    },
    config::TimelineMetric,
    format::{
        PRIVACY_MASK, decimal_to_f64, format_absolute_time, format_axis_time, format_compact_count,
        format_compact_usd, format_day_label, format_pct, format_signed_compact_usd,
        format_signed_pct,
    },
};

pub const MAX_HUD_TOKENS: usize = 10;
pub const PLOT_PAD_X: f32 = 8.0;
pub const PLOT_PAD_TOP: f32 = 8.0;
pub const PLOT_PAD_BOTTOM: f32 = 8.0;
pub const COIN_LABEL_INSET: f32 = 72.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EquityChartMode {
    #[default]
    Equity,
    CumulativePnl,
}

#[derive(Clone, Debug, Default)]
pub struct SceneScratch {
    pub points: Vec<LogicalPoint>,
    pub bars: Vec<BarInstance>,
    pub discs: Vec<DiscInstance>,
    pub vertices: Vec<ColoredVertex>,
    pub indices: Vec<u32>,
    pub grid_ys: Vec<f32>,
}

impl SceneScratch {
    pub fn clear(&mut self) {
        self.points.clear();
        self.bars.clear();
        self.discs.clear();
        self.vertices.clear();
        self.indices.clear();
        self.grid_ys.clear();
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
pub struct HudToken {
    pub swatch: Option<Color>,
    pub label: SmolStr,
    pub value: SmolStr,
    pub color: Color,
}

impl Default for HudToken {
    fn default() -> Self {
        Self {
            swatch: None,
            label: SmolStr::new_static(""),
            value: SmolStr::new_static(""),
            color: Color::TRANSPARENT,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudSnapshot {
    pub tokens: [HudToken; MAX_HUD_TOKENS],
    pub len: usize,
    pub time_label: SmolStr,
    pub has_time: bool,
}

impl Default for HudSnapshot {
    fn default() -> Self {
        Self {
            tokens: std::array::from_fn(|_| HudToken::default()),
            len: 0,
            time_label: SmolStr::new_static(""),
            has_time: false,
        }
    }
}

impl HudSnapshot {
    pub fn push(&mut self, token: HudToken) {
        if self.len < MAX_HUD_TOKENS {
            self.tokens[self.len] = token;
            self.len += 1;
        }
    }

    pub fn as_slice(&self) -> &[HudToken] {
        &self.tokens[..self.len]
    }
}

#[derive(Clone, Debug)]
pub struct BuiltSeriesScene {
    pub content: ChartContent,
    pub plot: PlotRect,
    pub scale: NiceScale,
    pub y_ticks: Vec<AxisTick>,
    pub x_ticks: Vec<XTick>,
    pub rest_hud: HudSnapshot,
    pub point_count: usize,
}

#[derive(Clone, Debug)]
pub struct SeriesHoverFrame {
    pub hovered_index: usize,
    pub snapped_x: f32,
    pub crosshair_y: f32,
    pub hover_content: ChartContent,
    pub y_pill: (f32, SmolStr, Color),
    pub x_pill: (f32, SmolStr),
    pub hud: HudSnapshot,
    pub tooltip_title: SmolStr,
    pub tooltip_lines: Vec<PlotTooltipLine>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoinBarSlot {
    pub index: usize,
    pub y_center: f32,
    pub top_y: f32,
    pub bottom_y: f32,
    pub left_x: f32,
    pub right_x: f32,
}

#[derive(Clone, Debug)]
pub struct BuiltCoinBarScene {
    pub content: ChartContent,
    pub plot: PlotRect,
    pub scale: NiceScale,
    pub zero_x: f32,
    pub row_labels: Vec<(f32, SmolStr)>,
    pub slots: Vec<CoinBarSlot>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineBucketGeometry {
    pub index: usize,
    pub bucket_start_ms: i64,
    pub bucket_end_ms: i64,
    pub center_x: f32,
    pub left_x: f32,
    pub right_x: f32,
    pub top_y: f32,
    pub bottom_y: f32,
}

#[derive(Clone, Debug)]
pub struct BuiltTimelineScene {
    pub content: ChartContent,
    pub plot: PlotRect,
    pub scale: NiceScale,
    pub zero_y: f32,
    pub y_ticks: Vec<AxisTick>,
    pub x_ticks: Vec<XTick>,
    pub buckets: Vec<TimelineBucketGeometry>,
}

pub fn make_plot_rect(canvas_w: f32, canvas_h: f32) -> PlotRect {
    let w = (canvas_w - PLOT_PAD_X * 2.0).max(20.0);
    let h = (canvas_h - PLOT_PAD_TOP - PLOT_PAD_BOTTOM).max(20.0);
    PlotRect::new(PLOT_PAD_X, PLOT_PAD_TOP, w, h)
}

fn clamp_plot_y(plot: PlotRect, y: f32) -> f32 {
    let lo = if plot.y.is_finite() { plot.y } else { 0.0 };
    let hi = if plot.height.is_finite() {
        (lo + plot.height).max(lo)
    } else {
        lo
    };
    clamp_f32(y, lo, hi)
}

fn padded_scale(min_v: f64, max_v: f64, clamp_non_neg: bool) -> NiceScale {
    if !min_v.is_finite() || !max_v.is_finite() {
        return compute_nice_scale(0.0, 1.0, 5);
    }
    let lo_raw = min_v.min(max_v);
    let hi_raw = min_v.max(max_v);
    let span = (hi_raw - lo_raw).abs();
    let pad = if span < 1e-12 {
        if lo_raw.abs() < 1e-12 {
            1.0
        } else {
            lo_raw.abs() * 0.05
        }
    } else {
        span * 0.08
    };
    let lo = if clamp_non_neg {
        (lo_raw - pad).max(0.0)
    } else {
        lo_raw - pad
    };
    let hi = hi_raw + pad;
    compute_nice_scale(lo, hi, 5)
}

fn build_y_ticks(scale: &NiceScale, plot: PlotRect, fmt: impl Fn(f64) -> SmolStr) -> Vec<AxisTick> {
    scale
        .ticks
        .iter()
        .rev()
        .take(6)
        .map(|&v| AxisTick {
            y: plot.value_to_y(v, scale.min, scale.max),
            label: fmt(v),
        })
        .collect()
}

fn build_x_ticks_from_ts(timestamps: &[i64], plot: PlotRect, zone: UtcOffset) -> Vec<XTick> {
    let n = timestamps.len();
    if n == 0 || plot.width <= 1.0 {
        return Vec::new();
    }
    let span_ms = timestamps[n - 1].saturating_sub(timestamps[0]);
    let max_labels = ((plot.width / 88.0).floor() as usize).clamp(1, 6);
    if n == 1 || max_labels == 1 {
        return vec![XTick {
            x: plot.index_to_x(0, n),
            label: format_axis_time(timestamps[0], zone, span_ms),
        }];
    }
    let mut out = Vec::with_capacity(max_labels);
    let mut prev_x = f32::NEG_INFINITY;
    for slot in 0..max_labels {
        let idx = (slot * (n - 1)) / (max_labels - 1);
        let x = plot.index_to_x(idx, n);
        if x - prev_x >= 72.0 {
            prev_x = x;
            out.push(XTick {
                x,
                label: format_axis_time(timestamps[idx], zone, span_ms),
            });
        }
    }
    out
}

fn push_zero_baseline(content: &mut ChartContent, plot: PlotRect, scale: &NiceScale, color: Color) {
    if scale.min <= 0.0 && scale.max >= 0.0 {
        let zy = plot.value_to_y(0.0, scale.min, scale.max);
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

pub fn build_sparkline(
    points: &[f64],
    width: f32,
    height: f32,
    positive: bool,
    theme: &Theme,
    scratch: &mut SceneScratch,
) -> ChartContent {
    scratch.clear();
    let mut content = ChartContent::new();
    if points.is_empty() || width <= 4.0 || height <= 4.0 {
        return content;
    }

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &v in points {
        if v.is_finite() {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        return content;
    }

    let pad_y = 2.0f32;
    let pad_x = 1.0f32;
    let plot = PlotRect::new(
        pad_x,
        pad_y,
        (width - pad_x * 2.0).max(2.0),
        (height - pad_y * 2.0).max(2.0),
    );
    let span = (max_v - min_v).abs();
    let (lo, hi) = if span < 1e-12 {
        (min_v - 1.0, max_v + 1.0)
    } else {
        (min_v - span * 0.05, max_v + span * 0.05)
    };

    let color = theme.market_color(positive);
    let n = points.len();
    for (idx, &v) in points.iter().enumerate() {
        if v.is_finite() {
            scratch.points.push(LogicalPoint::new(
                px(plot.index_to_x(idx, n)),
                px(plot.value_to_y(v, lo, hi)),
            ));
        }
    }
    if scratch.points.len() >= 2 {
        content.push_mesh(ColoredMesh::area_strip(
            &scratch.points,
            plot.y + plot.height,
            color.with_opacity(0.18),
            color.with_opacity(0.0),
        ));
        content.push_polyline(
            PolylineLayer::new(scratch.points.clone(), px(1.5), color)
                .with_glow(theme.palette.glow.line_width, theme.palette.glow.line_alpha),
        );
    } else if scratch.points.len() == 1 {
        content.push_discs(vec![DiscInstance::new(scratch.points[0], 2.0, color)]);
    }
    content
}

pub fn build_equity_pnl_base(
    analytics: &PortfolioAnalytics,
    mode: EquityChartMode,
    canvas_w: f32,
    canvas_h: f32,
    time_zone: UtcOffset,
    privacy_mode: bool,
    theme: &Theme,
    lang: &LanguageState,
    scratch: &mut SceneScratch,
) -> BuiltSeriesScene {
    scratch.clear();
    let plot = make_plot_rect(canvas_w, canvas_h);
    let series = match mode {
        EquityChartMode::Equity => &analytics.account_value_points,
        EquityChartMode::CumulativePnl => &analytics.pnl_points,
    };

    if series.is_empty() {
        return BuiltSeriesScene {
            content: ChartContent::new(),
            plot,
            scale: compute_nice_scale(0.0, 1.0, 5),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            rest_hud: HudSnapshot::default(),
            point_count: 0,
        };
    }

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut timestamps = Vec::with_capacity(series.len());
    for pt in series {
        min_v = min_v.min(pt.value);
        max_v = max_v.max(pt.value);
        timestamps.push(pt.timestamp_ms);
    }
    let clamp_non_neg = matches!(mode, EquityChartMode::Equity) && min_v >= 0.0;
    let scale = padded_scale(min_v, max_v, clamp_non_neg);

    let mut content = ChartContent::new();
    for &t in &scale.ticks {
        scratch
            .grid_ys
            .push(plot.value_to_y(t, scale.min, scale.max));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        true,
    );
    push_zero_baseline(&mut content, plot, &scale, theme.palette.divider);

    let line_color = match mode {
        EquityChartMode::Equity => theme.palette.chart_series[0],
        EquityChartMode::CumulativePnl => {
            let last_val = series.last().map_or(0.0, |p| p.value);
            theme.market_color(last_val >= 0.0)
        }
    };

    let n = series.len();
    for (idx, pt) in series.iter().enumerate() {
        let lp = LogicalPoint::new(
            px(plot.index_to_x(idx, n)),
            px(plot.value_to_y(pt.value, scale.min, scale.max)),
        );
        scratch.points.push(lp);
    }

    if scratch.points.len() >= 2 {
        let fill_base_y = if matches!(mode, EquityChartMode::CumulativePnl)
            && scale.min <= 0.0
            && scale.max >= 0.0
        {
            plot.value_to_y(0.0, scale.min, scale.max)
        } else {
            plot.y + plot.height
        };
        content.push_mesh(ColoredMesh::area_strip(
            &scratch.points,
            fill_base_y,
            line_color.with_opacity(0.16),
            line_color.with_opacity(0.0),
        ));
        content.push_polyline(
            PolylineLayer::new(scratch.points.clone(), px(2.0), line_color)
                .with_glow(theme.palette.glow.line_width, theme.palette.glow.line_alpha),
        );
    } else if scratch.points.len() == 1 {
        content.push_discs(vec![DiscInstance::new(scratch.points[0], 3.0, line_color)]);
    }

    let y_ticks = build_y_ticks(&scale, plot, |v| {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else if matches!(mode, EquityChartMode::CumulativePnl) {
            format_signed_compact_usd(v)
        } else {
            format_compact_usd(v)
        }
    });
    let x_ticks = build_x_ticks_from_ts(&timestamps, plot, time_zone);
    let last_idx = n - 1;
    let rest_hud = build_equity_hud(EquityHudInput {
        analytics,
        mode,
        idx: last_idx,
        time_zone,
        has_time: false,
        privacy_mode,
        theme,
        lang,
    });

    BuiltSeriesScene {
        content,
        plot,
        scale,
        y_ticks,
        x_ticks,
        rest_hud,
        point_count: n,
    }
}

pub fn build_equity_pnl_hover(
    analytics: &PortfolioAnalytics,
    mode: EquityChartMode,
    base: &BuiltSeriesScene,
    local_x: f32,
    local_y: f32,
    time_zone: UtcOffset,
    privacy_mode: bool,
    theme: &Theme,
    lang: &LanguageState,
) -> Option<SeriesHoverFrame> {
    let series = match mode {
        EquityChartMode::Equity => &analytics.account_value_points,
        EquityChartMode::CumulativePnl => &analytics.pnl_points,
    };
    if series.is_empty() || !local_y.is_finite() {
        return None;
    }
    let idx = base.plot.x_to_index(local_x, series.len())?;
    let snapped_x = base.plot.index_to_x(idx, series.len());
    let crosshair_y = clamp_plot_y(base.plot, local_y);

    let pt = series[idx];
    let pt_y = base
        .plot
        .value_to_y(pt.value, base.scale.min, base.scale.max);
    let line_color = match mode {
        EquityChartMode::Equity => theme.palette.chart_series[0],
        EquityChartMode::CumulativePnl => theme.market_color(pt.value >= 0.0),
    };

    let mut hover_content = ChartContent::new();
    push_vertical_crosshair(
        &mut hover_content,
        base.plot,
        snapped_x,
        theme.palette.divider,
    );
    hover_content.push_discs(vec![
        DiscInstance::new(LogicalPoint::new(px(snapped_x), px(pt_y)), 4.0, line_color).with_glow(
            theme.palette.glow.beacon_width,
            theme.palette.glow.beacon_alpha,
        ),
    ]);

    let y_pill_label = if privacy_mode {
        SmolStr::new_static(PRIVACY_MASK)
    } else if matches!(mode, EquityChartMode::CumulativePnl) {
        format_signed_compact_usd(pt.value)
    } else {
        format_compact_usd(pt.value)
    };

    let span_ms = series
        .last()
        .zip(series.first())
        .map_or(0, |(l, f)| l.timestamp_ms.saturating_sub(f.timestamp_ms));
    let x_pill = (
        snapped_x,
        format_axis_time(pt.timestamp_ms, time_zone, span_ms),
    );
    let hud = build_equity_hud(EquityHudInput {
        analytics,
        mode,
        idx,
        time_zone,
        has_time: true,
        privacy_mode,
        theme,
        lang,
    });

    let tooltip_title = format_absolute_time(pt.timestamp_ms, time_zone);
    let mut tooltip_lines = Vec::with_capacity(3);
    if let Some(av) = analytics.account_value_points.get(idx) {
        tooltip_lines.push(PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.chart_hover_equity"),
            value: if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                format_compact_usd(av.value)
            },
            color: theme.palette.text_primary,
        });
    }
    if let Some(pnl) = analytics.pnl_points.get(idx) {
        tooltip_lines.push(PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.chart_hover_pnl"),
            value: if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                format_signed_compact_usd(pnl.value)
            },
            color: theme.market_color(pnl.value >= 0.0),
        });
    }
    if let Some(dd) = analytics.drawdown_points.get(idx) {
        tooltip_lines.push(PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.chart_hover_drawdown"),
            value: format_pct(dd.drawdown_pct),
            color: theme.palette.danger,
        });
    }

    Some(SeriesHoverFrame {
        hovered_index: idx,
        snapped_x,
        crosshair_y,
        hover_content,
        y_pill: (pt_y, y_pill_label, line_color),
        x_pill,
        hud,
        tooltip_title,
        tooltip_lines,
    })
}

struct EquityHudInput<'a> {
    analytics: &'a PortfolioAnalytics,
    mode: EquityChartMode,
    idx: usize,
    time_zone: UtcOffset,
    has_time: bool,
    privacy_mode: bool,
    theme: &'a Theme,
    lang: &'a LanguageState,
}

fn build_equity_hud(input: EquityHudInput<'_>) -> HudSnapshot {
    let EquityHudInput {
        analytics,
        mode,
        idx,
        time_zone,
        has_time,
        privacy_mode,
        theme,
        lang,
    } = input;
    let series = match mode {
        EquityChartMode::Equity => &analytics.account_value_points,
        EquityChartMode::CumulativePnl => &analytics.pnl_points,
    };
    let ts_ms = series.get(idx).map_or(0, |p| p.timestamp_ms);
    let mut hud = HudSnapshot {
        has_time,
        time_label: if has_time {
            format_absolute_time(ts_ms, time_zone)
        } else {
            SmolStr::new_static("")
        },
        ..Default::default()
    };

    let period_pnl_f = decimal_to_f64(analytics.period_pnl);
    hud.push(HudToken {
        swatch: Some(theme.palette.chart_series[0]),
        label: lang.text("widget.hyperliquid_wallet.period_pnl"),
        value: if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_signed_compact_usd(period_pnl_f)
        },
        color: theme.market_color(period_pnl_f >= 0.0),
    });

    if let Some(roi) = analytics.period_roi_pct {
        hud.push(HudToken {
            swatch: None,
            label: lang.text("widget.hyperliquid_wallet.period_roi"),
            value: format_signed_pct(roi),
            color: theme.market_color(roi >= 0.0),
        });
    }

    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.hyperliquid_wallet.period_volume"),
        value: if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_compact_usd(decimal_to_f64(analytics.volume))
        },
        color: theme.palette.text_primary,
    });

    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.hyperliquid_wallet.max_drawdown"),
        value: format_pct(-analytics.max_drawdown_pct),
        color: theme.palette.danger,
    });

    hud
}

pub fn build_drawdown_base(
    analytics: &PortfolioAnalytics,
    canvas_w: f32,
    canvas_h: f32,
    time_zone: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
    scratch: &mut SceneScratch,
) -> BuiltSeriesScene {
    scratch.clear();
    let plot = make_plot_rect(canvas_w, canvas_h);
    let points = &analytics.drawdown_points;
    if points.is_empty() {
        return BuiltSeriesScene {
            content: ChartContent::new(),
            plot,
            scale: compute_nice_scale(-10.0, 0.0, 4),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            rest_hud: HudSnapshot::default(),
            point_count: 0,
        };
    }

    let mut min_dd = 0.0f64;
    let mut timestamps = Vec::with_capacity(points.len());
    for pt in points {
        min_dd = min_dd.min(pt.drawdown_pct);
        timestamps.push(pt.timestamp_ms);
    }
    let lo_bound = if min_dd > -1.0 { -2.0 } else { min_dd * 1.1 }.max(-100.0);
    let scale = compute_nice_scale(lo_bound, 0.0, 4);

    let mut content = ChartContent::new();
    for &t in &scale.ticks {
        scratch
            .grid_ys
            .push(plot.value_to_y(t, scale.min, scale.max));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        true,
    );

    let zero_y = plot.value_to_y(0.0, scale.min, scale.max);
    let n = points.len();
    for (idx, pt) in points.iter().enumerate() {
        scratch.points.push(LogicalPoint::new(
            px(plot.index_to_x(idx, n)),
            px(plot.value_to_y(pt.drawdown_pct, scale.min, scale.max)),
        ));
    }

    let dd_color = theme.palette.danger;
    if scratch.points.len() >= 2 {
        content.push_mesh(ColoredMesh::area_strip(
            &scratch.points,
            zero_y,
            dd_color.with_opacity(0.02),
            dd_color.with_opacity(0.24),
        ));
        content.push_polyline(
            PolylineLayer::new(scratch.points.clone(), px(1.6), dd_color)
                .with_glow(theme.palette.glow.line_width, theme.palette.glow.line_alpha),
        );
    } else if scratch.points.len() == 1 {
        content.push_discs(vec![DiscInstance::new(scratch.points[0], 2.5, dd_color)]);
    }

    let y_ticks = build_y_ticks(&scale, plot, format_pct);
    let x_ticks = build_x_ticks_from_ts(&timestamps, plot, time_zone);

    let mut rest_hud = HudSnapshot::default();
    rest_hud.push(HudToken {
        swatch: Some(dd_color),
        label: lang.text("widget.hyperliquid_wallet.max_drawdown"),
        value: format_pct(-analytics.max_drawdown_pct),
        color: dd_color,
    });

    BuiltSeriesScene {
        content,
        plot,
        scale,
        y_ticks,
        x_ticks,
        rest_hud,
        point_count: n,
    }
}

pub fn build_drawdown_hover(
    analytics: &PortfolioAnalytics,
    base: &BuiltSeriesScene,
    local_x: f32,
    local_y: f32,
    time_zone: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
) -> Option<SeriesHoverFrame> {
    let idx = base
        .plot
        .x_to_index(local_x, analytics.drawdown_points.len())?;
    build_drawdown_hover_at_index(analytics, base, idx, local_y, time_zone, theme, lang)
}

pub fn build_drawdown_hover_at_index(
    analytics: &PortfolioAnalytics,
    base: &BuiltSeriesScene,
    idx: usize,
    local_y: f32,
    time_zone: UtcOffset,
    theme: &Theme,
    lang: &LanguageState,
) -> Option<SeriesHoverFrame> {
    let points = &analytics.drawdown_points;
    let pt = *points.get(idx)?;
    let snapped_x = base.plot.index_to_x(idx, points.len());
    let crosshair_y = if local_y.is_finite() {
        clamp_plot_y(base.plot, local_y)
    } else {
        let lo = if base.plot.y.is_finite() {
            base.plot.y
        } else {
            0.0
        };
        let h = if base.plot.height.is_finite() {
            base.plot.height.max(0.0)
        } else {
            0.0
        };
        lo + h * 0.5
    };
    let pt_y = base
        .plot
        .value_to_y(pt.drawdown_pct, base.scale.min, base.scale.max);
    let dd_color = theme.palette.danger;

    let mut hover_content = ChartContent::new();
    push_vertical_crosshair(
        &mut hover_content,
        base.plot,
        snapped_x,
        theme.palette.divider,
    );
    hover_content.push_discs(vec![
        DiscInstance::new(LogicalPoint::new(px(snapped_x), px(pt_y)), 4.0, dd_color).with_glow(
            theme.palette.glow.beacon_width,
            theme.palette.glow.beacon_alpha,
        ),
    ]);

    let span_ms = points
        .last()
        .zip(points.first())
        .map_or(0, |(l, f)| l.timestamp_ms.saturating_sub(f.timestamp_ms));
    let mut hud = HudSnapshot {
        has_time: true,
        time_label: format_absolute_time(pt.timestamp_ms, time_zone),
        ..Default::default()
    };
    hud.push(HudToken {
        swatch: Some(dd_color),
        label: lang.text("widget.hyperliquid_wallet.chart_hover_drawdown"),
        value: format_pct(pt.drawdown_pct),
        color: dd_color,
    });

    Some(SeriesHoverFrame {
        hovered_index: idx,
        snapped_x,
        crosshair_y,
        hover_content,
        y_pill: (pt_y, format_pct(pt.drawdown_pct), dd_color),
        x_pill: (
            snapped_x,
            format_axis_time(pt.timestamp_ms, time_zone, span_ms),
        ),
        hud,
        tooltip_title: format_absolute_time(pt.timestamp_ms, time_zone),
        tooltip_lines: vec![PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.chart_hover_drawdown"),
            value: format_pct(pt.drawdown_pct),
            color: dd_color,
        }],
    })
}

pub fn build_exposure_treemap_items(
    perp: &HyperliquidPerpetualState,
    spot: &HyperliquidSpotState,
    exposure: &ExposureBreakdown,
    privacy_mode: bool,
) -> Vec<TreemapItem> {
    let mut items = Vec::with_capacity(perp.positions.len() + spot.balances.len());

    for row in &exposure.perp_rows {
        let Some(pos) = perp.positions.get(row.index) else {
            continue;
        };
        let weight = decimal_to_f64(row.live_notional);
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let color = if row.live_upnl.is_zero() {
            TreemapColor::Neutral
        } else if row.live_upnl.is_sign_positive() {
            TreemapColor::up(1.0)
        } else {
            TreemapColor::down(1.0)
        };
        let subtitle = match row.live_roe_pct {
            Some(roe) => format_signed_pct(roe),
            None if privacy_mode => SmolStr::new_static(PRIVACY_MASK),
            None => format_compact_usd(weight),
        };
        items.push(TreemapItem {
            id: format_smolstr!("perp:{}", pos.listing.symbol),
            title: pos.listing.symbol.clone(),
            subtitle,
            detail: SmolStr::new_static(""),
            weight,
            color,
            highlighted: false,
            dimmed: false,
        });
    }

    for row in &exposure.spot_rows {
        let Some(bal) = spot.balances.get(row.index) else {
            continue;
        };
        let Some(val) = row.value else {
            continue;
        };
        let weight = decimal_to_f64(val);
        if !weight.is_finite() || weight < 1.0 {
            continue;
        }
        let color = match row.spot_upnl {
            Some(u) if !u.is_zero() => {
                if u.is_sign_positive() {
                    TreemapColor::up(1.0)
                } else {
                    TreemapColor::down(1.0)
                }
            }
            _ => TreemapColor::Neutral,
        };
        let subtitle = match row.spot_roe_pct {
            Some(roe) => format_signed_pct(roe),
            None => row
                .share_pct
                .map_or_else(|| SmolStr::new_static(""), format_pct),
        };
        items.push(TreemapItem {
            id: format_smolstr!("spot:{}", bal.asset),
            title: bal.asset.clone(),
            subtitle,
            detail: SmolStr::new_static(""),
            weight,
            color,
            highlighted: false,
            dimmed: false,
        });
    }

    items.sort_unstable_by(|a, b| b.weight.total_cmp(&a.weight).then_with(|| a.id.cmp(&b.id)));
    items
}

pub fn build_daily_pnl_base(
    bars: &[DailyPnlBar],
    canvas_w: f32,
    canvas_h: f32,
    time_zone: UtcOffset,
    privacy_mode: bool,
    theme: &Theme,
    lang: &LanguageState,
    scratch: &mut SceneScratch,
) -> BuiltSeriesScene {
    scratch.clear();
    let plot = make_plot_rect(canvas_w, canvas_h);
    if bars.is_empty() {
        return BuiltSeriesScene {
            content: ChartContent::new(),
            plot,
            scale: compute_nice_scale(-100.0, 100.0, 5),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            rest_hud: HudSnapshot::default(),
            point_count: 0,
        };
    }

    let mut min_v = 0.0f64;
    let mut max_v = 0.0f64;
    let mut timestamps = Vec::with_capacity(bars.len());
    let mut total_pnl = 0.0f64;
    for bar in bars {
        let val = decimal_to_f64(bar.realized_pnl);
        if val.is_finite() {
            min_v = min_v.min(val);
            max_v = max_v.max(val);
            total_pnl += val;
        }
        timestamps.push(bar.day_start_ms);
    }
    let scale = padded_scale(min_v, max_v, false);

    let mut content = ChartContent::new();
    for &t in &scale.ticks {
        scratch
            .grid_ys
            .push(plot.value_to_y(t, scale.min, scale.max));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        true,
    );
    let zero_y = plot.value_to_y(0.0, scale.min, scale.max);
    push_zero_baseline(&mut content, plot, &scale, theme.palette.divider);

    let n = bars.len();
    let slot_w = plot.width / n as f32;
    let bar_w = (slot_w * 0.65).clamp(2.0, 28.0);
    for (idx, bar) in bars.iter().enumerate() {
        let val = decimal_to_f64(bar.realized_pnl);
        if !val.is_finite() {
            continue;
        }
        let x = plot.index_to_x(idx, n);
        let y = plot.value_to_y(val, scale.min, scale.max);
        let color = theme.market_color(val >= 0.0).with_opacity(0.84);
        scratch
            .bars
            .push(BarInstance::volume_bar(x, bar_w, y, zero_y, color));
    }
    if !scratch.bars.is_empty() {
        content.push_bars(scratch.bars.clone());
    }

    let y_ticks = build_y_ticks(&scale, plot, |v| {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_signed_compact_usd(v)
        }
    });
    let x_ticks = build_x_ticks_from_ts(&timestamps, plot, time_zone);

    let mut rest_hud = HudSnapshot::default();
    rest_hud.push(HudToken {
        swatch: Some(theme.market_color(total_pnl >= 0.0)),
        label: lang.text("widget.hyperliquid_wallet.realized_pnl"),
        value: if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_signed_compact_usd(total_pnl)
        },
        color: theme.market_color(total_pnl >= 0.0),
    });

    BuiltSeriesScene {
        content,
        plot,
        scale,
        y_ticks,
        x_ticks,
        rest_hud,
        point_count: n,
    }
}

pub fn build_daily_pnl_hover(
    bars: &[DailyPnlBar],
    base: &BuiltSeriesScene,
    local_x: f32,
    local_y: f32,
    time_zone: UtcOffset,
    privacy_mode: bool,
    theme: &Theme,
    lang: &LanguageState,
) -> Option<SeriesHoverFrame> {
    if bars.is_empty() || !local_y.is_finite() {
        return None;
    }
    let idx = base.plot.x_to_index(local_x, bars.len())?;
    let bar = &bars[idx];
    let snapped_x = base.plot.index_to_x(idx, bars.len());
    let crosshair_y = clamp_plot_y(base.plot, local_y);

    let val = decimal_to_f64(bar.realized_pnl);
    let zero_y = base.plot.value_to_y(0.0, base.scale.min, base.scale.max);
    let top_y = base.plot.value_to_y(val, base.scale.min, base.scale.max);
    let slot_w = base.plot.width / bars.len() as f32;
    let bar_w = (slot_w * 0.65).clamp(2.0, 28.0);
    let col = theme.market_color(val >= 0.0);

    let mut hover_content = ChartContent::new();
    push_vertical_crosshair(
        &mut hover_content,
        base.plot,
        snapped_x,
        theme.palette.divider,
    );
    hover_content.push_bars(vec![
        BarInstance::volume_bar(snapped_x, bar_w, top_y, zero_y, col).with_glow(
            theme.palette.glow.beacon_width,
            theme.palette.glow.beacon_alpha,
        ),
    ]);

    let day_label = format_day_label(bar.day_start_ms, time_zone);
    let pnl_text = if privacy_mode {
        SmolStr::new_static(PRIVACY_MASK)
    } else {
        format_signed_compact_usd(val)
    };
    let vol_text = if privacy_mode {
        SmolStr::new_static(PRIVACY_MASK)
    } else {
        format_compact_usd(decimal_to_f64(bar.volume_usd))
    };

    let mut hud = HudSnapshot {
        has_time: true,
        time_label: day_label.clone(),
        ..Default::default()
    };
    hud.push(HudToken {
        swatch: Some(col),
        label: lang.text("widget.hyperliquid_wallet.realized_pnl"),
        value: pnl_text.clone(),
        color: col,
    });
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.hyperliquid_wallet.period_volume"),
        value: vol_text.clone(),
        color: theme.palette.text_primary,
    });

    Some(SeriesHoverFrame {
        hovered_index: idx,
        snapped_x,
        crosshair_y,
        hover_content,
        y_pill: (top_y, pnl_text.clone(), col),
        x_pill: (snapped_x, day_label.clone()),
        hud,
        tooltip_title: day_label,
        tooltip_lines: vec![
            PlotTooltipLine {
                label: lang.text("widget.hyperliquid_wallet.realized_pnl"),
                value: pnl_text,
                color: col,
            },
            PlotTooltipLine {
                label: lang.text("widget.hyperliquid_wallet.period_volume"),
                value: vol_text,
                color: theme.palette.text_primary,
            },
            PlotTooltipLine {
                label: lang.text("widget.hyperliquid_wallet.chart_hover_fills"),
                value: format_smolstr!("{}", bar.fill_count),
                color: theme.palette.text_secondary,
            },
        ],
    })
}

pub fn build_coin_pnl_base(
    coins: &[CoinPnlAttribution],
    canvas_w: f32,
    canvas_h: f32,
    theme: &Theme,
    scratch: &mut SceneScratch,
) -> BuiltCoinBarScene {
    scratch.clear();
    let plot_x = (PLOT_PAD_X + COIN_LABEL_INSET).min((canvas_w - 40.0).max(PLOT_PAD_X));
    let plot = PlotRect::new(
        plot_x,
        PLOT_PAD_TOP,
        (canvas_w - plot_x - PLOT_PAD_X).max(20.0),
        (canvas_h - PLOT_PAD_TOP - PLOT_PAD_BOTTOM).max(20.0),
    );

    let max_rows = ((plot.height / 20.0).floor() as usize).clamp(1, 12);
    let visible_count = coins.len().min(max_rows);
    if visible_count == 0 {
        return BuiltCoinBarScene {
            content: ChartContent::new(),
            plot,
            scale: compute_nice_scale(-100.0, 100.0, 5),
            zero_x: plot.x + plot.width * 0.5,
            row_labels: Vec::new(),
            slots: Vec::new(),
        };
    }

    let mut min_v = 0.0f64;
    let mut max_v = 0.0f64;
    for item in &coins[..visible_count] {
        let v = decimal_to_f64(item.net_pnl);
        if v.is_finite() {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    let scale = padded_scale(min_v, max_v, false);
    let span = (scale.max - scale.min).max(1e-12);
    let val_to_x = |v: f64| -> f32 {
        let norm = ((v - scale.min) / span).clamp(0.0, 1.0) as f32;
        plot.x + norm * plot.width
    };
    let zero_x = val_to_x(0.0);

    let mut content = ChartContent::new();
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(zero_x), px(plot.y)),
            LogicalPoint::new(px(zero_x), px(plot.y + plot.height)),
        ],
        px(1.0),
        theme.palette.divider,
    ));

    let row_step = plot.height / visible_count as f32;
    let bar_h = (row_step * 0.62).clamp(6.0, 18.0);
    let mut row_labels = Vec::with_capacity(visible_count);
    let mut slots = Vec::with_capacity(visible_count);

    for (idx, item) in coins[..visible_count].iter().enumerate() {
        let v = decimal_to_f64(item.net_pnl);
        let y_center = plot.y + (idx as f32 + 0.5) * row_step;
        let top_y = y_center - bar_h * 0.5;
        let bottom_y = y_center + bar_h * 0.5;
        let end_x = val_to_x(v);
        let left_x = zero_x.min(end_x);
        let right_x = zero_x.max(end_x);
        let bar_len = (right_x - left_x).max(2.0);
        let mid_x = (left_x + right_x) * 0.5;
        let color = theme.market_color(v >= 0.0).with_opacity(0.84);

        scratch.bars.push(BarInstance::volume_bar(
            mid_x, bar_len, top_y, bottom_y, color,
        ));
        row_labels.push((y_center, item.coin.clone()));
        slots.push(CoinBarSlot {
            index: idx,
            y_center,
            top_y,
            bottom_y,
            left_x,
            right_x,
        });
    }

    if !scratch.bars.is_empty() {
        content.push_bars(scratch.bars.clone());
    }

    BuiltCoinBarScene {
        content,
        plot,
        scale,
        zero_x,
        row_labels,
        slots,
    }
}

pub fn coin_hit_slot(base: &BuiltCoinBarScene, local_y: f32) -> Option<usize> {
    if base.slots.is_empty() || !local_y.is_finite() {
        return None;
    }
    base.slots
        .iter()
        .find(|s| local_y >= s.top_y - 4.0 && local_y <= s.bottom_y + 4.0)
        .or_else(|| {
            base.slots.iter().min_by(|a, b| {
                (a.y_center - local_y)
                    .abs()
                    .total_cmp(&(b.y_center - local_y).abs())
            })
        })
        .map(|s| s.index)
}

pub fn build_coin_pnl_hover(
    coins: &[CoinPnlAttribution],
    base: &BuiltCoinBarScene,
    local_y: f32,
    privacy_mode: bool,
    theme: &Theme,
    lang: &LanguageState,
) -> Option<(usize, ChartContent, SmolStr, Vec<PlotTooltipLine>)> {
    let slot_index = coin_hit_slot(base, local_y)?;
    let slot = base.slots.iter().find(|s| s.index == slot_index)?;

    let item = coins.get(slot.index)?;
    let v = decimal_to_f64(item.net_pnl);
    let col = theme.market_color(v >= 0.0);
    let bar_len = (slot.right_x - slot.left_x).max(2.0);
    let mid_x = (slot.left_x + slot.right_x) * 0.5;

    let mut hover_content = ChartContent::new();
    hover_content.push_bars(vec![
        BarInstance::volume_bar(mid_x, bar_len, slot.top_y, slot.bottom_y, col).with_glow(
            theme.palette.glow.beacon_width,
            theme.palette.glow.beacon_alpha,
        ),
    ]);

    let fmt_val = |d| {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_signed_compact_usd(decimal_to_f64(d))
        }
    };
    let lines = vec![
        PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.alpha_net_pnl"),
            value: fmt_val(item.net_pnl),
            color: col,
        },
        PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.alpha_realized_pnl"),
            value: fmt_val(item.realized_pnl),
            color: theme.market_color(!item.realized_pnl.is_sign_negative()),
        },
        PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.alpha_funding_pnl"),
            value: fmt_val(item.funding_pnl),
            color: theme.market_color(!item.funding_pnl.is_sign_negative()),
        },
    ];

    Some((slot.index, hover_content, item.coin.clone(), lines))
}

fn bucket_metric_value(
    bucket: &crate::analytics::ExecutionTimelineBucket,
    metric: TimelineMetric,
) -> f64 {
    match metric {
        TimelineMetric::Notional => decimal_to_f64(bucket.total_notional),
        TimelineMetric::RealizedPnl => decimal_to_f64(bucket.realized_pnl),
        TimelineMetric::Count => bucket.total_count as f64,
    }
}

pub fn build_timeline_base(
    timeline: &ExecutionTimelineModel,
    metric: TimelineMetric,
    canvas_w: f32,
    canvas_h: f32,
    time_zone: UtcOffset,
    privacy_mode: bool,
    theme: &Theme,
    scratch: &mut SceneScratch,
) -> BuiltTimelineScene {
    scratch.clear();
    let plot = make_plot_rect(canvas_w, canvas_h);
    let n = timeline.buckets.len();
    if n == 0 {
        return BuiltTimelineScene {
            content: ChartContent::new(),
            plot,
            scale: compute_nice_scale(0.0, 1.0, 5),
            zero_y: plot.y + plot.height,
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            buckets: Vec::new(),
        };
    }

    let mut min_v = 0.0f64;
    let mut max_v = 0.0f64;
    for b in &timeline.buckets {
        let v = bucket_metric_value(b, metric);
        if v.is_finite() {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    let clamp_non_neg = !matches!(metric, TimelineMetric::RealizedPnl);
    let scale = padded_scale(min_v, max_v, clamp_non_neg);

    let mut content = ChartContent::new();
    for &t in &scale.ticks {
        scratch
            .grid_ys
            .push(plot.value_to_y(t, scale.min, scale.max));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        theme.palette.grid_line,
        true,
    );
    let zero_y = plot.value_to_y(0.0, scale.min, scale.max);
    push_zero_baseline(&mut content, plot, &scale, theme.palette.divider);

    let slot_w = plot.width / n as f32;
    let bar_w = (slot_w * 0.68).clamp(2.0, 26.0);
    let mut geometries = Vec::with_capacity(n);

    for (idx, b) in timeline.buckets.iter().enumerate() {
        let center_x = plot.index_to_x(idx, n);
        let left_x = center_x - slot_w * 0.5;
        let right_x = center_x + slot_w * 0.5;
        let v = bucket_metric_value(b, metric);
        let y = plot.value_to_y(v, scale.min, scale.max);
        let (top_y, bottom_y) = (y.min(zero_y), y.max(zero_y));

        if b.total_count > 0 {
            let color = match metric {
                TimelineMetric::RealizedPnl => theme.market_color(v >= 0.0).with_opacity(0.86),
                TimelineMetric::Notional | TimelineMetric::Count => {
                    if b.has_liquidation {
                        theme.palette.danger.with_opacity(0.90)
                    } else if b.has_flip {
                        theme.palette.warning.with_opacity(0.88)
                    } else if b.buy_notional >= b.sell_notional {
                        theme.palette.market_up.with_opacity(0.84)
                    } else {
                        theme.palette.market_down.with_opacity(0.84)
                    }
                }
            };
            scratch
                .bars
                .push(BarInstance::volume_bar(center_x, bar_w, y, zero_y, color));

            if b.has_liquidation {
                scratch.discs.push(DiscInstance::new(
                    LogicalPoint::new(px(center_x), px((top_y - 4.0).max(plot.y + 3.0))),
                    3.0,
                    theme.palette.danger,
                ));
            } else if b.has_flip {
                scratch.discs.push(DiscInstance::new(
                    LogicalPoint::new(px(center_x), px((top_y - 4.0).max(plot.y + 3.0))),
                    2.5,
                    theme.palette.warning,
                ));
            }
        }

        geometries.push(TimelineBucketGeometry {
            index: idx,
            bucket_start_ms: b.bucket_start_ms,
            bucket_end_ms: b.bucket_end_ms,
            center_x,
            left_x,
            right_x,
            top_y,
            bottom_y,
        });
    }

    if !scratch.bars.is_empty() {
        content.push_bars(scratch.bars.clone());
    }
    if !scratch.discs.is_empty() {
        content.push_discs(scratch.discs.clone());
    }

    let y_ticks = build_y_ticks(&scale, plot, |v| match metric {
        TimelineMetric::Count => format_compact_count(v),
        TimelineMetric::Notional => {
            if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                format_compact_usd(v)
            }
        }
        TimelineMetric::RealizedPnl => {
            if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                format_signed_compact_usd(v)
            }
        }
    });
    let bucket_centers: Vec<i64> = timeline
        .buckets
        .iter()
        .map(|b| (b.bucket_start_ms + b.bucket_end_ms) / 2)
        .collect();
    let x_ticks = build_x_ticks_from_ts(&bucket_centers, plot, time_zone);

    BuiltTimelineScene {
        content,
        plot,
        scale,
        zero_y,
        y_ticks,
        x_ticks,
        buckets: geometries,
    }
}

pub fn timeline_hit_bucket(base: &BuiltTimelineScene, local_x: f32) -> Option<(usize, i64, i64)> {
    let idx = base.plot.x_to_index(local_x, base.buckets.len())?;
    let geom = base.buckets.get(idx)?;
    Some((geom.index, geom.bucket_start_ms, geom.bucket_end_ms))
}

pub struct TimelineHoverParams<'a> {
    pub timeline: &'a ExecutionTimelineModel,
    pub metric: TimelineMetric,
    pub base: &'a BuiltTimelineScene,
    pub local_x: f32,
    pub local_y: f32,
    pub time_zone: UtcOffset,
    pub privacy_mode: bool,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn build_timeline_hover(params: TimelineHoverParams<'_>) -> Option<SeriesHoverFrame> {
    let TimelineHoverParams {
        timeline,
        metric,
        base,
        local_x,
        local_y,
        time_zone,
        privacy_mode,
        theme,
        lang,
    } = params;
    if base.buckets.is_empty() || !local_y.is_finite() {
        return None;
    }
    let idx = base.plot.x_to_index(local_x, base.buckets.len())?;
    let b = timeline.buckets.get(idx)?;
    let geom = base.buckets.get(idx)?;
    let crosshair_y = clamp_plot_y(base.plot, local_y);

    let v = bucket_metric_value(b, metric);
    let y = base.plot.value_to_y(v, base.scale.min, base.scale.max);
    let slot_w = base.plot.width / base.buckets.len() as f32;
    let bar_w = (slot_w * 0.68).clamp(2.0, 26.0);
    let bar_color = if b.has_liquidation {
        theme.palette.danger
    } else if b.has_flip {
        theme.palette.warning
    } else if matches!(metric, TimelineMetric::RealizedPnl) {
        theme.market_color(v >= 0.0)
    } else if b.buy_notional >= b.sell_notional {
        theme.palette.market_up
    } else {
        theme.palette.market_down
    };

    let mut hover_content = ChartContent::new();
    push_vertical_crosshair(
        &mut hover_content,
        base.plot,
        geom.center_x,
        theme.palette.divider,
    );
    if b.total_count > 0 {
        hover_content.push_bars(vec![
            BarInstance::volume_bar(geom.center_x, bar_w, y, base.zero_y, bar_color).with_glow(
                theme.palette.glow.beacon_width,
                theme.palette.glow.beacon_alpha,
            ),
        ]);
    }

    let span_ms = timeline
        .window_end_ms
        .saturating_sub(timeline.window_start_ms);
    let start_lbl = format_axis_time(b.bucket_start_ms, time_zone, span_ms);
    let end_lbl = format_axis_time(b.bucket_end_ms, time_zone, span_ms);
    let title = format_smolstr!("{start_lbl} – {end_lbl}");

    let notional_str = if privacy_mode {
        SmolStr::new_static(PRIVACY_MASK)
    } else {
        format_compact_usd(decimal_to_f64(b.total_notional))
    };
    let pnl_str = if privacy_mode {
        SmolStr::new_static(PRIVACY_MASK)
    } else {
        format_signed_compact_usd(decimal_to_f64(b.realized_pnl))
    };

    let y_pill_label = match metric {
        TimelineMetric::Count => format_compact_count(v),
        TimelineMetric::Notional => notional_str.clone(),
        TimelineMetric::RealizedPnl => pnl_str.clone(),
    };

    let mut hud = HudSnapshot {
        has_time: true,
        time_label: title.clone(),
        ..Default::default()
    };
    hud.push(HudToken {
        swatch: Some(bar_color),
        label: lang.text("widget.hyperliquid_wallet.chart_hover_fills"),
        value: format_smolstr!("{}", b.total_count),
        color: theme.palette.text_primary,
    });
    hud.push(HudToken {
        swatch: None,
        label: lang.text("widget.hyperliquid_wallet.timeline_metric_notional"),
        value: notional_str.clone(),
        color: theme.palette.text_primary,
    });

    let tooltip_lines = vec![
        PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.timeline_metric_notional"),
            value: notional_str,
            color: theme.palette.text_primary,
        },
        PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.realized_pnl"),
            value: pnl_str,
            color: theme.market_color(!b.realized_pnl.is_sign_negative()),
        },
        PlotTooltipLine {
            label: lang.text("widget.hyperliquid_wallet.chart_hover_fills"),
            value: format_smolstr!("{}B / {}S", b.buy_count, b.sell_count),
            color: theme.palette.text_secondary,
        },
    ];

    Some(SeriesHoverFrame {
        hovered_index: idx,
        snapped_x: geom.center_x,
        crosshair_y,
        hover_content,
        y_pill: (y, y_pill_label, bar_color),
        x_pill: (geom.center_x, start_lbl),
        hud,
        tooltip_title: title,
        tooltip_lines,
    })
}
