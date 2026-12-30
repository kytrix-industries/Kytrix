use crate::{
    app::Window,
    canvas::{
        BarInstance, CanvasContent, CanvasLayer, ColoredMesh, ColoredVertex, DiscInstance,
        PolylineLayer,
    },
    color::Color,
    context::UiContext,
    internal::layout_helpers::ls,
    math::{LogicalPoint, LogicalPx, clamp_f32, clamp_f64, px},
    tree::NodeId,
};

const DEFAULT_STROKE_WIDTH_PX: f32 = 1.35;
const END_DOT_RADIUS_PX: f32 = 1.8;
const MARKER_RADIUS_PX: f32 = 2.0;
const MICRO_BATCH_SAFE_SAMPLES_FULL: usize = 14;
const MICRO_BATCH_SAFE_SAMPLES_BASIC: usize = 18;

#[derive(Clone, Copy, Debug)]
pub struct SparklineStyle {
    pub stroke_color: Color,
    pub stroke_width: f32,
    pub area_top_alpha: f32,
    pub baseline_color: Option<Color>,
    pub show_end_dot: bool,
    pub marker_color: Option<Color>,
}

impl SparklineStyle {
    pub const fn line(stroke_color: Color) -> Self {
        Self {
            stroke_color,
            stroke_width: DEFAULT_STROKE_WIDTH_PX,
            area_top_alpha: 0.16,
            baseline_color: None,
            show_end_dot: true,
            marker_color: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SparklineData<'a> {
    pub values: &'a [f64],
    pub reference: Option<f64>,
    pub marker_fraction: Option<f32>,
}

impl<'a> SparklineData<'a> {
    pub const fn new(values: &'a [f64]) -> Self {
        Self {
            values,
            reference: None,
            marker_fraction: None,
        }
    }

    pub const fn reference(mut self, reference: Option<f64>) -> Self {
        self.reference = reference;
        self
    }

    pub const fn marker_fraction(mut self, fraction: Option<f32>) -> Self {
        self.marker_fraction = fraction;
        self
    }
}

fn interpolate_y(pts: &[LogicalPoint], u_target: f32, width: f32) -> f32 {
    if pts.is_empty() {
        return 0.0;
    }
    let tx = clamp_f32(u_target, 0.0, 1.0) * width;
    if tx <= pts[0].x.0 {
        return pts[0].y.0;
    }
    let last = pts[pts.len() - 1];
    if tx >= last.x.0 {
        return last.y.0;
    }
    let idx = pts.partition_point(|p| p.x.0 < tx);
    if idx == 0 {
        return pts[0].y.0;
    }
    let a = pts[idx - 1];
    let b = pts[idx];
    let dx = b.x.0 - a.x.0;
    if !(dx.is_finite() && dx > 1e-6) {
        return b.y.0;
    }
    let t = clamp_f32((tx - a.x.0) / dx, 0.0, 1.0);
    a.y.0 + (b.y.0 - a.y.0) * t
}

pub fn build_sparkline_canvas_into(
    width: f32,
    height: f32,
    data: SparklineData<'_>,
    style: SparklineStyle,
    out: &mut CanvasContent,
) {
    let mut reused_mesh: Option<ColoredMesh> = None;
    let mut reused_bars: Option<Vec<BarInstance>> = None;
    let mut reused_pts: Option<Vec<LogicalPoint>> = None;
    let mut reused_discs: Option<Vec<DiscInstance>> = None;
    for layer in out.layers.drain(..) {
        match layer {
            CanvasLayer::Mesh(mut m) if reused_mesh.is_none() => {
                m.vertices.clear();
                m.indices.clear();
                reused_mesh = Some(m);
            }
            CanvasLayer::Bars(mut b) if reused_bars.is_none() => {
                b.clear();
                reused_bars = Some(b);
            }
            CanvasLayer::Polyline(mut l) if reused_pts.is_none() => {
                l.points.clear();
                reused_pts = Some(l.points);
            }
            CanvasLayer::Discs(mut d) if reused_discs.is_none() => {
                d.clear();
                reused_discs = Some(d);
            }
            _ => {}
        }
    }
    out.version = out.version.wrapping_add(1).max(1);
    if !(width.is_finite() && height.is_finite() && width > 2.0 && height > 2.0) {
        return;
    }
    let values = data.values;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut finite_count = 0usize;
    for &v in values {
        if v.is_finite() {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
            finite_count += 1;
        }
    }
    if finite_count < 2 {
        return;
    }
    if let Some(r) = data.reference
        && r.is_finite()
    {
        min_v = min_v.min(r);
        max_v = max_v.max(r);
    }
    let raw_span = (max_v - min_v).abs();
    let pad = if !(raw_span.is_finite() && raw_span > 1e-9) {
        max_v.abs().max(1.0) * 0.005
    } else {
        raw_span * 0.08
    };
    let lo = min_v - pad;
    let hi = max_v + pad;
    let inv_span = 1.0 / (hi - lo).max(1e-9);

    let has_area = style.area_top_alpha.is_finite() && style.area_top_alpha > 0.001;
    let has_baseline = data.reference.is_some_and(f64::is_finite) && style.baseline_color.is_some();
    let has_marker =
        data.marker_fraction.is_some_and(f32::is_finite) && style.marker_color.is_some();
    let sample_cap = if has_area && has_marker && style.show_end_dot && has_baseline {
        MICRO_BATCH_SAFE_SAMPLES_FULL
    } else {
        MICRO_BATCH_SAFE_SAMPLES_BASIC
    };
    let n = values.len().min(sample_cap);
    let pad_y = 2.0_f32.min(height * 0.25);
    let usable_h = (height - pad_y * 2.0).max(1.0);

    let mut pts = reused_pts.unwrap_or_else(|| Vec::with_capacity(n));
    if pts.capacity() < n {
        pts.reserve(n - pts.len());
    }
    let denom = (n - 1).max(1) as f64;
    let inv_denom = 1.0 / denom;
    let src_max = values.len() - 1;
    let scale_src = src_max as f64 * inv_denom;
    for i in 0..n {
        let src_idx = if n == values.len() {
            i
        } else {
            (i as f64 * scale_src).round() as usize
        };
        let v = values[src_idx.min(src_max)];
        if !v.is_finite() {
            continue;
        }
        let u = (i as f64 * inv_denom) as f32;
        let yn = 1.0 - clamp_f64((v - lo) * inv_span, 0.0, 1.0) as f32;
        pts.push(LogicalPoint::new(px(u * width), px(pad_y + yn * usable_h)));
    }
    if pts.len() < 2 {
        return;
    }

    if out.layers.capacity() < 4 {
        out.layers.reserve(4 - out.layers.len());
    }

    if has_area {
        let top_col = style
            .stroke_color
            .with_opacity(clamp_f32(style.area_top_alpha, 0.0, 1.0));
        let bot_col = style.stroke_color.with_opacity(0.0);
        let mut mesh = reused_mesh.unwrap_or_default();
        let need_v = pts.len() * 2;
        let need_i = (pts.len() - 1) * 6;
        if mesh.vertices.capacity() < need_v {
            mesh.vertices.reserve(need_v - mesh.vertices.len());
        }
        if mesh.indices.capacity() < need_i {
            mesh.indices.reserve(need_i - mesh.indices.len());
        }
        for p in &pts {
            mesh.vertices
                .push(ColoredVertex::new(p.x.0, p.y.0, top_col));
            mesh.vertices
                .push(ColoredVertex::new(p.x.0, height, bot_col));
        }
        for i in 0..pts.len() - 1 {
            let b = (i * 2) as u32;
            mesh.indices
                .extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
        }
        out.push_mesh(mesh);
    }

    if has_baseline && let (Some(ref_v), Some(base_col)) = (data.reference, style.baseline_color) {
        let ref_yn = 1.0 - clamp_f64((ref_v - lo) * inv_span, 0.0, 1.0) as f32;
        let ref_y = pad_y + ref_yn * usable_h;
        let dash_count = 4usize;
        let pitch = width / dash_count as f32;
        let dash_w = (pitch * 0.5).max(1.5);
        let mut bars = reused_bars.unwrap_or_else(|| Vec::with_capacity(dash_count));
        for d in 0..dash_count {
            let cx = (d as f32 + 0.5) * pitch;
            bars.push(BarInstance::volume_bar(
                cx,
                dash_w,
                ref_y - 0.5,
                ref_y + 0.5,
                base_col,
            ));
        }
        out.push_bars(bars);
    }

    let stroke_w = clamp_f32(style.stroke_width, 0.5, 4.0);
    let mut discs = reused_discs.unwrap_or_else(|| {
        Vec::with_capacity(usize::from(style.show_end_dot) + usize::from(has_marker))
    });
    if style.show_end_dot
        && let Some(&end_pt) = pts.last()
    {
        discs.push(DiscInstance::new(
            end_pt,
            END_DOT_RADIUS_PX,
            style.stroke_color,
        ));
    }
    if has_marker && let (Some(frac), Some(m_col)) = (data.marker_fraction, style.marker_color) {
        let f = clamp_f32(frac, 0.0, 1.0);
        let my = interpolate_y(&pts, f, width);
        discs.push(DiscInstance::new(
            LogicalPoint::new(px(f * width), px(my)),
            MARKER_RADIUS_PX,
            m_col,
        ));
    }

    out.push_polyline(PolylineLayer::new(pts, px(stroke_w), style.stroke_color));
    if !discs.is_empty() {
        out.push_discs(discs);
    }
}

pub fn build_sparkline_canvas(
    width: f32,
    height: f32,
    data: SparklineData<'_>,
    style: SparklineStyle,
) -> CanvasContent {
    let mut out = CanvasContent {
        layers: Vec::with_capacity(4),
        version: 1,
    };
    build_sparkline_canvas_into(width, height, data, style, &mut out);
    out
}

#[derive(Clone, Copy, Debug)]
pub struct SparklineHandle {
    node: NodeId,
    width: f32,
    height: f32,
}

impl SparklineHandle {
    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub fn update(&mut self, window: &mut Window, data: SparklineData<'_>, style: SparklineStyle) {
        if !window.is_alive(self.node) {
            return;
        }
        let (w, h) = (self.width, self.height);
        window.update_canvas_in_place(self.node, |out| {
            build_sparkline_canvas_into(w, h, data, style, out);
        });
    }

    pub fn set_size(
        &mut self,
        window: &mut Window,
        width: LogicalPx,
        height: LogicalPx,
        data: SparklineData<'_>,
        style: SparklineStyle,
    ) -> bool {
        if !window.is_alive(self.node) {
            return false;
        }
        let w = if width.0.is_finite() {
            width.0.max(0.0)
        } else {
            0.0
        };
        let h = if height.0.is_finite() {
            height.0.max(0.0)
        } else {
            0.0
        };
        if (self.width - w).abs() <= 0.1 && (self.height - h).abs() <= 0.1 {
            return false;
        }
        self.width = w;
        self.height = h;
        let _ = window.set_layout_style(self.node, ls().size(px(w), px(h)).flex_shrink(0.0));
        window.update_canvas_in_place(self.node, |out| {
            build_sparkline_canvas_into(w, h, data, style, out);
        });
        true
    }

    pub fn set_width_paint_only(
        &mut self,
        window: &mut Window,
        width: LogicalPx,
        data: SparklineData<'_>,
        style: SparklineStyle,
    ) -> bool {
        if !window.is_alive(self.node) {
            return false;
        }
        let w = if width.0.is_finite() {
            width.0.max(0.0)
        } else {
            0.0
        };
        if (self.width - w).abs() <= 0.1 {
            return false;
        }
        self.width = w;
        let h = self.height;
        window.update_canvas_in_place(self.node, |out| {
            build_sparkline_canvas_into(w, h, data, style, out);
        });
        true
    }

    pub fn clear(&mut self, window: &mut Window) {
        if window.is_alive(self.node) {
            window.update_canvas_in_place(self.node, |out| {
                out.layers.clear();
                out.version = out.version.wrapping_add(1).max(1);
            });
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Sparkline {
    width: LogicalPx,
    height: LogicalPx,
    fill_width: bool,
    style: SparklineStyle,
}

impl Sparkline {
    pub const fn new(width: LogicalPx, height: LogicalPx, stroke_color: Color) -> Self {
        Self {
            width,
            height,
            fill_width: false,
            style: SparklineStyle::line(stroke_color),
        }
    }

    pub const fn fill_width(mut self, fill: bool) -> Self {
        self.fill_width = fill;
        self
    }

    pub const fn style(mut self, style: SparklineStyle) -> Self {
        self.style = style;
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        data: SparklineData<'_>,
    ) -> SparklineHandle {
        let w = if self.width.0.is_finite() {
            self.width.0.max(0.0)
        } else {
            0.0
        };
        let h = if self.height.0.is_finite() {
            self.height.0.max(0.0)
        } else {
            0.0
        };
        let layout = if self.fill_width {
            ls().width_percent(1.0).height(px(h)).flex_shrink(0.0)
        } else {
            ls().size(px(w), px(h)).flex_shrink(0.0)
        };
        let node = ctx.mount_canvas_internal(
            parent,
            build_sparkline_canvas(w, h, data, self.style),
            layout,
        );
        ctx.set_pointer_transparent(node);
        ctx.set_a11y_hidden(node, true);
        SparklineHandle {
            node,
            width: w,
            height: h,
        }
    }
}
