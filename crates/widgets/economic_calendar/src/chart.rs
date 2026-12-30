use std::hash::{Hash, Hasher};

use ahash::AHasher;
use kytrix_model::domains::{CalendarDate, CalendarHistoryPoint, CalendarPolarity};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    canvas::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, CanvasContent, DiscInstance, PolylineLayer,
    },
    color::Color,
    controls::plot::{
        scale::{AxisScale, PlotRect, compute_nice_scale},
        series::{LayerPool, push_horizontal_grid, push_vertical_crosshair},
    },
    math::{LogicalPoint, clamp_f32, px},
    theme::{MarketColorScheme, Theme},
};

use crate::{
    clock::{add_days_clamped, format_calendar_date},
    config::HistoryPeriod,
    engine::{BeatOutcome, compute_surprise},
};

const MAIN_PLOT_RATIO: f32 = 0.65;
const SUBPLOT_GAP_PX: f32 = 10.0;
pub const PLOT_PAD_TOP_PX: f32 = 16.0;
pub const PLOT_PAD_BOTTOM_PX: f32 = 6.0;
pub const PLOT_PAD_LEFT_PX: f32 = 16.0;
pub const PLOT_PAD_RIGHT_PX: f32 = 16.0;
pub const HOVER_TIP_RADIUS_PX: f32 = 4.5;
pub const HOVER_GLOW_INNER_SIGMA: f32 = 2.2;
pub const HOVER_GLOW_OUTER_SIGMA: f32 = 5.0;

#[derive(Clone, Debug, PartialEq)]
pub struct ChartPointGeom {
    pub index: usize,
    pub date: CalendarDate,
    pub date_label: SmolStr,
    pub reference: Option<SmolStr>,
    pub x: f32,
    pub actual_y: Option<f32>,
    pub forecast_y: Option<f32>,
    pub surprise_y: Option<f32>,
    pub actual_display: SmolStr,
    pub forecast_display: SmolStr,
    pub previous_display: SmolStr,
    pub surprise_display: SmolStr,
    pub outcome: BeatOutcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ChartCacheKey {
    width_q: i32,
    height_q: i32,
    period: HistoryPeriod,
    polarity: CalendarPolarity,
    market_scheme: MarketColorScheme,
    data_hash: u64,
}

#[derive(Clone, Debug)]
pub struct CachedChartGeometry {
    key: Option<ChartCacheKey>,
    pool: LayerPool,
    pub width: f32,
    pub height: f32,
    pub main_plot: PlotRect,
    pub surprise_plot: PlotRect,
    pub surprise_zero_y: f32,
    pub base_content: CanvasContent,
    pub points: Vec<ChartPointGeom>,
    pub left_y_ticks: Vec<(f32, SmolStr)>,
    pub right_y_ticks: Vec<(f32, SmolStr)>,
    pub x_ticks: Vec<(f32, SmolStr)>,
    pub build_count: u64,
}

impl Default for CachedChartGeometry {
    fn default() -> Self {
        Self::new()
    }
}

impl CachedChartGeometry {
    pub fn new() -> Self {
        Self {
            key: None,
            pool: LayerPool::new(),
            width: 0.0,
            height: 0.0,
            main_plot: PlotRect::new(0.0, 0.0, 0.0, 0.0),
            surprise_plot: PlotRect::new(0.0, 0.0, 0.0, 0.0),
            surprise_zero_y: 0.0,
            base_content: CanvasContent::default(),
            points: Vec::new(),
            left_y_ticks: Vec::new(),
            right_y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            build_count: 0,
        }
    }

    pub fn invalidate(&mut self) {
        self.key = None;
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.base_content = CanvasContent::default();
        self.points.clear();
        self.left_y_ticks.clear();
        self.right_y_ticks.clear();
        self.x_ticks.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn take_base_content(&mut self) -> CanvasContent {
        std::mem::take(&mut self.base_content)
    }

    pub fn rebuild_if_needed(
        &mut self,
        history: &[CalendarHistoryPoint],
        period: HistoryPeriod,
        polarity: CalendarPolarity,
        width: f32,
        height: f32,
        theme: &Theme,
    ) -> bool {
        let data_hash = hash_history_data(history);
        self.rebuild_if_needed_with_hash(history, data_hash, period, polarity, width, height, theme)
    }

    pub fn rebuild_if_needed_with_hash(
        &mut self,
        history: &[CalendarHistoryPoint],
        data_hash: u64,
        period: HistoryPeriod,
        polarity: CalendarPolarity,
        width: f32,
        height: f32,
        theme: &Theme,
    ) -> bool {
        let w = if width.is_finite() {
            clamp_f32(width, 40.0, 16384.0)
        } else {
            40.0
        };
        let h = if height.is_finite() {
            clamp_f32(height, 60.0, 16384.0)
        } else {
            60.0
        };
        let next_key = ChartCacheKey {
            width_q: (w * 2.0).round() as i32,
            height_q: (h * 2.0).round() as i32,
            period,
            polarity,
            market_scheme: theme.config.market_scheme,
            data_hash,
        };
        if self.key == Some(next_key) {
            return false;
        }
        self.key = Some(next_key);
        self.width = w;
        self.height = h;
        self.rebuild_geometry(history, period, polarity, w, h, theme);
        self.build_count = self.build_count.wrapping_add(1);
        true
    }

    fn rebuild_geometry(
        &mut self,
        history: &[CalendarHistoryPoint],
        period: HistoryPeriod,
        polarity: CalendarPolarity,
        width: f32,
        height: f32,
        theme: &Theme,
    ) {
        let prev = std::mem::take(&mut self.base_content);
        self.pool.recycle(prev);
        self.points.clear();
        self.left_y_ticks.clear();
        self.right_y_ticks.clear();
        self.x_ticks.clear();

        let sliced = slice_history_by_period(history, period);
        if sliced.is_empty() {
            return;
        }

        let plot_w = (width - PLOT_PAD_LEFT_PX - PLOT_PAD_RIGHT_PX).max(16.0);
        let usable_h = (height - PLOT_PAD_TOP_PX - PLOT_PAD_BOTTOM_PX - SUBPLOT_GAP_PX).max(24.0);
        let main_h = (usable_h * MAIN_PLOT_RATIO).max(14.0);
        let surprise_h = (usable_h - main_h).max(10.0);

        let main_plot = PlotRect::new(PLOT_PAD_LEFT_PX, PLOT_PAD_TOP_PX, plot_w, main_h);
        let surprise_plot = PlotRect::new(
            PLOT_PAD_LEFT_PX,
            PLOT_PAD_TOP_PX + main_h + SUBPLOT_GAP_PX,
            plot_w,
            surprise_h,
        );
        self.main_plot = main_plot;
        self.surprise_plot = surprise_plot;

        let mut main_min = f64::INFINITY;
        let mut main_max = f64::NEG_INFINITY;
        let mut surprise_min = 0.0_f64;
        let mut surprise_max = 0.0_f64;

        let mut surprises: Vec<(Option<f64>, BeatOutcome, Option<SmolStr>)> =
            Vec::with_capacity(sliced.len());

        for pt in &sliced {
            if let Some(a) = pt.actual.as_ref().and_then(|v| v.numeric.get()) {
                main_min = main_min.min(a);
                main_max = main_max.max(a);
            }
            if let Some(f) = pt.forecast.as_ref().and_then(|v| v.numeric.get()) {
                main_min = main_min.min(f);
                main_max = main_max.max(f);
            }
            let sup = compute_surprise(pt.actual.as_ref(), pt.forecast.as_ref(), polarity);
            if let Some(delta) = sup.0
                && delta.is_finite()
            {
                surprise_min = surprise_min.min(delta);
                surprise_max = surprise_max.max(delta);
            }
            surprises.push(sup);
        }

        if !main_min.is_finite() || !main_max.is_finite() {
            main_min = 0.0;
            main_max = 1.0;
        }
        let main_scale = compute_nice_scale(main_min, main_max, 3, AxisScale::Linear);
        let selected_main = select_up_to_three_ticks(&main_scale.ticks);
        let mut main_tick_ys = Vec::with_capacity(selected_main.len());
        for val in selected_main {
            let y = clamp_f32(
                main_plot.value_to_y_linear(val, main_scale.min, main_scale.max),
                main_plot.y,
                main_plot.y + main_plot.height,
            );
            if y.is_finite() {
                main_tick_ys.push(y);
                self.right_y_ticks.push((y, format_axis_number(val)));
            }
        }

        if (surprise_max - surprise_min).abs() < 1e-12 {
            surprise_min = -1.0;
            surprise_max = 1.0;
        }
        let surprise_scale = compute_nice_scale(surprise_min, surprise_max, 3, AxisScale::Linear);
        let surprise_zero_y = clamp_f32(
            surprise_plot.value_to_y_linear(0.0, surprise_scale.min, surprise_scale.max),
            surprise_plot.y,
            surprise_plot.y + surprise_plot.height,
        );
        self.surprise_zero_y = surprise_zero_y;
        let selected_surprise = select_up_to_three_ticks(&surprise_scale.ticks);
        let mut surprise_tick_ys = Vec::with_capacity(selected_surprise.len());
        for val in selected_surprise {
            let y = clamp_f32(
                surprise_plot.value_to_y_linear(val, surprise_scale.min, surprise_scale.max),
                surprise_plot.y,
                surprise_plot.y + surprise_plot.height,
            );
            if y.is_finite() {
                surprise_tick_ys.push(y);
                self.left_y_ticks.push((y, format_axis_number(val)));
            }
        }

        let p = theme.palette;
        let mut content = CanvasContent::new();
        push_horizontal_grid(
            &mut content,
            &mut self.pool,
            main_plot,
            &main_tick_ys,
            p.grid_line,
            true,
        );
        push_horizontal_grid(
            &mut content,
            &mut self.pool,
            surprise_plot,
            &surprise_tick_ys,
            p.grid_line,
            true,
        );
        push_horizontal_grid(
            &mut content,
            &mut self.pool,
            surprise_plot,
            &[surprise_zero_y],
            p.divider,
            false,
        );

        let count = sliced.len();
        let mut actual_run: Vec<LogicalPoint> = Vec::with_capacity(count);
        let mut forecast_run: Vec<LogicalPoint> = Vec::with_capacity(count);
        let mut actual_discs: Vec<DiscInstance> = Vec::with_capacity(count);
        let mut forecast_discs: Vec<DiscInstance> = Vec::with_capacity(count);
        let mut surprise_bars: Vec<BarInstance> = Vec::with_capacity(count);
        let bar_w = clamp_f32((plot_w / count.max(1) as f32) * 0.54, 2.0, 14.0);

        for (idx, pt) in sliced.iter().enumerate() {
            let x = main_plot.index_to_x(idx, count);
            let (sup_delta, outcome, sup_disp) = &surprises[idx];

            let actual_y = pt
                .actual
                .as_ref()
                .and_then(|v| v.numeric.get())
                .map(|v| main_plot.value_to_y_linear(v, main_scale.min, main_scale.max));
            let forecast_y = pt
                .forecast
                .as_ref()
                .and_then(|v| v.numeric.get())
                .map(|v| main_plot.value_to_y_linear(v, main_scale.min, main_scale.max));
            let surprise_y = sup_delta.filter(|v| v.is_finite()).map(|v| {
                surprise_plot.value_to_y_linear(v, surprise_scale.min, surprise_scale.max)
            });

            if let Some(fy) = forecast_y {
                let lp = LogicalPoint::new(px(x), px(fy));
                forecast_run.push(lp);
                forecast_discs.push(DiscInstance::new(lp, 2.0, p.text_muted));
            } else if forecast_run.len() >= 2 {
                content.push_polyline(
                    PolylineLayer::new(
                        std::mem::take(&mut forecast_run),
                        px(1.25),
                        p.text_muted.with_opacity(0.75),
                    )
                    .with_dash(4.0, 3.0),
                );
            } else {
                forecast_run.clear();
            }

            if let Some(ay) = actual_y {
                let lp = LogicalPoint::new(px(x), px(ay));
                actual_run.push(lp);
                let col = outcome_color(*outcome, theme, p.chart_series[0]);
                actual_discs.push(DiscInstance::new(lp, 3.2, col));
            } else if actual_run.len() >= 2 {
                content.push_polyline(PolylineLayer::new(
                    std::mem::take(&mut actual_run),
                    px(1.75),
                    p.chart_series[0],
                ));
            } else {
                actual_run.clear();
            }

            if let Some(sy) = surprise_y {
                let col = outcome_color(*outcome, theme, p.text_muted);
                surprise_bars.push(BarInstance::volume_bar(x, bar_w, sy, surprise_zero_y, col));
            }

            let date_label = format_calendar_date(pt.date);
            let actual_display = pt
                .actual
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let forecast_display = pt
                .forecast
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let previous_display = pt
                .previous
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let surprise_display = sup_disp
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("--"));

            self.points.push(ChartPointGeom {
                index: idx,
                date: pt.date,
                date_label,
                reference: pt.reference.clone(),
                x,
                actual_y,
                forecast_y,
                surprise_y,
                actual_display,
                forecast_display,
                previous_display,
                surprise_display,
                outcome: *outcome,
            });
        }

        if forecast_run.len() >= 2 {
            content.push_polyline(
                PolylineLayer::new(forecast_run, px(1.25), p.text_muted.with_opacity(0.75))
                    .with_dash(4.0, 3.0),
            );
        }
        if actual_run.len() >= 2 {
            content.push_polyline(PolylineLayer::new(actual_run, px(1.75), p.chart_series[0]));
        }
        if !surprise_bars.is_empty() {
            content.push_bars(surprise_bars);
        }
        if !forecast_discs.is_empty() {
            content.push_discs(forecast_discs);
        }
        if !actual_discs.is_empty() {
            content.push_discs(actual_discs);
        }

        if count == 1 {
            self.x_ticks
                .push((self.points[0].x, self.points[0].date_label.clone()));
        } else if count >= 2 {
            let max_x_ticks = clamp_f32((plot_w / 82.0).floor(), 2.0, 5.0) as usize;
            let step = ((count - 1) as f32 / (max_x_ticks - 1) as f32).ceil() as usize;
            let mut idx = 0usize;
            while idx < count {
                self.x_ticks
                    .push((self.points[idx].x, self.points[idx].date_label.clone()));
                if idx + step >= count && idx != count - 1 {
                    self.x_ticks.push((
                        self.points[count - 1].x,
                        self.points[count - 1].date_label.clone(),
                    ));
                    break;
                }
                idx += step.max(1);
            }
        }

        self.base_content = content;
    }

    pub fn hit_test(&self, local_x: f32, local_y: f32) -> Option<usize> {
        if self.points.is_empty() || !local_x.is_finite() || !local_y.is_finite() {
            return None;
        }
        if local_y < 0.0 || local_y > self.height {
            return None;
        }
        self.main_plot.x_to_index(local_x, self.points.len())
    }

    pub fn build_crosshair_overlay(&self, index: usize, theme: &Theme) -> CanvasContent {
        let mut overlay = CanvasContent::new();
        let Some(pt) = self.points.get(index) else {
            return overlay;
        };
        let p = theme.palette;
        let line_color = p.text_muted.with_opacity(0.65);
        let mut pool = LayerPool::new();
        push_vertical_crosshair(&mut overlay, &mut pool, self.main_plot, pt.x, line_color);
        push_vertical_crosshair(
            &mut overlay,
            &mut pool,
            self.surprise_plot,
            pt.x,
            line_color,
        );

        let mut discs = Vec::with_capacity(2);
        if let Some(fy) = pt.forecast_y {
            discs.push(DiscInstance::new(
                LogicalPoint::new(px(pt.x), px(fy)),
                3.2,
                p.text_secondary,
            ));
        }
        if let Some(ay) = pt.actual_y {
            let col = outcome_color(pt.outcome, theme, p.chart_series[0]);
            let tip = LogicalPoint::new(px(pt.x), px(ay));
            discs.push(DiscInstance::new(tip, HOVER_TIP_RADIUS_PX, col));
            let g = p.glow;
            overlay.push_active_glow(ActiveBarGlow {
                shape: ActiveBarGlowShape::SegmentTip {
                    tip,
                    tip_radius: HOVER_TIP_RADIUS_PX,
                    stroke_width: 1.75,
                    seg1_start: None,
                    seg2_start: None,
                },
                color: col,
                inner_sigma: HOVER_GLOW_INNER_SIGMA,
                outer_sigma: HOVER_GLOW_OUTER_SIGMA,
                inner_alpha: g.active_tip_inner_alpha,
                outer_alpha: g.active_tip_outer_alpha,
            });
        }
        if !discs.is_empty() {
            overlay.push_discs(discs);
        }
        overlay
    }
}

pub fn outcome_color(outcome: BeatOutcome, theme: &Theme, fallback: Color) -> Color {
    match outcome {
        BeatOutcome::Stronger => theme.palette.market_up,
        BeatOutcome::Weaker => theme.palette.market_down,
        BeatOutcome::Inline | BeatOutcome::Neutral => fallback,
    }
}

pub fn slice_history_by_period(
    history: &[CalendarHistoryPoint],
    period: HistoryPeriod,
) -> Vec<CalendarHistoryPoint> {
    if history.is_empty() {
        return Vec::new();
    }
    let mut sorted = history.to_vec();
    sorted.sort_by_key(|a| a.date);
    let Some(days) = period.days() else {
        return sorted;
    };
    let latest_date = sorted.last().map_or_else(CalendarDate::default, |p| p.date);
    let cutoff = add_days_clamped(latest_date, -days);
    sorted.into_iter().filter(|pt| pt.date >= cutoff).collect()
}

pub fn period_availability(history: &[CalendarHistoryPoint]) -> [bool; 3] {
    if history.is_empty() {
        return [false, false, false];
    }
    let mut sorted = history.to_vec();
    sorted.sort_by_key(|a| a.date);
    let first = sorted.first().expect("non-empty").date;
    let last = sorted.last().expect("non-empty").date;
    let span_days = first.days_until(last).unwrap_or(0).max(0);
    let has_1y = !slice_history_by_period(&sorted, HistoryPeriod::OneYear).is_empty();
    let has_3y = span_days > 365;
    [has_1y, has_3y, true]
}

pub fn hash_history_data(history: &[CalendarHistoryPoint]) -> u64 {
    let mut hasher = AHasher::default();
    history.len().hash(&mut hasher);
    for pt in history {
        pt.date.hash(&mut hasher);
        pt.reference.hash(&mut hasher);
        hash_metric(pt.actual.as_ref(), &mut hasher);
        hash_metric(pt.forecast.as_ref(), &mut hasher);
        hash_metric(pt.previous.as_ref(), &mut hasher);
    }
    hasher.finish()
}

fn hash_metric(val: Option<&kytrix_model::domains::CalendarMetricValue>, hasher: &mut AHasher) {
    match val {
        None => 0u8.hash(hasher),
        Some(m) => {
            1u8.hash(hasher);
            m.display.hash(hasher);
            m.numeric.hash(hasher);
            m.unit.hash(hasher);
        }
    }
}

pub fn format_axis_number(val: f64) -> SmolStr {
    if !val.is_finite() {
        return SmolStr::new_static("0");
    }
    let cleaned = if val.abs() < 1e-10 { 0.0 } else { val };
    let abs = cleaned.abs();
    if abs >= 1_000_000.0 {
        format_smolstr!("{:.1}M", cleaned / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format_smolstr!("{:.1}K", cleaned / 1_000.0)
    } else if (cleaned - cleaned.round()).abs() < 1e-6 {
        format_smolstr!("{cleaned:.0}")
    } else {
        let s = format!("{cleaned:.3}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        SmolStr::new(trimmed)
    }
}

fn select_up_to_three_ticks(ticks: &[f64]) -> Vec<f64> {
    if ticks.len() <= 3 {
        return ticks.to_vec();
    }
    vec![ticks[0], ticks[ticks.len() / 2], ticks[ticks.len() - 1]]
}
