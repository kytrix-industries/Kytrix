use std::f32::consts::PI;

use smol_str::{SmolStr, format_smolstr};

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    chart::{ChartContent, DiscInstance, PolylineLayer},
    color::Color,
    kit::context::{UiContext, col_g, ls},
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::LayoutStyle,
    theme::{TextRole, Theme},
    tree::NodeId,
};

pub const DEFAULT_BAND_THRESHOLDS: [u8; 4] = [20, 40, 60, 80];

const MIN_GAUGE_WIDTH: f32 = 96.0;
const MIN_GAUGE_HEIGHT: f32 = 72.0;
const BAND_GAP_RAD: f32 = 0.0225;
const NEEDLE_ANIM_DURATION_S: f64 = 0.28;

fn sanitize_score(score: f32) -> f32 {
    if score.is_finite() {
        score.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

fn sanitize_yesterday(score: Option<f32>) -> Option<f32> {
    score.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 100.0))
}

fn sanitize_thresholds(raw: [u8; 4]) -> [u8; 4] {
    let t0 = raw[0].min(100);
    let t1 = raw[1].clamp(t0, 100);
    let t2 = raw[2].clamp(t1, 100);
    let t3 = raw[3].clamp(t2, 100);
    [t0, t1, t2, t3]
}

fn sanitize_dim(v: LogicalPx) -> LogicalPx {
    if v.value().is_finite() {
        px(v.value().max(0.0))
    } else {
        px(0.0)
    }
}

fn opt_f32_changed(a: Option<f32>, b: Option<f32>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => (x - y).abs() > 1e-4,
        (None, None) => false,
        _ => true,
    }
}

pub fn band_index_for_score(score: f32, thresholds: [u8; 4]) -> usize {
    let s = sanitize_score(score);
    let [t0, t1, t2, t3] = sanitize_thresholds(thresholds);
    if s < f32::from(t0) {
        0
    } else if s < f32::from(t1) {
        1
    } else if s < f32::from(t2) {
        2
    } else if s < f32::from(t3) {
        3
    } else {
        4
    }
}

fn score_to_angle_rad(score: f32) -> f32 {
    PI * (sanitize_score(score) / 100.0)
}

fn rounded_score_u8(score: f32) -> u8 {
    sanitize_score(score).round().clamp(0.0, 100.0) as u8
}

const fn score_digits(v: u8) -> u8 {
    if v >= 100 {
        3
    } else if v >= 10 {
        2
    } else {
        1
    }
}

#[derive(Clone, Copy, Debug)]
struct GaugeGeom {
    cx: f32,
    cy: f32,
    inner_r: f32,
    mid_r: f32,
    thick: f32,
    cap_r: f32,
    dot_r: f32,
    needle_half: f32,
}

fn compute_geom(width: LogicalPx, height: LogicalPx) -> Option<GaugeGeom> {
    let (w, h) = (width.value(), height.value());
    if !(w.is_finite() && h.is_finite() && w >= MIN_GAUGE_WIDTH && h >= MIN_GAUGE_HEIGHT) {
        return None;
    }
    let (cx, cy) = (w * 0.5, h * 0.84);
    let outer_r = (w * 0.43).min(h * 0.72).max(24.0);
    let thick = (outer_r * 0.145).clamp(5.5, 10.5);
    let inner_r = (outer_r - thick).max(8.0);
    let mid_r = outer_r - thick * 0.5;
    let cap_r = thick * 0.5;
    let dot_r = (thick * 0.55).clamp(3.2, 6.2);
    let needle_half = outer_r + dot_r + 16.0;
    Some(GaugeGeom {
        cx,
        cy,
        inner_r,
        mid_r,
        thick,
        cap_r,
        dot_r,
        needle_half,
    })
}

fn host_layout(width: LogicalPx, height: LogicalPx) -> LayoutStyle {
    ls().column()
        .relative()
        .size(width, height)
        .align_center()
        .justify_end()
        .overflow_hidden()
}

fn readout_layout(height: LogicalPx) -> LayoutStyle {
    let pad_bottom = (height.value() * 0.08).clamp(4.0, 12.0);
    col_g(2.0)
        .align_center()
        .padding(LogicalEdges::new(px(0.0), px(4.0), px(pad_bottom), px(4.0)))
}

fn arc_layout(width: LogicalPx, height: LogicalPx) -> LayoutStyle {
    let base = ls().absolute().inset_all(px(0.0)).size(width, height);
    if compute_geom(width, height).is_some() {
        base
    } else {
        base.display_none()
    }
}

fn needle_layout(width: LogicalPx, height: LogicalPx) -> LayoutStyle {
    match compute_geom(width, height) {
        Some(g) => ls()
            .absolute()
            .inset_xy(px(g.cx - g.needle_half), px(g.cy - g.needle_half))
            .size(px(g.needle_half * 2.0), px(g.needle_half * 2.0)),
        None => ls()
            .absolute()
            .inset_all(px(0.0))
            .size(px(0.0), px(0.0))
            .display_none(),
    }
}

fn build_arc_chart(
    width: LogicalPx,
    height: LogicalPx,
    thresholds: [u8; 4],
    active_band: usize,
    yesterday_score: Option<f32>,
    band_colors: [Color; 5],
    theme: &Theme,
) -> ChartContent {
    let mut content = ChartContent::new();
    let Some(g) = compute_geom(width, height) else {
        return content;
    };
    let p = &theme.palette;

    let groove_col = p.control.with_opacity(0.65);
    let groove_w = g.thick + 2.5;
    let groove_pts: Vec<LogicalPoint> = (0..=48)
        .map(|s| {
            let a = PI + PI * (s as f32 / 48.0);
            let (sa, ca) = a.sin_cos();
            LogicalPoint::new(px(g.cx + g.mid_r * ca), px(g.cy + g.mid_r * sa))
        })
        .collect();
    content.push_polyline(PolylineLayer::new(groove_pts, px(groove_w), groove_col));
    content.push_discs(vec![
        DiscInstance::new(
            LogicalPoint::new(px(g.cx - g.mid_r), px(g.cy)),
            groove_w * 0.5,
            groove_col,
        ),
        DiscInstance::new(
            LogicalPoint::new(px(g.cx + g.mid_r), px(g.cy)),
            groove_w * 0.5,
            groove_col,
        ),
    ]);

    let [t0, t1, t2, t3] = sanitize_thresholds(thresholds);
    let spans = [(0, t0), (t0, t1), (t1, t2), (t2, t3), (t3, 100)];
    let mut first_cap: Option<(f32, Color)> = None;
    let mut last_cap: Option<(f32, Color)> = None;

    for (i, &(b0, b1)) in spans.iter().enumerate() {
        if b1 <= b0 {
            continue;
        }
        let raw_a0 = PI + PI * (f32::from(b0) / 100.0);
        let raw_a1 = PI + PI * (f32::from(b1) / 100.0);
        let span_rad = raw_a1 - raw_a0;
        let inset = BAND_GAP_RAD.min(span_rad * 0.39);
        let (a0, a1) = (raw_a0 + inset, raw_a1 - inset);
        let pts_count = (((a1 - a0) / PI) * 48.0).round().clamp(12.0, 36.0) as usize;
        let pts: Vec<LogicalPoint> = (0..pts_count)
            .map(|s| {
                let a = a0 + (a1 - a0) * (s as f32 / (pts_count - 1) as f32);
                let (sa, ca) = a.sin_cos();
                LogicalPoint::new(px(g.cx + g.mid_r * ca), px(g.cy + g.mid_r * sa))
            })
            .collect();
        let is_active = i == active_band;
        let col = if is_active {
            band_colors[i]
        } else {
            band_colors[i].with_opacity(0.62)
        };
        first_cap.get_or_insert((a0, col));
        last_cap = Some((a1, col));
        let mut line = PolylineLayer::new(pts, px(g.thick), col);
        if is_active {
            line = line.with_glow(p.glow.line_width * 0.85, p.glow.line_alpha * 0.55);
        }
        content.push_polyline(line);
    }

    let caps: Vec<DiscInstance> = [first_cap, last_cap]
        .into_iter()
        .flatten()
        .map(|(a, col)| {
            let (sa, ca) = a.sin_cos();
            DiscInstance::new(
                LogicalPoint::new(px(g.cx + g.mid_r * ca), px(g.cy + g.mid_r * sa)),
                g.cap_r,
                col,
            )
        })
        .collect();
    content.push_discs(caps);

    let tick_col = p.text_dim.with_opacity(0.65);
    let tick_r0 = (g.inner_r - 5.5).max(2.0);
    let tick_r1 = (g.inner_r - 2.0).max(3.0);
    let mut prev_tick: Option<u8> = None;
    for t in [0, t0, t1, t2, t3, 100] {
        if prev_tick == Some(t) {
            continue;
        }
        prev_tick = Some(t);
        let a = PI + PI * (f32::from(t) / 100.0);
        let (sa, ca) = a.sin_cos();
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(g.cx + tick_r0 * ca), px(g.cy + tick_r0 * sa)),
                LogicalPoint::new(px(g.cx + tick_r1 * ca), px(g.cy + tick_r1 * sa)),
            ],
            px(1.0),
            tick_col,
        ));
    }

    if let Some(y) = sanitize_yesterday(yesterday_score) {
        let ya = PI + PI * (y / 100.0);
        let (sa, ca) = ya.sin_cos();
        let y_r0 = (g.inner_r - 6.0).max(4.0);
        let y_r1 = (g.inner_r - 1.5).max(5.0);
        let p0 = LogicalPoint::new(px(g.cx + y_r0 * ca), px(g.cy + y_r0 * sa));
        let p1 = LogicalPoint::new(px(g.cx + y_r1 * ca), px(g.cy + y_r1 * sa));
        content.push_polyline(PolylineLayer::new(vec![p0, p1], px(1.5), p.text_secondary));
        content.push_discs(vec![DiscInstance::new(p1, 1.8, p.text_secondary)]);
    }

    content
}

fn build_needle_chart(width: LogicalPx, height: LogicalPx, theme: &Theme) -> ChartContent {
    let mut content = ChartContent::new();
    let Some(g) = compute_geom(width, height) else {
        return content;
    };
    let p = &theme.palette;
    let dot_pt = LogicalPoint::new(px(g.needle_half - g.mid_r), px(g.needle_half));
    let tip_outer = LogicalPoint::new(
        px(g.needle_half - (g.mid_r + g.thick * 0.52)),
        px(g.needle_half),
    );
    let tip_inner = LogicalPoint::new(
        px(g.needle_half - (g.mid_r - g.thick * 0.65)),
        px(g.needle_half),
    );
    content.push_polyline(PolylineLayer::new(
        vec![tip_outer, tip_inner],
        px(1.8),
        p.text_primary,
    ));
    content.push_discs(vec![
        DiscInstance::new(dot_pt, g.dot_r, p.text_primary)
            .with_glow(p.glow.beacon_width, p.glow.beacon_alpha),
        DiscInstance::new(dot_pt, g.dot_r * 0.45, p.chart_contrast_ink),
    ]);
    content
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GaugePaletteSnapshot {
    sentiment_scale: [Color; 5],
    control: Color,
    text_primary: Color,
    text_secondary: Color,
    text_dim: Color,
    chart_contrast_ink: Color,
    beacon_width: f32,
    beacon_alpha: f32,
    line_width: f32,
    line_alpha: f32,
}

impl GaugePaletteSnapshot {
    fn from_theme(theme: &Theme, custom_band_colors: Option<[Color; 5]>) -> Self {
        let p = &theme.palette;
        Self {
            sentiment_scale: custom_band_colors.unwrap_or(p.sentiment_scale),
            control: p.control,
            text_primary: p.text_primary,
            text_secondary: p.text_secondary,
            text_dim: p.text_dim,
            chart_contrast_ink: p.chart_contrast_ink,
            beacon_width: p.glow.beacon_width,
            beacon_alpha: p.glow.beacon_alpha,
            line_width: p.glow.line_width,
            line_alpha: p.glow.line_alpha,
        }
    }

    fn arc_differs(&self, other: &Self) -> bool {
        self.sentiment_scale != other.sentiment_scale
            || self.control != other.control
            || self.text_secondary != other.text_secondary
            || self.text_dim != other.text_dim
            || (self.line_width - other.line_width).abs() > 1e-4
            || (self.line_alpha - other.line_alpha).abs() > 1e-4
    }

    fn needle_differs(&self, other: &Self) -> bool {
        self.text_primary != other.text_primary
            || self.chart_contrast_ink != other.chart_contrast_ink
            || (self.beacon_width - other.beacon_width).abs() > 1e-4
            || (self.beacon_alpha - other.beacon_alpha).abs() > 1e-4
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArcGaugeState {
    pub score: f32,
    pub label: SmolStr,
    pub yesterday_score: Option<f32>,
    pub band_thresholds: [u8; 4],
}

impl ArcGaugeState {
    pub fn new(score: f32, label: impl Into<SmolStr>) -> Self {
        Self {
            score: sanitize_score(score),
            label: label.into(),
            yesterday_score: None,
            band_thresholds: DEFAULT_BAND_THRESHOLDS,
        }
    }

    pub const fn yesterday_score(mut self, yesterday_score: Option<f32>) -> Self {
        self.yesterday_score = yesterday_score;
        self
    }

    pub const fn band_thresholds(mut self, band_thresholds: [u8; 4]) -> Self {
        self.band_thresholds = band_thresholds;
        self
    }

    fn sanitized(self) -> Self {
        Self {
            score: sanitize_score(self.score),
            label: self.label,
            yesterday_score: sanitize_yesterday(self.yesterday_score),
            band_thresholds: sanitize_thresholds(self.band_thresholds),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ArcGaugeHandle {
    root: NodeId,
    arc_node: NodeId,
    needle_node: NodeId,
    readout_node: NodeId,
    score_node: NodeId,
    label_node: NodeId,
    width: LogicalPx,
    height: LogicalPx,
    state: ArcGaugeState,
    custom_band_colors: Option<[Color; 5]>,
    palette: GaugePaletteSnapshot,
}

impl ArcGaugeHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn arc_node(&self) -> NodeId {
        self.arc_node
    }

    pub const fn needle_node(&self) -> NodeId {
        self.needle_node
    }

    pub const fn score_node(&self) -> NodeId {
        self.score_node
    }

    pub const fn label_node(&self) -> NodeId {
        self.label_node
    }

    pub const fn state(&self) -> &ArcGaugeState {
        &self.state
    }

    pub const fn width(&self) -> LogicalPx {
        self.width
    }

    pub const fn height(&self) -> LogicalPx {
        self.height
    }

    pub fn set_state(&mut self, window: &mut Window, state: ArcGaugeState, theme: &Theme) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let next = state.sanitized();
        let pal = GaugePaletteSnapshot::from_theme(theme, self.custom_band_colors);
        let score_changed = (self.state.score - next.score).abs() > 1e-4;
        let label_changed = self.state.label != next.label;
        let yesterday_changed = opt_f32_changed(self.state.yesterday_score, next.yesterday_score);
        let thresholds_changed = self.state.band_thresholds != next.band_thresholds;
        let arc_pal_changed = self.palette.arc_differs(&pal);
        let needle_pal_changed = self.palette.needle_differs(&pal);
        let text_pal_changed = self.palette.text_primary != pal.text_primary;
        let scale_changed = self.palette.sentiment_scale != pal.sentiment_scale;

        if !score_changed
            && !label_changed
            && !yesterday_changed
            && !thresholds_changed
            && !arc_pal_changed
            && !needle_pal_changed
            && !text_pal_changed
        {
            return false;
        }

        let prev_band = band_index_for_score(self.state.score, self.state.band_thresholds);
        let next_band = band_index_for_score(next.score, next.band_thresholds);

        if (prev_band != next_band || yesterday_changed || thresholds_changed || arc_pal_changed)
            && window.is_alive(self.arc_node)
        {
            let mut arc_chart = build_arc_chart(
                self.width,
                self.height,
                next.band_thresholds,
                next_band,
                next.yesterday_score,
                pal.sentiment_scale,
                theme,
            );
            arc_chart.version = window
                .chart_content(self.arc_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_chart(self.arc_node, arc_chart);
        }

        if needle_pal_changed && window.is_alive(self.needle_node) {
            let mut needle_chart = build_needle_chart(self.width, self.height, theme);
            needle_chart.version = window
                .chart_content(self.needle_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_chart(self.needle_node, needle_chart);
        }

        if score_changed {
            let target_rad = score_to_angle_rad(next.score);
            let reduce = window.reduce_motion() || theme.config.reduce_motion;
            if reduce {
                window.set_motion_scalar(self.needle_node, PropertyKind::Rotate, target_rad);
            } else {
                let from_rad = window.node_motion(self.needle_node).rotate_rad;
                if (from_rad - target_rad).abs() > 1e-5 {
                    window.animate_scalar(
                        Some(self.needle_node),
                        PropertyKind::Rotate,
                        from_rad,
                        target_rad,
                        TransitionCurve::Timed {
                            duration_s: NEEDLE_ANIM_DURATION_S,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                } else {
                    window.set_motion_scalar(self.needle_node, PropertyKind::Rotate, target_rad);
                }
            }
            let prev_u8 = rounded_score_u8(self.state.score);
            let next_u8 = rounded_score_u8(next.score);
            if prev_u8 != next_u8 {
                let text = format_smolstr!("{next_u8}");
                if score_digits(prev_u8) == score_digits(next_u8) {
                    let _ = window.set_text_paint_only(self.score_node, text);
                } else {
                    let _ = window.set_text(self.score_node, text);
                }
            }
        }

        if text_pal_changed {
            window.set_text_color(self.score_node, pal.text_primary);
        }

        if label_changed {
            let _ = window.set_text(self.label_node, next.label.clone());
        }

        if prev_band != next_band || scale_changed {
            window.set_text_color(self.label_node, pal.sentiment_scale[next_band]);
        }

        self.state = next;
        self.palette = pal;
        true
    }

    pub fn set_size(
        &mut self,
        window: &mut Window,
        width: LogicalPx,
        height: LogicalPx,
        theme: &Theme,
    ) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let next_w = sanitize_dim(width);
        let next_h = sanitize_dim(height);
        let pal = GaugePaletteSnapshot::from_theme(theme, self.custom_band_colors);
        let size_changed = (self.width.value() - next_w.value()).abs() > 1e-3
            || (self.height.value() - next_h.value()).abs() > 1e-3;

        if !size_changed && self.palette == pal {
            return false;
        }

        self.width = next_w;
        self.height = next_h;

        if size_changed {
            let _ = window.set_layout_style(self.root, host_layout(next_w, next_h));
            if window.is_alive(self.arc_node) {
                let _ = window.set_layout_style(self.arc_node, arc_layout(next_w, next_h));
            }
            if window.is_alive(self.needle_node) {
                let _ = window.set_layout_style(self.needle_node, needle_layout(next_w, next_h));
            }
            let _ = window.set_layout_style(self.readout_node, readout_layout(next_h));
        }

        if (size_changed || self.palette.arc_differs(&pal)) && window.is_alive(self.arc_node) {
            let band_idx = band_index_for_score(self.state.score, self.state.band_thresholds);
            let mut arc_chart = build_arc_chart(
                next_w,
                next_h,
                self.state.band_thresholds,
                band_idx,
                self.state.yesterday_score,
                pal.sentiment_scale,
                theme,
            );
            arc_chart.version = window
                .chart_content(self.arc_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_chart(self.arc_node, arc_chart);
        }

        if (size_changed || self.palette.needle_differs(&pal)) && window.is_alive(self.needle_node)
        {
            let mut needle_chart = build_needle_chart(next_w, next_h, theme);
            needle_chart.version = window
                .chart_content(self.needle_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_chart(self.needle_node, needle_chart);
        }

        if self.palette.text_primary != pal.text_primary {
            window.set_text_color(self.score_node, pal.text_primary);
        }

        if self.palette.sentiment_scale != pal.sentiment_scale {
            let band_idx = band_index_for_score(self.state.score, self.state.band_thresholds);
            window.set_text_color(self.label_node, pal.sentiment_scale[band_idx]);
        }

        self.palette = pal;
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArcGauge {
    pub score: f32,
    pub label: SmolStr,
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub yesterday_score: Option<f32>,
    pub band_thresholds: [u8; 4],
    pub band_colors: Option<[Color; 5]>,
}

impl ArcGauge {
    pub fn new(score: f32, label: impl Into<SmolStr>, width: LogicalPx, height: LogicalPx) -> Self {
        Self {
            score: sanitize_score(score),
            label: label.into(),
            width: sanitize_dim(width),
            height: sanitize_dim(height),
            yesterday_score: None,
            band_thresholds: DEFAULT_BAND_THRESHOLDS,
            band_colors: None,
        }
    }

    pub fn from_state(state: ArcGaugeState, width: LogicalPx, height: LogicalPx) -> Self {
        let s = state.sanitized();
        Self {
            score: s.score,
            label: s.label,
            width: sanitize_dim(width),
            height: sanitize_dim(height),
            yesterday_score: s.yesterday_score,
            band_thresholds: s.band_thresholds,
            band_colors: None,
        }
    }

    pub const fn yesterday_score(mut self, yesterday_score: Option<f32>) -> Self {
        self.yesterday_score = yesterday_score;
        self
    }

    pub const fn band_thresholds(mut self, band_thresholds: [u8; 4]) -> Self {
        self.band_thresholds = band_thresholds;
        self
    }

    pub const fn band_colors(mut self, band_colors: [Color; 5]) -> Self {
        self.band_colors = Some(band_colors);
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> ArcGaugeHandle {
        let width = sanitize_dim(self.width);
        let height = sanitize_dim(self.height);
        let state = ArcGaugeState {
            score: self.score,
            label: self.label.clone(),
            yesterday_score: self.yesterday_score,
            band_thresholds: self.band_thresholds,
        }
        .sanitized();
        let palette = GaugePaletteSnapshot::from_theme(&ctx.theme, self.band_colors);
        let band_idx = band_index_for_score(state.score, state.band_thresholds);

        let host = ctx.mount_box_plain(parent, host_layout(width, height));

        let arc_chart = build_arc_chart(
            width,
            height,
            state.band_thresholds,
            band_idx,
            state.yesterday_score,
            palette.sentiment_scale,
            &ctx.theme,
        );
        let arc_node = ctx.mount_chart(host, arc_chart, arc_layout(width, height));
        ctx.set_pointer_transparent(arc_node);
        ctx.set_a11y_hidden(arc_node, true);

        let needle_chart = build_needle_chart(width, height, &ctx.theme);
        let needle_node = ctx.mount_chart(host, needle_chart, needle_layout(width, height));
        ctx.set_pointer_transparent(needle_node);
        ctx.set_a11y_hidden(needle_node, true);
        ctx.window.set_motion_scalar(
            needle_node,
            PropertyKind::Rotate,
            score_to_angle_rad(state.score),
        );

        let readout_node = ctx.mount_box_plain(host, readout_layout(height));
        let score_node = ctx.text(
            readout_node,
            format_smolstr!("{}", rounded_score_u8(state.score)),
            TextRole::DisplayKpi,
            ctx.theme.palette.text_primary,
        );
        let label_node = ctx.text(
            readout_node,
            state.label.clone(),
            TextRole::ControlLabel,
            palette.sentiment_scale[band_idx],
        );

        ArcGaugeHandle {
            root: host,
            arc_node,
            needle_node,
            readout_node,
            score_node,
            label_node,
            width,
            height,
            state,
            custom_band_colors: self.band_colors,
            palette,
        }
    }
}
