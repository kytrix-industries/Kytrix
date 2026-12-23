use smol_str::SmolStr;
use time::Date;
use ui::{
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, ChartContent, ColoredMesh, DiscInstance,
        PolylineLayer,
    },
    color::Color,
    finance::plot_frame::{NiceScale, PlotRect, compute_nice_scale, push_horizontal_grid},
    math::{LogicalPoint, clamp_f32, px},
    theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    analytics::{BarIssuerBreakdown, EtfProjection},
    config::{EtfBarMode, EtfGranularity, EtfMaPeriod},
    model::{
        EtfAssetMatrix, format_axis_tick, format_header_date, format_money, format_month_date,
        format_short_date, format_signed_money, format_week_range,
    },
    viewport::{EtfViewport, EtfXProjection, VisibleRange},
};

pub const MAX_HUD_TOKENS: usize = 6;
pub const HUD_TOP_CLEARANCE_PX: f32 = 24.0;
pub const PLOT_PAD_X: f32 = 8.0;
pub const PLOT_PAD_BOTTOM: f32 = 8.0;

#[derive(Clone, Debug, Default)]
pub struct EtfSceneScratch {
    pub points_a: Vec<LogicalPoint>,
    pub points_b: Vec<LogicalPoint>,
    pub bars: Vec<BarInstance>,
    pub discs: Vec<DiscInstance>,
    pub grid_ys: Vec<f32>,
}

impl EtfSceneScratch {
    pub fn clear(&mut self) {
        self.points_a.clear();
        self.points_b.clear();
        self.bars.clear();
        self.discs.clear();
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct YAxisGeometry {
    pub scale: NiceScale,
    pub ticks: Vec<AxisTick>,
    pub accent_color: Color,
}

#[derive(Clone, Debug)]
pub struct FlowBaseScene {
    pub content: ChartContent,
    pub left_axis: Option<YAxisGeometry>,
    pub right_axis: Option<YAxisGeometry>,
    pub x_ticks: Vec<XTick>,
    pub latest_right_badge: Option<(f32, SmolStr, Color)>,
    pub rest_hud: HudSnapshot,
    pub proj: EtfXProjection,
    pub visible: VisibleRange,
    pub plot: PlotRect,
    pub bar_mode: EtfBarMode,
    pub show_cumulative: bool,
    pub ma_period: EtfMaPeriod,
}

#[derive(Clone, Debug)]
pub struct FlowHoverFrame {
    pub bar_index: usize,
    pub snapped_x: f32,
    pub flow_y: f32,
    pub crosshair_y: f32,
    pub show_crosshair: bool,
    pub hover_content: ChartContent,
    pub left_pill: Option<(f32, SmolStr, Color)>,
    pub right_pill: Option<(f32, SmolStr, Color)>,
    pub x_pill: (f32, SmolStr),
    pub hud: HudSnapshot,
    pub breakdown: Option<BarIssuerBreakdown>,
}

#[derive(Clone, Debug)]
pub struct IssuersBaseScene {
    pub content: ChartContent,
    pub right_axis: YAxisGeometry,
    pub x_ticks: Vec<XTick>,
    pub latest_right_badge: Option<(f32, SmolStr, Color)>,
    pub rest_hud: HudSnapshot,
    pub proj: EtfXProjection,
    pub day_start: usize,
    pub day_end: usize,
    pub plot: PlotRect,
}

#[derive(Clone, Debug)]
pub struct IssuersHoverFrame {
    pub day_index: usize,
    pub snapped_x: f32,
    pub crosshair_y: f32,
    pub hover_content: ChartContent,
    pub right_pill: (f32, SmolStr, Color),
    pub x_pill: (f32, SmolStr),
    pub hud: HudSnapshot,
}

pub fn make_plot_rect(canvas_w: f32, canvas_h: f32) -> PlotRect {
    let w = (canvas_w - PLOT_PAD_X * 2.0).max(20.0);
    let h = (canvas_h - HUD_TOP_CLEARANCE_PX - PLOT_PAD_BOTTOM).max(20.0);
    PlotRect::new(PLOT_PAD_X, HUD_TOP_CLEARANCE_PX, w, h)
}

pub fn value_to_y_band(value: f64, min: f64, max: f64, top: f32, bottom: f32) -> f32 {
    let height = (bottom - top).max(1.0);
    if !(value.is_finite() && min.is_finite() && max.is_finite()) {
        return bottom;
    }
    let (lo, hi) = (min.min(max), min.max(max));
    let norm = ((value - lo) / (hi - lo).max(1e-12)).clamp(0.0, 1.0) as f32;
    top + (1.0 - norm) * height
}

pub fn y_to_value_band(y: f32, min: f64, max: f64, top: f32, bottom: f32) -> f64 {
    let height = f64::from((bottom - top).max(1.0));
    let (lo, hi) = (min.min(max), min.max(max));
    let norm = (1.0 - (f64::from(y - top) / height)).clamp(0.0, 1.0);
    lo + norm * (hi - lo)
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
        span * 0.06
    };
    let lo = if clamp_non_negative {
        (lo_raw - pad).max(0.0)
    } else {
        lo_raw - pad
    };
    let hi = hi_raw + pad;
    compute_nice_scale(lo, hi, max_ticks)
}

pub fn scale_ticks(
    scale: &NiceScale,
    top: f32,
    bottom: f32,
    fmt: impl Fn(f64, f64) -> SmolStr,
) -> Vec<AxisTick> {
    scale
        .ticks
        .iter()
        .rev()
        .take(8)
        .map(|&v| AxisTick {
            y: value_to_y_band(v, scale.min, scale.max, top, bottom),
            label: fmt(v, scale.step),
        })
        .collect()
}

pub fn flow_value_color(value: f64, theme: &Theme) -> Color {
    if value > 0.0 {
        theme.market_color(true)
    } else if value < 0.0 {
        theme.market_color(false)
    } else {
        theme.palette.text_primary
    }
}

pub fn format_bar_period_label(
    granularity: EtfGranularity,
    start_date: Date,
    end_date: Date,
) -> SmolStr {
    match granularity {
        EtfGranularity::Daily => format_header_date(end_date),
        EtfGranularity::Weekly => format_week_range(start_date, end_date),
        EtfGranularity::Monthly => format_month_date(end_date),
    }
}

pub struct FlowBaseSceneInput<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub viewport: &'a EtfViewport,
    pub bar_mode: EtfBarMode,
    pub show_cumulative: bool,
    pub ma_period: EtfMaPeriod,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn build_flow_base_scene(
    input: FlowBaseSceneInput<'_>,
    scratch: &mut EtfSceneScratch,
) -> FlowBaseScene {
    scratch.clear();
    let plot = make_plot_rect(input.canvas_w, input.canvas_h);
    let len = input.proj.bars.len();
    let x_proj = input.viewport.x_projection(len, plot.x, plot.width);
    let visible = x_proj.visible_range(len);

    if len == 0 || visible.end <= visible.start {
        return FlowBaseScene {
            content: ChartContent::new(),
            left_axis: None,
            right_axis: None,
            x_ticks: Vec::new(),
            latest_right_badge: None,
            rest_hud: HudSnapshot::default(),
            proj: x_proj,
            visible,
            plot,
            bar_mode: input.bar_mode,
            show_cumulative: input.show_cumulative,
            ma_period: input.ma_period,
        };
    }

    let draw_top = plot.y;
    let draw_bottom = plot.y + plot.height;
    let theme = input.theme;
    let palette = theme.palette;
    let glow = palette.glow;
    let f = input.matrix.ticker_count();

    let ma_active =
        input.proj.granularity == EtfGranularity::Daily && input.ma_period != EtfMaPeriod::Off;

    let mut flow_lo = 0.0f64;
    let mut flow_hi = 0.0f64;
    let mut cum_lo = f64::INFINITY;
    let mut cum_hi = f64::NEG_INFINITY;

    for b in visible.start..visible.end {
        let bar = &input.proj.bars[b];
        if input.bar_mode == EtfBarMode::Net {
            if bar.has_any_present && bar.net_flow.is_finite() {
                flow_lo = flow_lo.min(bar.net_flow);
                flow_hi = flow_hi.max(bar.net_flow);
            }
        } else if f > 0 {
            let present_sel = input.proj.bar_present_masks[b] & input.proj.selected_mask;
            if present_sel != 0 {
                let row = input.proj.bar_ticker_slice(b, f);
                let mut pos_sum = 0.0f64;
                let mut neg_sum = 0.0f64;
                let mut bits = present_sel;
                while bits != 0 {
                    let ti = bits.trailing_zeros() as usize;
                    let v = row[ti];
                    if v >= 0.0 {
                        pos_sum += v;
                    } else {
                        neg_sum += v;
                    }
                    bits &= bits - 1;
                }
                flow_lo = flow_lo.min(neg_sum);
                flow_hi = flow_hi.max(pos_sum);
            }
        }

        if ma_active {
            let ma_v = match input.ma_period {
                EtfMaPeriod::Off => f64::NAN,
                EtfMaPeriod::Days7 => bar.ma7,
                EtfMaPeriod::Days30 => bar.ma30,
            };
            if ma_v.is_finite() {
                flow_lo = flow_lo.min(ma_v);
                flow_hi = flow_hi.max(ma_v);
            }
        }

        if input.show_cumulative && bar.cum_flow.is_finite() {
            cum_lo = cum_lo.min(bar.cum_flow);
            cum_hi = cum_hi.max(bar.cum_flow);
        }
    }

    let left_scale = if flow_lo == 0.0 && flow_hi == 0.0 {
        compute_nice_scale(-1.0, 1.0, 5)
    } else {
        let span = (flow_hi - flow_lo).max(1e-6);
        let lo = if flow_lo < 0.0 {
            flow_lo - span * 0.08
        } else {
            0.0
        };
        let hi = if flow_hi > 0.0 {
            flow_hi + span * 0.08
        } else {
            0.0
        };
        compute_nice_scale(lo, hi, 5)
    };

    let right_scale = if input.show_cumulative && cum_lo.is_finite() && cum_hi.is_finite() {
        Some(compute_padded_scale(cum_lo, cum_hi, false, 5))
    } else {
        input
            .show_cumulative
            .then(|| compute_nice_scale(0.0, 1.0, 5))
    };

    let mut content = ChartContent::new();

    for &tick_v in &left_scale.ticks {
        scratch.grid_ys.push(value_to_y_band(
            tick_v,
            left_scale.min,
            left_scale.max,
            draw_top,
            draw_bottom,
        ));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        palette.grid_line,
        true,
    );

    let zero_y = value_to_y_band(0.0, left_scale.min, left_scale.max, draw_top, draw_bottom);
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(plot.x), px(zero_y)),
            LogicalPoint::new(px(plot.x + plot.width), px(zero_y)),
        ],
        px(1.0),
        palette.divider,
    ));

    let bar_w = (x_proj.step_px as f32 * 0.66).clamp(2.0, 18.0);
    for b in visible.start..visible.end {
        let bar = &input.proj.bars[b];
        let cx = x_proj.index_to_x(b);
        if input.bar_mode == EtfBarMode::Net {
            if !bar.has_any_present {
                continue;
            }
            let flow = bar.net_flow;
            let val_y =
                value_to_y_band(flow, left_scale.min, left_scale.max, draw_top, draw_bottom);
            let (top_y, bottom_y) = clamp_bar_span(val_y, zero_y, flow);
            let color = if flow == 0.0 {
                palette.text_dim.with_opacity(0.55)
            } else {
                theme.market_color(flow > 0.0)
            };
            scratch
                .bars
                .push(BarInstance::volume_bar(cx, bar_w, top_y, bottom_y, color));
        } else if f > 0 {
            let present_sel = input.proj.bar_present_masks[b] & input.proj.selected_mask;
            if present_sel == 0 {
                if bar.has_any_present {
                    let color = palette.text_dim.with_opacity(0.55);
                    scratch.bars.push(BarInstance::volume_bar(
                        cx,
                        bar_w,
                        zero_y - 0.75,
                        zero_y + 0.75,
                        color,
                    ));
                }
                continue;
            }

            let row = input.proj.bar_ticker_slice(b, f);
            let mut pos_acc = 0.0f64;
            let mut neg_acc = 0.0f64;
            let mut other_pos = 0.0f64;
            let mut other_neg = 0.0f64;
            let mut has_other_pos = false;
            let mut has_other_neg = false;
            let mut emitted_any = false;

            let mut bits = present_sel;
            while bits != 0 {
                let ti = bits.trailing_zeros() as usize;
                let v = row[ti];
                if let Some(slot) = input.proj.top5_slot(ti) {
                    let color = theme.series_color(usize::from(slot));
                    if v > 0.0 {
                        let next = pos_acc + v;
                        let y0 = value_to_y_band(
                            pos_acc,
                            left_scale.min,
                            left_scale.max,
                            draw_top,
                            draw_bottom,
                        );
                        let y1 = value_to_y_band(
                            next,
                            left_scale.min,
                            left_scale.max,
                            draw_top,
                            draw_bottom,
                        );
                        scratch
                            .bars
                            .push(BarInstance::volume_bar(cx, bar_w, y1, y0, color));
                        pos_acc = next;
                        emitted_any = true;
                    } else if v < 0.0 {
                        let next = neg_acc + v;
                        let y0 = value_to_y_band(
                            neg_acc,
                            left_scale.min,
                            left_scale.max,
                            draw_top,
                            draw_bottom,
                        );
                        let y1 = value_to_y_band(
                            next,
                            left_scale.min,
                            left_scale.max,
                            draw_top,
                            draw_bottom,
                        );
                        scratch
                            .bars
                            .push(BarInstance::volume_bar(cx, bar_w, y0, y1, color));
                        neg_acc = next;
                        emitted_any = true;
                    }
                } else if v > 0.0 {
                    other_pos += v;
                    has_other_pos = true;
                } else if v < 0.0 {
                    other_neg += v;
                    has_other_neg = true;
                }
                bits &= bits - 1;
            }

            let others_col = theme.series_color(5);
            if has_other_pos {
                let next = pos_acc + other_pos;
                let y0 = value_to_y_band(
                    pos_acc,
                    left_scale.min,
                    left_scale.max,
                    draw_top,
                    draw_bottom,
                );
                let y1 =
                    value_to_y_band(next, left_scale.min, left_scale.max, draw_top, draw_bottom);
                scratch
                    .bars
                    .push(BarInstance::volume_bar(cx, bar_w, y1, y0, others_col));
                emitted_any = true;
            }
            if has_other_neg {
                let next = neg_acc + other_neg;
                let y0 = value_to_y_band(
                    neg_acc,
                    left_scale.min,
                    left_scale.max,
                    draw_top,
                    draw_bottom,
                );
                let y1 =
                    value_to_y_band(next, left_scale.min, left_scale.max, draw_top, draw_bottom);
                scratch
                    .bars
                    .push(BarInstance::volume_bar(cx, bar_w, y0, y1, others_col));
                emitted_any = true;
            }
            if !emitted_any {
                scratch.bars.push(BarInstance::volume_bar(
                    cx,
                    bar_w,
                    zero_y - 0.75,
                    zero_y + 0.75,
                    palette.text_dim.with_opacity(0.55),
                ));
            }
        }
    }
    if !scratch.bars.is_empty() {
        content.push_bars(scratch.bars.clone());
    }

    let cum_col = theme.series_color(0);
    if let Some(r_scale) = &right_scale {
        for (b, bar) in input.proj.bars[visible.start..visible.end]
            .iter()
            .enumerate()
        {
            let cum_v = bar.cum_flow;
            if cum_v.is_finite() {
                let x = x_proj.index_to_x(visible.start + b);
                let y = value_to_y_band(cum_v, r_scale.min, r_scale.max, draw_top, draw_bottom);
                scratch.points_a.push(LogicalPoint::new(px(x), px(y)));
            }
        }
        if scratch.points_a.len() >= 2 {
            content.push_mesh(ColoredMesh::area_strip(
                &scratch.points_a,
                draw_bottom,
                cum_col.with_opacity(0.12),
                cum_col.with_opacity(0.0),
            ));
            content.push_polyline(
                PolylineLayer::new(scratch.points_a.clone(), px(1.8), cum_col)
                    .with_glow(glow.line_width, glow.line_alpha),
            );
        } else if scratch.points_a.len() == 1 {
            scratch.discs.push(
                DiscInstance::new(scratch.points_a[0], 3.0, cum_col)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            );
        }
    }

    let ma_col = theme.series_color(1);
    if ma_active {
        for b in visible.start..visible.end {
            let bar = &input.proj.bars[b];
            let ma_v = match input.ma_period {
                EtfMaPeriod::Off => f64::NAN,
                EtfMaPeriod::Days7 => bar.ma7,
                EtfMaPeriod::Days30 => bar.ma30,
            };
            if ma_v.is_finite() {
                let x = x_proj.index_to_x(b);
                let y =
                    value_to_y_band(ma_v, left_scale.min, left_scale.max, draw_top, draw_bottom);
                scratch.points_b.push(LogicalPoint::new(px(x), px(y)));
            } else {
                flush_line_segment(
                    &mut content,
                    &mut scratch.points_b,
                    &mut scratch.discs,
                    ma_col,
                );
            }
        }
        flush_line_segment(
            &mut content,
            &mut scratch.points_b,
            &mut scratch.discs,
            ma_col,
        );
    }

    if !scratch.discs.is_empty() {
        content.push_discs(scratch.discs.clone());
    }

    let left_ticks = scale_ticks(&left_scale, draw_top, draw_bottom, format_axis_tick);
    let left_axis = Some(YAxisGeometry {
        scale: left_scale,
        ticks: left_ticks,
        accent_color: palette.text_secondary,
    });

    let right_axis = right_scale.as_ref().map(|r_scale| YAxisGeometry {
        scale: r_scale.clone(),
        ticks: scale_ticks(r_scale, draw_top, draw_bottom, format_axis_tick),
        accent_color: cum_col,
    });

    let latest_right_badge = right_scale.as_ref().and_then(|r_scale| {
        input.proj.bars.last().and_then(|bar| {
            bar.cum_flow.is_finite().then(|| {
                let y = value_to_y_band(
                    bar.cum_flow,
                    r_scale.min,
                    r_scale.max,
                    draw_top,
                    draw_bottom,
                );
                (y, format_axis_tick(bar.cum_flow, r_scale.step), cum_col)
            })
        })
    });

    let x_ticks = compute_bar_x_ticks(&input.proj.bars, input.proj.granularity, &x_proj, visible);
    let rest_idx = visible.end.saturating_sub(1);
    let rest_hud = build_flow_hud(
        input.proj,
        rest_idx,
        input.show_cumulative,
        input.ma_period,
        false,
        theme,
        input.lang,
    );

    FlowBaseScene {
        content,
        left_axis,
        right_axis,
        x_ticks,
        latest_right_badge,
        rest_hud,
        proj: x_proj,
        visible,
        plot,
        bar_mode: input.bar_mode,
        show_cumulative: input.show_cumulative,
        ma_period: input.ma_period,
    }
}

pub struct FlowHoverInput<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub base: &'a FlowBaseScene,
    pub local_pos: Option<(f32, f32)>,
    pub pinned_bar: Option<usize>,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn evaluate_flow_hover(input: FlowHoverInput<'_>) -> Option<FlowHoverFrame> {
    evaluate_flow_hover_with_cached_breakdown(input, None)
}

pub fn evaluate_flow_hover_with_cached_breakdown(
    input: FlowHoverInput<'_>,
    cached_breakdown: Option<(usize, BarIssuerBreakdown)>,
) -> Option<FlowHoverFrame> {
    let len = input.proj.bars.len();
    let base = input.base;
    if len == 0 || base.visible.end <= base.visible.start {
        return None;
    }

    let (bar_index, local_y, is_pointer_hover) = match input.local_pos {
        Some((lx, ly)) if ly.is_finite() => {
            let idx = base.proj.x_to_index(lx, len)?;
            (idx, Some(ly), true)
        }
        _ => {
            let idx = input.pinned_bar.filter(|&i| i < len)?;
            (idx, None, false)
        }
    };

    let bar = &input.proj.bars[bar_index];
    let plot = base.plot;
    let draw_top = if plot.y.is_finite() { plot.y } else { 0.0 };
    let draw_bottom = if plot.height.is_finite() {
        (draw_top + plot.height).max(draw_top)
    } else {
        draw_top
    };
    let snapped_x = base.proj.index_to_x(bar_index);
    let theme = input.theme;
    let glow = theme.palette.glow;
    let left_scale = base.left_axis.as_ref().map(|a| &a.scale)?;
    let zero_y = value_to_y_band(0.0, left_scale.min, left_scale.max, draw_top, draw_bottom);
    let flow_y = value_to_y_band(
        bar.net_flow,
        left_scale.min,
        left_scale.max,
        draw_top,
        draw_bottom,
    );
    let crosshair_y = local_y.map_or(flow_y, |ly| clamp_f32(ly, draw_top, draw_bottom));

    let mut hover_content = ChartContent::new();
    let bar_w = (base.proj.step_px as f32 * 0.66).clamp(2.0, 18.0);
    if base.bar_mode == EtfBarMode::Net {
        if bar.has_any_present {
            let (top_y, bottom_y) = clamp_bar_span(flow_y, zero_y, bar.net_flow);
            let glow_col = if bar.net_flow == 0.0 {
                theme.palette.accent
            } else {
                theme.market_color(bar.net_flow > 0.0)
            };
            hover_content.push_active_glow(ActiveBarGlow {
                shape: ActiveBarGlowShape::SolidCandle {
                    x_center: snapped_x,
                    body_width: bar_w,
                    open_y: top_y,
                    close_y: bottom_y,
                    wick_width: 0.0,
                    wick_top: top_y,
                    wick_bottom: top_y,
                },
                color: glow_col,
                inner_sigma: 1.5,
                outer_sigma: 4.5,
                inner_alpha: 0.40,
                outer_alpha: 0.22,
            });
        }
    } else {
        let f = input.matrix.ticker_count();
        let present_sel = input.proj.bar_present_masks[bar_index] & input.proj.selected_mask;
        if f > 0 && present_sel != 0 {
            let row = input.proj.bar_ticker_slice(bar_index, f);
            let mut pos_acc = 0.0f64;
            let mut neg_acc = 0.0f64;
            let mut bits = present_sel;
            while bits != 0 {
                let ti = bits.trailing_zeros() as usize;
                let v = row[ti];
                if v > 0.0 {
                    pos_acc += v;
                } else if v < 0.0 {
                    neg_acc += v;
                }
                bits &= bits - 1;
            }
            let top_y = value_to_y_band(
                pos_acc,
                left_scale.min,
                left_scale.max,
                draw_top,
                draw_bottom,
            );
            let bottom_y = value_to_y_band(
                neg_acc,
                left_scale.min,
                left_scale.max,
                draw_top,
                draw_bottom,
            );
            hover_content.push_active_glow(ActiveBarGlow {
                shape: ActiveBarGlowShape::SolidCandle {
                    x_center: snapped_x,
                    body_width: bar_w,
                    open_y: top_y,
                    close_y: bottom_y,
                    wick_width: 0.0,
                    wick_top: top_y,
                    wick_bottom: top_y,
                },
                color: theme.palette.accent,
                inner_sigma: 1.5,
                outer_sigma: 4.5,
                inner_alpha: 0.35,
                outer_alpha: 0.18,
            });
        }
    }

    let mut beacons = Vec::with_capacity(3);
    if bar.has_any_present && bar.net_flow.is_finite() {
        let flow_col = flow_value_color(bar.net_flow, theme);
        beacons.push(
            DiscInstance::new(LogicalPoint::new(px(snapped_x), px(flow_y)), 2.8, flow_col)
                .with_glow(glow.beacon_width * 0.65, glow.beacon_alpha * 0.75),
        );
    }
    if let Some(right_axis) = &base.right_axis
        && bar.cum_flow.is_finite()
    {
        let cy = value_to_y_band(
            bar.cum_flow,
            right_axis.scale.min,
            right_axis.scale.max,
            draw_top,
            draw_bottom,
        );
        beacons.push(
            DiscInstance::new(
                LogicalPoint::new(px(snapped_x), px(cy)),
                3.5,
                right_axis.accent_color,
            )
            .with_glow(glow.beacon_width, glow.beacon_alpha),
        );
    }
    if input.proj.granularity == EtfGranularity::Daily && base.ma_period != EtfMaPeriod::Off {
        let ma_v = match base.ma_period {
            EtfMaPeriod::Off => f64::NAN,
            EtfMaPeriod::Days7 => bar.ma7,
            EtfMaPeriod::Days30 => bar.ma30,
        };
        if ma_v.is_finite() {
            let my = value_to_y_band(ma_v, left_scale.min, left_scale.max, draw_top, draw_bottom);
            beacons.push(
                DiscInstance::new(
                    LogicalPoint::new(px(snapped_x), px(my)),
                    3.0,
                    theme.series_color(1),
                )
                .with_glow(glow.beacon_width * 0.65, glow.beacon_alpha * 0.7),
            );
        }
    }
    if !beacons.is_empty() {
        hover_content.push_discs(beacons);
    }

    let left_pill = if is_pointer_hover {
        let l_val = y_to_value_band(
            crosshair_y,
            left_scale.min,
            left_scale.max,
            draw_top,
            draw_bottom,
        );
        Some((
            crosshair_y,
            format_signed_money(l_val),
            theme.palette.text_primary,
        ))
    } else if bar.has_any_present {
        Some((
            flow_y,
            format_signed_money(bar.net_flow),
            flow_value_color(bar.net_flow, theme),
        ))
    } else {
        Some((flow_y, SmolStr::new_static("--"), theme.palette.text_muted))
    };

    let right_pill = base.right_axis.as_ref().map(|right_axis| {
        if is_pointer_hover {
            let r_val = y_to_value_band(
                crosshair_y,
                right_axis.scale.min,
                right_axis.scale.max,
                draw_top,
                draw_bottom,
            );
            (
                crosshair_y,
                format_axis_tick(r_val, right_axis.scale.step),
                right_axis.accent_color,
            )
        } else {
            let cy = value_to_y_band(
                bar.cum_flow,
                right_axis.scale.min,
                right_axis.scale.max,
                draw_top,
                draw_bottom,
            );
            (
                cy,
                format_axis_tick(bar.cum_flow, right_axis.scale.step),
                right_axis.accent_color,
            )
        }
    });

    let x_label = format_bar_period_label(input.proj.granularity, bar.start_date, bar.end_date);
    let hud = build_flow_hud(
        input.proj,
        bar_index,
        base.show_cumulative,
        base.ma_period,
        true,
        theme,
        input.lang,
    );
    let breakdown = (is_pointer_hover && input.proj.selected_count > 1).then(|| {
        if let Some((cached_idx, cached)) = cached_breakdown
            && cached_idx == bar_index
        {
            cached
        } else {
            input.proj.bar_breakdown(bar_index, input.matrix)
        }
    });

    Some(FlowHoverFrame {
        bar_index,
        snapped_x,
        flow_y,
        crosshair_y,
        show_crosshair: is_pointer_hover,
        hover_content,
        left_pill,
        right_pill,
        x_pill: (snapped_x, x_label),
        hud,
        breakdown,
    })
}

pub fn evaluate_flow_hover_pills(
    base: &FlowBaseScene,
    local_y: f32,
    theme: &Theme,
) -> Option<(
    f32,
    Option<(f32, SmolStr, Color)>,
    Option<(f32, SmolStr, Color)>,
)> {
    if !local_y.is_finite() {
        return None;
    }
    let left_scale = base.left_axis.as_ref().map(|a| &a.scale)?;
    let plot = base.plot;
    let draw_top = if plot.y.is_finite() { plot.y } else { 0.0 };
    let draw_bottom = if plot.height.is_finite() {
        (draw_top + plot.height).max(draw_top)
    } else {
        draw_top
    };
    let crosshair_y = clamp_f32(local_y, draw_top, draw_bottom);
    let l_val = y_to_value_band(
        crosshair_y,
        left_scale.min,
        left_scale.max,
        draw_top,
        draw_bottom,
    );
    let left_pill = Some((
        crosshair_y,
        format_signed_money(l_val),
        theme.palette.text_primary,
    ));
    let right_pill = base.right_axis.as_ref().map(|right_axis| {
        let r_val = y_to_value_band(
            crosshair_y,
            right_axis.scale.min,
            right_axis.scale.max,
            draw_top,
            draw_bottom,
        );
        (
            crosshair_y,
            format_axis_tick(r_val, right_axis.scale.step),
            right_axis.accent_color,
        )
    });
    Some((crosshair_y, left_pill, right_pill))
}

pub fn evaluate_issuers_hover_pill(
    base: &IssuersBaseScene,
    local_y: f32,
) -> Option<(f32, (f32, SmolStr, Color))> {
    if !local_y.is_finite() {
        return None;
    }
    let plot = base.plot;
    let draw_top = if plot.y.is_finite() { plot.y } else { 0.0 };
    let draw_bottom = if plot.height.is_finite() {
        (draw_top + plot.height).max(draw_top)
    } else {
        draw_top
    };
    let crosshair_y = clamp_f32(local_y, draw_top, draw_bottom);
    let scale = &base.right_axis.scale;
    let hover_val = y_to_value_band(crosshair_y, scale.min, scale.max, draw_top, draw_bottom);
    Some((
        crosshair_y,
        (
            crosshair_y,
            format_axis_tick(hover_val, scale.step),
            base.right_axis.accent_color,
        ),
    ))
}

pub struct IssuersBaseSceneInput<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub day_start: usize,
    pub day_end: usize,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
}

pub fn build_issuers_base_scene(
    input: IssuersBaseSceneInput<'_>,
    scratch: &mut EtfSceneScratch,
) -> IssuersBaseScene {
    scratch.clear();
    let plot = make_plot_rect(input.canvas_w, input.canvas_h);
    let d = input.matrix.day_count();
    let day_start = input.day_start.min(d);
    let day_end = input.day_end.clamp(day_start, d);
    let day_count = day_end.saturating_sub(day_start);

    let vp = EtfViewport {
        visible_bars: day_count.max(1) as f64,
        right_offset: 0.0,
        custom_zoom: false,
    };
    let x_proj = vp.x_projection(day_count, plot.x, plot.width);

    if day_count == 0 || input.proj.top5[0].is_none() {
        return IssuersBaseScene {
            content: ChartContent::new(),
            right_axis: YAxisGeometry {
                scale: compute_nice_scale(0.0, 1.0, 5),
                ticks: Vec::new(),
                accent_color: input.theme.palette.text_secondary,
            },
            x_ticks: Vec::new(),
            latest_right_badge: None,
            rest_hud: HudSnapshot::default(),
            proj: x_proj,
            day_start,
            day_end,
            plot,
        };
    }

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for entry in input.proj.top5 {
        let Some(ti) = entry else {
            continue;
        };
        let slice = &input.matrix.ticker_cum_slice(usize::from(ti))[day_start..day_end];
        for &v in slice {
            if v.is_finite() {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
    }

    let right_scale = if min_v.is_finite() && max_v.is_finite() {
        compute_padded_scale(min_v, max_v, false, 5)
    } else {
        compute_nice_scale(0.0, 1.0, 5)
    };

    let draw_top = plot.y;
    let draw_bottom = plot.y + plot.height;
    let theme = input.theme;
    let palette = theme.palette;
    let glow = palette.glow;

    let mut content = ChartContent::new();
    for &tick_v in &right_scale.ticks {
        scratch.grid_ys.push(value_to_y_band(
            tick_v,
            right_scale.min,
            right_scale.max,
            draw_top,
            draw_bottom,
        ));
    }
    push_horizontal_grid(
        &mut content,
        plot,
        &scratch.grid_ys,
        palette.grid_line,
        true,
    );

    if right_scale.min <= 0.0 && right_scale.max >= 0.0 {
        let zero_y = value_to_y_band(0.0, right_scale.min, right_scale.max, draw_top, draw_bottom);
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(plot.x), px(zero_y)),
                LogicalPoint::new(px(plot.x + plot.width), px(zero_y)),
            ],
            px(1.0),
            palette.divider,
        ));
    }

    for (slot, entry) in input.proj.top5.iter().enumerate() {
        let Some(ti) = entry else {
            continue;
        };
        let col = theme.series_color(slot);
        let slice = &input.matrix.ticker_cum_slice(usize::from(*ti))[day_start..day_end];
        scratch.points_a.clear();
        for (rel_idx, &val) in slice.iter().enumerate() {
            if val.is_finite() {
                let x = x_proj.index_to_x(rel_idx);
                let y =
                    value_to_y_band(val, right_scale.min, right_scale.max, draw_top, draw_bottom);
                scratch.points_a.push(LogicalPoint::new(px(x), px(y)));
            }
        }
        if scratch.points_a.len() >= 2 {
            content.push_polyline(PolylineLayer::new(scratch.points_a.clone(), px(1.8), col));
        } else if scratch.points_a.len() == 1 {
            scratch.discs.push(
                DiscInstance::new(scratch.points_a[0], 3.0, col)
                    .with_glow(glow.beacon_width, glow.beacon_alpha),
            );
        }
    }
    if !scratch.discs.is_empty() {
        content.push_discs(scratch.discs.clone());
    }

    let right_ticks = scale_ticks(&right_scale, draw_top, draw_bottom, format_axis_tick);
    let accent_color = theme.series_color(0);
    let right_axis = YAxisGeometry {
        scale: right_scale.clone(),
        ticks: right_ticks,
        accent_color,
    };

    let latest_day = day_end - 1;
    let latest_right_badge = input.proj.top5[0].and_then(|ti| {
        let val = input.matrix.ticker_cum_slice(usize::from(ti))[latest_day];
        val.is_finite().then(|| {
            let y = value_to_y_band(val, right_scale.min, right_scale.max, draw_top, draw_bottom);
            (y, format_axis_tick(val, right_scale.step), accent_color)
        })
    });

    let x_ticks = compute_day_x_ticks(&input.matrix.dates[day_start..day_end], &x_proj);
    let rest_hud = build_issuers_hud(input.matrix, input.proj, latest_day, false, theme);

    IssuersBaseScene {
        content,
        right_axis,
        x_ticks,
        latest_right_badge,
        rest_hud,
        proj: x_proj,
        day_start,
        day_end,
        plot,
    }
}

pub struct IssuersHoverInput<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub base: &'a IssuersBaseScene,
    pub local_x: f32,
    pub local_y: f32,
    pub theme: &'a Theme,
}

pub fn evaluate_issuers_hover(input: IssuersHoverInput<'_>) -> Option<IssuersHoverFrame> {
    let base = input.base;
    let day_count = base.day_end.saturating_sub(base.day_start);
    if day_count == 0 || !input.local_y.is_finite() {
        return None;
    }
    let rel_idx = base.proj.x_to_index(input.local_x, day_count)?;
    let day_index = base.day_start + rel_idx;
    let snapped_x = base.proj.index_to_x(rel_idx);
    let plot = base.plot;
    let draw_top = if plot.y.is_finite() { plot.y } else { 0.0 };
    let draw_bottom = if plot.height.is_finite() {
        (draw_top + plot.height).max(draw_top)
    } else {
        draw_top
    };
    let crosshair_y = clamp_f32(input.local_y, draw_top, draw_bottom);
    let theme = input.theme;
    let glow = theme.palette.glow;
    let scale = &base.right_axis.scale;

    let mut hover_content = ChartContent::new();
    let mut beacons = Vec::with_capacity(5);
    for (slot, entry) in input.proj.top5.iter().enumerate() {
        let Some(ti) = entry else {
            continue;
        };
        let val = input.matrix.ticker_cum_slice(usize::from(*ti))[day_index];
        if val.is_finite() {
            let y = value_to_y_band(val, scale.min, scale.max, draw_top, draw_bottom);
            beacons.push(
                DiscInstance::new(
                    LogicalPoint::new(px(snapped_x), px(y)),
                    3.2,
                    theme.series_color(slot),
                )
                .with_glow(glow.beacon_width * 0.75, glow.beacon_alpha * 0.8),
            );
        }
    }
    if !beacons.is_empty() {
        hover_content.push_discs(beacons);
    }

    let hover_val = y_to_value_band(crosshair_y, scale.min, scale.max, draw_top, draw_bottom);
    let right_pill = (
        crosshair_y,
        format_axis_tick(hover_val, scale.step),
        base.right_axis.accent_color,
    );
    let x_pill = (snapped_x, format_header_date(input.matrix.dates[day_index]));
    let hud = build_issuers_hud(input.matrix, input.proj, day_index, true, theme);

    Some(IssuersHoverFrame {
        day_index,
        snapped_x,
        crosshair_y,
        hover_content,
        right_pill,
        x_pill,
        hud,
    })
}

fn build_flow_hud(
    proj: &EtfProjection,
    bar_idx: usize,
    show_cumulative: bool,
    ma_period: EtfMaPeriod,
    has_time: bool,
    theme: &Theme,
    lang: &LanguageState,
) -> HudSnapshot {
    let mut hud = HudSnapshot::default();
    let Some(bar) = proj.bars.get(bar_idx) else {
        return hud;
    };
    hud.has_time = has_time;
    if has_time {
        hud.time_label = format_bar_period_label(proj.granularity, bar.start_date, bar.end_date);
    }

    let net_label = lang.text("widget.crypto_etf.mode_net");
    let (net_val, net_col) = if bar.has_any_present {
        (
            format_signed_money(bar.net_flow),
            flow_value_color(bar.net_flow, theme),
        )
    } else {
        (SmolStr::new_static("--"), theme.palette.text_muted)
    };
    hud.push(HudToken {
        swatch: None,
        label: net_label,
        value: net_val,
        color: net_col,
    });

    if show_cumulative {
        let cum_col = theme.series_color(0);
        hud.push(HudToken {
            swatch: Some(cum_col),
            label: lang.text("widget.crypto_etf.col_cumulative"),
            value: format_signed_money(bar.cum_flow),
            color: theme.palette.text_primary,
        });
    }

    if proj.granularity == EtfGranularity::Daily && ma_period != EtfMaPeriod::Off {
        let ma_val = match ma_period {
            EtfMaPeriod::Off => f64::NAN,
            EtfMaPeriod::Days7 => bar.ma7,
            EtfMaPeriod::Days30 => bar.ma30,
        };
        if ma_val.is_finite() {
            let ma_col = theme.series_color(1);
            hud.push(HudToken {
                swatch: Some(ma_col),
                label: ma_period.localized_label(lang),
                value: format_signed_money(ma_val),
                color: theme.palette.text_primary,
            });
        }
    }

    hud
}

fn build_issuers_hud(
    matrix: &EtfAssetMatrix,
    proj: &EtfProjection,
    day_index: usize,
    has_time: bool,
    theme: &Theme,
) -> HudSnapshot {
    let mut hud = HudSnapshot::default();
    let Some(&date) = matrix.dates.get(day_index) else {
        return hud;
    };
    hud.has_time = has_time;
    if has_time {
        hud.time_label = format_header_date(date);
    }
    for (slot, entry) in proj.top5.iter().enumerate() {
        let Some(ti) = entry else {
            continue;
        };
        let t_idx = usize::from(*ti);
        let ticker = matrix.tickers[t_idx].clone();
        let val = matrix.ticker_cum_slice(t_idx)[day_index];
        let col = theme.series_color(slot);
        hud.push(HudToken {
            swatch: Some(col),
            label: ticker,
            value: format_signed_money(val),
            color: flow_value_color(val, theme),
        });
    }
    hud
}

fn clamp_bar_span(val_y: f32, zero_y: f32, flow: f64) -> (f32, f32) {
    if (val_y - zero_y).abs() < 1.5 {
        if flow > 0.0 {
            (zero_y - 1.5, zero_y)
        } else if flow < 0.0 {
            (zero_y, zero_y + 1.5)
        } else {
            (zero_y - 0.75, zero_y + 0.75)
        }
    } else {
        (val_y.min(zero_y), val_y.max(zero_y))
    }
}

fn flush_line_segment(
    content: &mut ChartContent,
    pts: &mut Vec<LogicalPoint>,
    discs: &mut Vec<DiscInstance>,
    color: Color,
) {
    if pts.len() >= 2 {
        content.push_polyline(PolylineLayer::new(pts.clone(), px(1.6), color));
    } else if pts.len() == 1 {
        discs.push(DiscInstance::new(pts[0], 2.0, color));
    }
    pts.clear();
}

fn compute_bar_x_ticks(
    bars: &[crate::analytics::ResampledBar],
    granularity: EtfGranularity,
    proj: &EtfXProjection,
    visible: VisibleRange,
) -> Vec<XTick> {
    if bars.is_empty()
        || visible.end <= visible.start
        || !proj.plot_width.is_finite()
        || proj.plot_width <= 1.0
    {
        return Vec::new();
    }
    let start = visible.start.min(bars.len());
    let end = visible.end.clamp(start, bars.len());
    if end <= start {
        return Vec::new();
    }

    let left_edge = proj.plot_left as f32 - 0.5;
    let right_edge = (proj.plot_left + proj.plot_width) as f32 + 0.5;

    let mut first_in = None;
    let mut last_in = None;
    for i in start..end {
        let x = proj.index_to_x(i);
        if x >= left_edge && x <= right_edge {
            if first_in.is_none() {
                first_in = Some(i);
            }
            last_in = Some(i);
        }
    }
    let (Some(first_idx), Some(last_idx)) = (first_in, last_in) else {
        return Vec::new();
    };
    let in_count = last_idx - first_idx + 1;
    let min_gap_px = 84.0f32;
    let max_labels = ((proj.plot_width as f32 / min_gap_px).floor() as usize).clamp(1, 12);

    let mut out = Vec::with_capacity(max_labels);
    let mut prev_x = f32::NEG_INFINITY;
    let mut prev_idx = None;
    let mut prev_year: Option<i32> = None;

    let push_tick = |idx: usize,
                     x: f32,
                     out: &mut Vec<XTick>,
                     prev_x: &mut f32,
                     prev_year: &mut Option<i32>| {
        if x - *prev_x < min_gap_px {
            return;
        }
        *prev_x = x;
        let date = bars[idx].end_date;
        let label = match granularity {
            EtfGranularity::Monthly => format_month_date(date),
            EtfGranularity::Daily | EtfGranularity::Weekly => {
                if prev_year.is_some_and(|y| y != date.year()) {
                    format_header_date(date)
                } else {
                    format_short_date(date)
                }
            }
        };
        *prev_year = Some(date.year());
        out.push(XTick { x, label });
    };

    if in_count <= max_labels {
        for idx in first_idx..=last_idx {
            let x = proj.index_to_x(idx);
            push_tick(idx, x, &mut out, &mut prev_x, &mut prev_year);
        }
    } else if max_labels == 1 {
        let x = proj.index_to_x(first_idx);
        push_tick(first_idx, x, &mut out, &mut prev_x, &mut prev_year);
    } else {
        for slot in 0..max_labels {
            let idx = first_idx + (slot * (in_count - 1)) / (max_labels - 1);
            if prev_idx == Some(idx) {
                continue;
            }
            prev_idx = Some(idx);
            let x = proj.index_to_x(idx);
            push_tick(idx, x, &mut out, &mut prev_x, &mut prev_year);
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

fn compute_day_x_ticks(dates: &[Date], proj: &EtfXProjection) -> Vec<XTick> {
    let count = dates.len();
    if count == 0 || !proj.plot_width.is_finite() || proj.plot_width <= 1.0 {
        return Vec::new();
    }
    let min_gap_px = 84.0f32;
    let max_labels = ((proj.plot_width as f32 / min_gap_px).floor() as usize).clamp(1, 12);
    let mut out = Vec::with_capacity(max_labels);
    let mut prev_x = f32::NEG_INFINITY;
    let mut prev_idx = None;
    let mut prev_year: Option<i32> = None;

    if count <= max_labels {
        for (idx, &date) in dates.iter().enumerate() {
            let x = proj.index_to_x(idx);
            if x - prev_x < min_gap_px {
                continue;
            }
            prev_x = x;
            let label = if prev_year.is_some_and(|y| y != date.year()) {
                format_header_date(date)
            } else {
                format_short_date(date)
            };
            prev_year = Some(date.year());
            out.push(XTick { x, label });
        }
    } else if max_labels == 1 {
        let date = dates[0];
        out.push(XTick {
            x: proj.index_to_x(0),
            label: format_short_date(date),
        });
    } else {
        for slot in 0..max_labels {
            let idx = (slot * (count - 1)) / (max_labels - 1);
            if prev_idx == Some(idx) {
                continue;
            }
            prev_idx = Some(idx);
            let x = proj.index_to_x(idx);
            if x - prev_x < min_gap_px {
                continue;
            }
            prev_x = x;
            let date = dates[idx];
            let label = if prev_year.is_some_and(|y| y != date.year()) {
                format_header_date(date)
            } else {
                format_short_date(date)
            };
            prev_year = Some(date.year());
            out.push(XTick { x, label });
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

pub fn format_money_compact(millions: f64) -> SmolStr {
    format_money(millions)
}
