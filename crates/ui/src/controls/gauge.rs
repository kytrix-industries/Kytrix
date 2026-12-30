use std::f32::consts::PI;

use smol_str::{SmolStr, format_smolstr};

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    canvas::{ArcLayer, CanvasContent, DiscInstance, PolylineLayer},
    color::Color,
    context::UiContext,
    internal::layout_helpers::{col_g, ls},
    math::{LogicalEdges, LogicalPoint, LogicalPx, clamp_f32, clamp_f64, px},
    style::LayoutStyle,
    text::shaper::{TextAlign, TextOverflow, TextWrap, same_tabular_width_shape},
    theme::{TextRole, Theme},
    tree::NodeId,
};

pub const DEFAULT_GAUGE_WIDTH: f32 = 160.0;
pub const DEFAULT_GAUGE_HEIGHT: f32 = 100.0;
pub const MIN_GAUGE_WIDTH: f32 = 96.0;
pub const MIN_GAUGE_HEIGHT: f32 = 72.0;

const BAND_GAP_RAD: f32 = 0.0225;
const NEEDLE_ANIM_DURATION_S: f64 = 0.28;
const DEFAULT_BAND_FRACTIONS: [f64; 5] = [0.2, 0.4, 0.6, 0.8, 1.0];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GaugeBand {
    pub up_to: f32,
    pub color: Color,
}

impl GaugeBand {
    pub const fn new(up_to: f32, color: Color) -> Self {
        Self { up_to, color }
    }
}

pub fn default_gauge_bands(theme: &Theme) -> Vec<GaugeBand> {
    default_gauge_bands_for_range(0.0, 100.0, theme)
}

fn default_gauge_bands_for_range(min: f32, max: f32, theme: &Theme) -> Vec<GaugeBand> {
    let (lo, hi) = sanitize_range(min, max);
    let lo64 = f64::from(lo);
    let span64 = f64::from(hi) - lo64;
    DEFAULT_BAND_FRACTIONS
        .into_iter()
        .zip(theme.palette.sentiment_scale)
        .map(|(frac, color)| {
            let up_to = if frac >= 1.0 {
                hi
            } else {
                clamp_f32((lo64 + span64 * frac) as f32, lo, hi)
            };
            GaugeBand { up_to, color }
        })
        .collect()
}

fn sanitize_range(min: f32, max: f32) -> (f32, f32) {
    if !(min.is_finite() && max.is_finite()) {
        return (0.0, 100.0);
    }
    if min <= max { (min, max) } else { (max, min) }
}

fn sanitize_value(value: f32, lo: f32, hi: f32) -> f32 {
    if value.is_finite() {
        clamp_f32(value, lo, hi)
    } else {
        lo
    }
}

fn sanitize_reference(reference: Option<f32>, lo: f32, hi: f32) -> Option<f32> {
    reference
        .filter(|v| v.is_finite())
        .map(|v| clamp_f32(v, lo, hi))
}

fn sanitize_bands(bands: &[GaugeBand], lo: f32, hi: f32) -> Vec<GaugeBand> {
    let mut prev = lo;
    let mut out = Vec::with_capacity(bands.len());
    for band in bands {
        let raw = if band.up_to.is_finite() {
            band.up_to
        } else {
            hi
        };
        let clamped = clamp_f32(raw, prev, hi);
        prev = clamped;
        out.push(GaugeBand {
            up_to: clamped,
            color: band.color,
        });
    }
    out
}

fn resolve_bands(
    min: f32,
    max: f32,
    custom: Option<&[GaugeBand]>,
    theme: &Theme,
) -> Vec<GaugeBand> {
    let (lo, hi) = sanitize_range(min, max);
    match custom {
        Some(bands) if !bands.is_empty() => sanitize_bands(bands, lo, hi),
        _ => default_gauge_bands_for_range(lo, hi, theme),
    }
}

fn normalize_value(value: f32, lo: f32, hi: f32) -> f32 {
    let span = f64::from(hi) - f64::from(lo);
    if !(span.is_finite() && span > 1e-6) {
        return 0.0;
    }
    let v = sanitize_value(value, lo, hi);
    clamp_f64((f64::from(v) - f64::from(lo)) / span, 0.0, 1.0) as f32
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

pub fn band_index_for_value(value: f32, min: f32, max: f32, bands: &[GaugeBand]) -> usize {
    if bands.is_empty() {
        return 0;
    }
    let (lo, hi) = sanitize_range(min, max);
    let v = sanitize_value(value, lo, hi);
    let last = bands.len() - 1;
    let mut prev = lo;
    for (i, band) in bands[..last].iter().enumerate() {
        let raw = if band.up_to.is_finite() {
            band.up_to
        } else {
            hi
        };
        let threshold = clamp_f32(raw, prev, hi);
        prev = threshold;
        if v < threshold {
            return i;
        }
    }
    last
}

fn value_to_angle_rad(value: f32, lo: f32, hi: f32) -> f32 {
    PI * normalize_value(value, lo, hi)
}

fn format_gauge_value(value: f32, lo: f32, hi: f32) -> SmolStr {
    let v = sanitize_value(value, lo, hi);
    let span = (f64::from(hi) - f64::from(lo)).abs();
    if span.is_finite() && span > 1e-6 && span < 2.0 {
        let clean = if v.abs() < 5e-3 { 0.0 } else { v };
        format_smolstr!("{clean:.2}")
    } else if span.is_finite() && span > 1e-6 && span < 10.0 {
        let clean = if v.abs() < 5e-2 { 0.0 } else { v };
        format_smolstr!("{clean:.1}")
    } else {
        let rounded = v.round();
        let int_v = if rounded == 0.0 { 0 } else { rounded as i64 };
        format_smolstr!("{int_v}")
    }
}

#[derive(Clone, Copy, Debug)]
struct GaugeGeom {
    cx: f32,
    cy: f32,
    inner_r: f32,
    mid_r: f32,
    thick: f32,
    dot_r: f32,
    needle_half: f32,
}

fn compute_geom(width: LogicalPx, height: LogicalPx) -> Option<GaugeGeom> {
    let (w, h) = (width.value(), height.value());
    if !(w.is_finite() && h.is_finite() && w >= MIN_GAUGE_WIDTH && h >= MIN_GAUGE_HEIGHT) {
        return None;
    }
    let (cx, cy) = (w * 0.5, h * 0.85);
    let outer_r = (w * 0.43).min(h * 0.72).max(24.0);
    let thick = clamp_f32(outer_r * 0.145, 5.5, 10.5);
    let inner_r = (outer_r - thick).max(8.0);
    let mid_r = outer_r - thick * 0.5;
    let dot_r = clamp_f32(thick * 0.55, 3.2, 6.2);
    let needle_half = outer_r + dot_r + 16.0;
    Some(GaugeGeom {
        cx,
        cy,
        inner_r,
        mid_r,
        thick,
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

fn readout_layout(width: LogicalPx, height: LogicalPx) -> LayoutStyle {
    let pad_x = clamp_f32(width.value() * 0.5, 0.0, 4.0);
    let pad_bottom = clamp_f32(height.value() * 0.14, 6.0, 15.0);
    let base = col_g(2.0)
        .width_percent(1.0)
        .align_center()
        .padding(LogicalEdges::new(
            px(pad_x),
            px(0.0),
            px(pad_x),
            px(pad_bottom),
        ));
    if width.value().is_finite()
        && height.value().is_finite()
        && width.value() > 0.0
        && height.value() > 0.0
    {
        base
    } else {
        base.display_none()
    }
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
    min: f32,
    max: f32,
    bands: &[GaugeBand],
    active_band: usize,
    reference_value: Option<f32>,
    theme: &Theme,
) -> CanvasContent {
    let mut content = CanvasContent::new();
    let Some(g) = compute_geom(width, height) else {
        return content;
    };
    let p = &theme.palette;
    let center = LogicalPoint::new(px(g.cx), px(g.cy));
    let (lo, hi) = sanitize_range(min, max);

    let groove_col = p.control.with_opacity(0.65);
    content.push_arc(
        ArcLayer::new(center, g.mid_r, g.thick + 2.5, PI, PI * 2.0, groove_col)
            .round_caps(true, true),
    );

    let mut spans = Vec::with_capacity(bands.len());
    let mut prev_u = 0.0_f32;
    for band in bands {
        let u1 = normalize_value(band.up_to, lo, hi).max(prev_u);
        spans.push((prev_u, u1));
        prev_u = u1;
    }

    let first_non_empty = spans.iter().position(|&(u0, u1)| u1 > u0 + 1e-5);
    let last_non_empty = spans.iter().rposition(|&(u0, u1)| u1 > u0 + 1e-5);

    for (i, &(u0, u1)) in spans.iter().enumerate() {
        if !(u0.is_finite() && u1.is_finite() && u1 > u0 + 1e-5) {
            continue;
        }
        let raw_a0 = PI + PI * u0;
        let raw_a1 = PI + PI * u1;
        let span_rad = raw_a1 - raw_a0;
        let inset = BAND_GAP_RAD.min(span_rad * 0.39);
        let is_first = Some(i) == first_non_empty;
        let is_last = Some(i) == last_non_empty;
        let a0 = if is_first { raw_a0 } else { raw_a0 + inset };
        let a1 = if is_last { raw_a1 } else { raw_a1 - inset };
        let is_active = i == active_band;
        let col = if is_active {
            bands[i].color
        } else {
            bands[i].color.with_opacity(0.62)
        };
        let mut arc =
            ArcLayer::new(center, g.mid_r, g.thick, a0, a1, col).round_caps(is_first, is_last);
        if is_active {
            arc = arc.with_glow(p.glow.line_width * 0.85, p.glow.line_alpha * 0.55);
        }
        content.push_arc(arc);
    }

    let tick_col = p.text_dim.with_opacity(0.65);
    let tick_r0 = (g.inner_r - 5.5).max(2.0);
    let tick_r1 = (g.inner_r - 2.0).max(3.0);
    let mut prev_tick: Option<f32> = None;
    let tick_iter = std::iter::once(0.0_f32)
        .chain(spans.iter().map(|&(_, u1)| u1))
        .chain(std::iter::once(1.0_f32));
    for u in tick_iter {
        if prev_tick.is_some_and(|prev| (u - prev).abs() <= 1e-4) {
            continue;
        }
        prev_tick = Some(u);
        let a = PI + PI * u;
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

    if let Some(ref_val) = sanitize_reference(reference_value, lo, hi) {
        let ya = PI + PI * normalize_value(ref_val, lo, hi);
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

fn build_needle_chart(width: LogicalPx, height: LogicalPx, theme: &Theme) -> CanvasContent {
    let mut content = CanvasContent::new();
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
    fn from_theme(theme: &Theme) -> Self {
        let p = &theme.palette;
        Self {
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
        self.control != other.control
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
    pub value: f32,
    pub label: SmolStr,
    pub min: f32,
    pub max: f32,
    pub reference_value: Option<f32>,
    pub bands: Option<Vec<GaugeBand>>,
}

impl ArcGaugeState {
    pub fn new(value: f32, label: impl Into<SmolStr>) -> Self {
        Self {
            value,
            label: label.into(),
            min: 0.0,
            max: 100.0,
            reference_value: None,
            bands: None,
        }
    }

    pub const fn range(mut self, min: f32, max: f32) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    pub const fn reference_value(mut self, reference_value: Option<f32>) -> Self {
        self.reference_value = reference_value;
        self
    }

    pub fn bands(mut self, bands: Vec<GaugeBand>) -> Self {
        self.bands = Some(bands);
        self
    }

    fn sanitized(self) -> Self {
        let (lo, hi) = sanitize_range(self.min, self.max);
        let bands = self
            .bands
            .filter(|b| !b.is_empty())
            .map(|b| sanitize_bands(&b, lo, hi));
        Self {
            value: sanitize_value(self.value, lo, hi),
            label: self.label,
            min: lo,
            max: hi,
            reference_value: sanitize_reference(self.reference_value, lo, hi),
            bands,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ArcGaugeHandle {
    root: NodeId,
    arc_node: NodeId,
    needle_node: NodeId,
    readout_node: NodeId,
    value_node: NodeId,
    label_node: NodeId,
    width: LogicalPx,
    height: LogicalPx,
    show_value_text: bool,
    value_text: SmolStr,
    state: ArcGaugeState,
    resolved_bands: Vec<GaugeBand>,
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

    pub const fn value_node(&self) -> NodeId {
        self.value_node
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

    pub fn set_value(
        &mut self,
        window: &mut Window,
        value: f32,
        label: impl Into<SmolStr>,
        theme: &Theme,
    ) -> bool {
        let mut next = self.state.clone();
        next.value = value;
        next.label = label.into();
        self.set_state(window, next, theme)
    }

    pub fn set_reference_value(
        &mut self,
        window: &mut Window,
        reference: Option<f32>,
        theme: &Theme,
    ) -> bool {
        let mut next = self.state.clone();
        next.reference_value = reference;
        self.set_state(window, next, theme)
    }

    pub fn set_bands(&mut self, window: &mut Window, bands: Vec<GaugeBand>, theme: &Theme) -> bool {
        let mut next = self.state.clone();
        next.bands = Some(bands);
        self.set_state(window, next, theme)
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) -> bool {
        let state = self.state.clone();
        self.set_state(window, state, theme)
    }

    pub fn set_state(&mut self, window: &mut Window, state: ArcGaugeState, theme: &Theme) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let next = state.sanitized();
        let next_resolved_bands = resolve_bands(next.min, next.max, next.bands.as_deref(), theme);
        let pal = GaugePaletteSnapshot::from_theme(theme);
        let range_changed =
            (self.state.min - next.min).abs() > 1e-4 || (self.state.max - next.max).abs() > 1e-4;
        let value_changed = (self.state.value - next.value).abs() > 1e-4;
        let label_changed = self.state.label != next.label;
        let reference_changed = opt_f32_changed(self.state.reference_value, next.reference_value);
        let bands_changed = self.resolved_bands != next_resolved_bands;
        let arc_pal_changed = self.palette.arc_differs(&pal);
        let needle_pal_changed = self.palette.needle_differs(&pal);
        let text_pal_changed = self.palette.text_primary != pal.text_primary;

        if !range_changed
            && !value_changed
            && !label_changed
            && !reference_changed
            && !bands_changed
            && !arc_pal_changed
            && !needle_pal_changed
            && !text_pal_changed
        {
            return false;
        }

        let prev_band = band_index_for_value(
            self.state.value,
            self.state.min,
            self.state.max,
            &self.resolved_bands,
        );
        let next_band = band_index_for_value(next.value, next.min, next.max, &next_resolved_bands);

        if (prev_band != next_band
            || reference_changed
            || bands_changed
            || range_changed
            || arc_pal_changed)
            && window.is_alive(self.arc_node)
        {
            let mut arc_chart = build_arc_chart(
                self.width,
                self.height,
                next.min,
                next.max,
                &next_resolved_bands,
                next_band,
                next.reference_value,
                theme,
            );
            arc_chart.version = window
                .canvas_content(self.arc_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_canvas_internal(self.arc_node, arc_chart);
        }

        if needle_pal_changed && window.is_alive(self.needle_node) {
            let mut needle_chart = build_needle_chart(self.width, self.height, theme);
            needle_chart.version = window
                .canvas_content(self.needle_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_canvas_internal(self.needle_node, needle_chart);
        }

        if value_changed || range_changed {
            let target_rad = value_to_angle_rad(next.value, next.min, next.max);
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
            if self.show_value_text {
                let next_text = format_gauge_value(next.value, next.min, next.max);
                if self.value_text != next_text {
                    if same_tabular_width_shape(self.value_text.as_str(), next_text.as_str()) {
                        let _ = window.set_text_paint_only(self.value_node, next_text.clone());
                    } else {
                        let _ = window.set_text(self.value_node, next_text.clone());
                    }
                    self.value_text = next_text;
                }
            }
        }

        if text_pal_changed {
            window.set_text_color(self.value_node, pal.text_primary);
        }

        if label_changed {
            let _ = window.set_text(self.label_node, next.label.clone());
        }

        let prev_label_color = self.resolved_bands[prev_band].color;
        let next_label_color = next_resolved_bands[next_band].color;
        if prev_label_color != next_label_color {
            window.set_text_color(self.label_node, next_label_color);
        }

        self.state = next;
        self.resolved_bands = next_resolved_bands;
        self.palette = pal;
        true
    }

    pub fn resize(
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
        let next_resolved_bands = resolve_bands(
            self.state.min,
            self.state.max,
            self.state.bands.as_deref(),
            theme,
        );
        let pal = GaugePaletteSnapshot::from_theme(theme);
        let size_changed = (self.width.value() - next_w.value()).abs() > 1e-3
            || (self.height.value() - next_h.value()).abs() > 1e-3;
        let bands_changed = self.resolved_bands != next_resolved_bands;

        if !size_changed && !bands_changed && self.palette == pal {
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
            let _ = window.set_layout_style(self.readout_node, readout_layout(next_w, next_h));
        }

        let band_idx = band_index_for_value(
            self.state.value,
            self.state.min,
            self.state.max,
            &next_resolved_bands,
        );

        if (size_changed || bands_changed || self.palette.arc_differs(&pal))
            && window.is_alive(self.arc_node)
        {
            let mut arc_chart = build_arc_chart(
                next_w,
                next_h,
                self.state.min,
                self.state.max,
                &next_resolved_bands,
                band_idx,
                self.state.reference_value,
                theme,
            );
            arc_chart.version = window
                .canvas_content(self.arc_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_canvas_internal(self.arc_node, arc_chart);
        }

        if (size_changed || self.palette.needle_differs(&pal)) && window.is_alive(self.needle_node)
        {
            let mut needle_chart = build_needle_chart(next_w, next_h, theme);
            needle_chart.version = window
                .canvas_content(self.needle_node)
                .map_or(1, |c| c.version.wrapping_add(1));
            window.set_canvas_internal(self.needle_node, needle_chart);
        }

        if self.palette.text_primary != pal.text_primary {
            window.set_text_color(self.value_node, pal.text_primary);
        }

        let prev_band = band_index_for_value(
            self.state.value,
            self.state.min,
            self.state.max,
            &self.resolved_bands,
        );
        if self.resolved_bands[prev_band].color != next_resolved_bands[band_idx].color {
            window.set_text_color(self.label_node, next_resolved_bands[band_idx].color);
        }

        self.resolved_bands = next_resolved_bands;
        self.palette = pal;
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArcGauge {
    pub value: f32,
    pub label: SmolStr,
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub min: f32,
    pub max: f32,
    pub reference_value: Option<f32>,
    pub bands: Option<Vec<GaugeBand>>,
    pub show_value_text: bool,
}

impl ArcGauge {
    pub fn new(value: f32, label: impl Into<SmolStr>) -> Self {
        Self {
            value,
            label: label.into(),
            width: px(DEFAULT_GAUGE_WIDTH),
            height: px(DEFAULT_GAUGE_HEIGHT),
            min: 0.0,
            max: 100.0,
            reference_value: None,
            bands: None,
            show_value_text: true,
        }
    }

    pub fn from_state(state: ArcGaugeState) -> Self {
        Self {
            value: state.value,
            label: state.label,
            width: px(DEFAULT_GAUGE_WIDTH),
            height: px(DEFAULT_GAUGE_HEIGHT),
            min: state.min,
            max: state.max,
            reference_value: state.reference_value,
            bands: state.bands,
            show_value_text: true,
        }
    }

    pub const fn size(mut self, width: LogicalPx, height: LogicalPx) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    pub const fn range(mut self, min: f32, max: f32) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    pub const fn reference_value(mut self, reference_value: Option<f32>) -> Self {
        self.reference_value = reference_value;
        self
    }

    pub fn bands(mut self, bands: Vec<GaugeBand>) -> Self {
        self.bands = Some(bands);
        self
    }

    pub const fn show_value_text(mut self, show: bool) -> Self {
        self.show_value_text = show;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> ArcGaugeHandle {
        let width = sanitize_dim(self.width);
        let height = sanitize_dim(self.height);
        let state = ArcGaugeState {
            value: self.value,
            label: self.label.clone(),
            min: self.min,
            max: self.max,
            reference_value: self.reference_value,
            bands: self.bands.clone(),
        }
        .sanitized();
        let resolved_bands =
            resolve_bands(state.min, state.max, state.bands.as_deref(), &ctx.theme);
        let palette = GaugePaletteSnapshot::from_theme(&ctx.theme);
        let band_idx = band_index_for_value(state.value, state.min, state.max, &resolved_bands);

        let host = ctx.mount_box_plain(parent, host_layout(width, height));

        let arc_chart = build_arc_chart(
            width,
            height,
            state.min,
            state.max,
            &resolved_bands,
            band_idx,
            state.reference_value,
            &ctx.theme,
        );
        let arc_node = ctx.mount_canvas_internal(host, arc_chart, arc_layout(width, height));
        ctx.set_pointer_transparent(arc_node);
        ctx.set_a11y_hidden(arc_node, true);

        let needle_chart = build_needle_chart(width, height, &ctx.theme);
        let needle_node =
            ctx.mount_canvas_internal(host, needle_chart, needle_layout(width, height));
        ctx.set_pointer_transparent(needle_node);
        ctx.set_a11y_hidden(needle_node, true);
        ctx.window.set_motion_scalar(
            needle_node,
            PropertyKind::Rotate,
            value_to_angle_rad(state.value, state.min, state.max),
        );

        let readout_node = ctx.mount_box_plain(host, readout_layout(width, height));
        let mut value_style = ctx
            .theme
            .text_style(TextRole::DisplayKpi, ctx.theme.palette.text_primary);
        value_style.align = TextAlign::Center;
        value_style.wrap = TextWrap::NoWrap;
        let value_text = format_gauge_value(state.value, state.min, state.max);
        let value_layout = if self.show_value_text {
            ls().width_percent(1.0)
        } else {
            ls().display_none()
        };
        let value_node =
            ctx.mount_text_styled(readout_node, value_text.clone(), value_style, value_layout);
        let mut label_style = ctx
            .theme
            .text_style(TextRole::ControlLabel, resolved_bands[band_idx].color);
        label_style.align = TextAlign::Center;
        label_style.wrap = TextWrap::NoWrap;
        label_style.overflow = TextOverflow::Ellipsis;
        label_style.max_lines = Some(1);
        let label_node = ctx.mount_text_styled(
            readout_node,
            state.label.clone(),
            label_style,
            ls().width_percent(1.0),
        );

        ArcGaugeHandle {
            root: host,
            arc_node,
            needle_node,
            readout_node,
            value_node,
            label_node,
            width,
            height,
            show_value_text: self.show_value_text,
            value_text,
            state,
            resolved_bands,
            palette,
        }
    }
}
