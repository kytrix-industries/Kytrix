use std::sync::Arc;

use ahash::AHashMap;

use crate::{
    color::Color,
    math::{LogicalPoint, LogicalPx, ScaleFactor, Vec2, clamp_f32, snap_hairline_px},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasCapability {
    _sealed: (),
}

impl CanvasCapability {
    pub(crate) const fn mint() -> Self {
        Self { _sealed: () }
    }
}

fn glow_color(g: Option<(f32, f32)>, base: Color, dpr: f32) -> Option<(f32, [f32; 4])> {
    let (w, a) = g?;
    (w.is_finite() && w > 0.0 && a.is_finite() && a > 0.0).then(|| {
        (
            w * dpr,
            base.with_opacity(a.clamp(0.0, 1.0)).to_premul_linear(),
        )
    })
}

macro_rules! with_glow {
    () => {
        pub const fn with_glow(mut self, width: f32, alpha: f32) -> Self {
            self.glow = Some((width, alpha));
            self
        }
    };
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BarStyle {
    #[default]
    Solid,
    Hollow,
    Ohlc,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarInstance {
    pub style: BarStyle,
    pub x_center: f32,
    pub body_width: f32,
    pub open_y: f32,
    pub close_y: f32,
    pub wick_width: f32,
    pub wick_top: f32,
    pub wick_bottom: f32,
    pub stroke_width: f32,
    pub body_color: Color,
    pub wick_color: Color,
    pub glow: Option<(f32, f32)>,
}

impl BarInstance {
    with_glow!();
    #[inline]
    pub fn candle(xc: f32, bw: f32, oy: f32, cy: f32, hy: f32, ly: f32, color: Color) -> Self {
        let (hy, ly) = (fin(hy), fin(ly));
        Self {
            style: BarStyle::Solid,
            x_center: fin(xc),
            body_width: fin(bw).max(1.0),
            open_y: fin(oy),
            close_y: fin(cy),
            wick_width: 1.0,
            wick_top: hy.min(ly),
            wick_bottom: hy.max(ly),
            stroke_width: 1.0,
            body_color: color,
            wick_color: color,
            glow: None,
        }
    }
    #[inline]
    pub fn hollow_candle(
        xc: f32,
        bw: f32,
        oy: f32,
        cy: f32,
        hy: f32,
        ly: f32,
        stroke_width: f32,
        color: Color,
    ) -> Self {
        let (hy, ly) = (fin(hy), fin(ly));
        Self {
            style: BarStyle::Hollow,
            x_center: fin(xc),
            body_width: fin(bw).max(1.0),
            open_y: fin(oy),
            close_y: fin(cy),
            wick_width: 1.0,
            wick_top: hy.min(ly),
            wick_bottom: hy.max(ly),
            stroke_width: fin(stroke_width).max(1.0),
            body_color: color,
            wick_color: color,
            glow: None,
        }
    }
    #[inline]
    pub fn ohlc_bar(
        xc: f32,
        bw: f32,
        oy: f32,
        cy: f32,
        hy: f32,
        ly: f32,
        stroke_width: f32,
        color: Color,
    ) -> Self {
        let (hy, ly) = (fin(hy), fin(ly));
        let sw = fin(stroke_width).max(1.0);
        Self {
            style: BarStyle::Ohlc,
            x_center: fin(xc),
            body_width: fin(bw).max(1.0),
            open_y: fin(oy),
            close_y: fin(cy),
            wick_width: sw,
            wick_top: hy.min(ly),
            wick_bottom: hy.max(ly),
            stroke_width: sw,
            body_color: color,
            wick_color: color,
            glow: None,
        }
    }
    #[inline]
    pub fn volume_bar(xc: f32, w: f32, top_y: f32, base_y: f32, color: Color) -> Self {
        let (ty, by) = (fin(top_y), fin(base_y));
        Self {
            style: BarStyle::Solid,
            x_center: fin(xc),
            body_width: fin(w).max(1.0),
            open_y: ty.min(by),
            close_y: ty.max(by),
            wick_width: 0.0,
            wick_top: 0.0,
            wick_bottom: 0.0,
            stroke_width: 1.0,
            body_color: color,
            wick_color: Color::TRANSPARENT,
            glow: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolylineLayer {
    pub points: Vec<LogicalPoint>,
    pub stroke_width: LogicalPx,
    pub color: Color,
    pub closed: bool,
    pub glow: Option<(f32, f32)>,
    pub dash: Option<(f32, f32)>,
}

impl PolylineLayer {
    with_glow!();
    pub fn new(points: Vec<LogicalPoint>, stroke_width: LogicalPx, color: Color) -> Self {
        Self {
            points,
            stroke_width,
            color,
            closed: false,
            glow: None,
            dash: None,
        }
    }
    pub fn with_dash(mut self, d: f32, g: f32) -> Self {
        if d.is_finite() && g.is_finite() && d > 0.0 && g > 0.0 {
            self.dash = Some((d, g));
        }
        self
    }
    pub const fn closed(mut self, closed: bool) -> Self {
        self.closed = closed;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcLayer {
    pub center: LogicalPoint,
    pub radius: f32,
    pub thickness: f32,
    pub start_angle: f32,
    pub end_angle: f32,
    pub color: Color,
    pub round_start: bool,
    pub round_end: bool,
    pub glow: Option<(f32, f32)>,
}

impl ArcLayer {
    with_glow!();
    pub const fn new(
        center: LogicalPoint,
        radius: f32,
        thickness: f32,
        start_angle: f32,
        end_angle: f32,
        color: Color,
    ) -> Self {
        Self {
            center,
            radius,
            thickness,
            start_angle,
            end_angle,
            color,
            round_start: false,
            round_end: false,
            glow: None,
        }
    }
    pub const fn round_caps(mut self, start: bool, end: bool) -> Self {
        self.round_start = start;
        self.round_end = end;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiscInstance {
    pub center: LogicalPoint,
    pub radius: f32,
    pub color: Color,
    pub glow: Option<(f32, f32)>,
}

impl DiscInstance {
    with_glow!();
    pub const fn new(center: LogicalPoint, radius: f32, color: Color) -> Self {
        Self {
            center,
            radius,
            color,
            glow: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColoredVertex {
    pub position: Vec2,
    pub color: Color,
}

impl ColoredVertex {
    pub const fn new(x: f32, y: f32, color: Color) -> Self {
        Self {
            position: Vec2::new(x, y),
            color,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColoredMesh {
    pub vertices: Vec<ColoredVertex>,
    pub indices: Vec<u32>,
}

impl ColoredMesh {
    pub fn area_strip(top: &[LogicalPoint], base_y: f32, top_col: Color, bot_col: Color) -> Self {
        if top.len() < 2 {
            return Self::default();
        }
        let (mut vertices, mut indices) = (
            Vec::with_capacity(top.len() * 2),
            Vec::with_capacity((top.len() - 1) * 6),
        );
        for p in top {
            vertices.push(ColoredVertex::new(p.x.0, p.y.0, top_col));
            vertices.push(ColoredVertex::new(p.x.0, base_y, bot_col));
        }
        for i in 0..top.len() - 1 {
            let b = (i * 2) as u32;
            indices.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
        }
        Self { vertices, indices }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ActiveBarGlowShape {
    SolidCandle {
        x_center: f32,
        body_width: f32,
        open_y: f32,
        close_y: f32,
        wick_width: f32,
        wick_top: f32,
        wick_bottom: f32,
    },
    HollowCandle {
        x_center: f32,
        body_width: f32,
        open_y: f32,
        close_y: f32,
        wick_width: f32,
        wick_top: f32,
        wick_bottom: f32,
        stroke_width: f32,
    },
    OhlcBar {
        x_center: f32,
        body_width: f32,
        open_y: f32,
        close_y: f32,
        wick_top: f32,
        wick_bottom: f32,
        stroke_width: f32,
    },
    SegmentTip {
        tip: LogicalPoint,
        tip_radius: f32,
        stroke_width: f32,
        seg1_start: Option<LogicalPoint>,
        seg2_start: Option<LogicalPoint>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveBarGlow {
    pub shape: ActiveBarGlowShape,
    pub color: Color,
    pub inner_sigma: f32,
    pub outer_sigma: f32,
    pub inner_alpha: f32,
    pub outer_alpha: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CanvasLayer {
    Bars(Vec<BarInstance>),
    Polyline(PolylineLayer),
    Arc(ArcLayer),
    Mesh(ColoredMesh),
    Discs(Vec<DiscInstance>),
    ActiveGlow(ActiveBarGlow),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasContent {
    pub layers: Vec<CanvasLayer>,
    pub version: u64,
}

impl CanvasContent {
    #[inline]
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            version: 1,
        }
    }
    #[inline]
    fn push(&mut self, layer: CanvasLayer) {
        self.layers.push(layer);
        self.version = self.version.wrapping_add(1);
    }
    #[inline]
    pub fn push_bars(&mut self, v: Vec<BarInstance>) {
        self.push(CanvasLayer::Bars(v));
    }
    #[inline]
    pub fn push_polyline(&mut self, v: PolylineLayer) {
        self.push(CanvasLayer::Polyline(v));
    }
    #[inline]
    pub fn push_arc(&mut self, v: ArcLayer) {
        self.push(CanvasLayer::Arc(v));
    }
    #[inline]
    pub fn push_mesh(&mut self, v: ColoredMesh) {
        self.push(CanvasLayer::Mesh(v));
    }
    #[inline]
    pub fn push_discs(&mut self, v: Vec<DiscInstance>) {
        self.push(CanvasLayer::Discs(v));
    }
    #[inline]
    pub fn push_active_glow(&mut self, g: ActiveBarGlow) {
        self.push(CanvasLayer::ActiveGlow(g));
    }
}

pub type GpuCanvasVertex = platform_desktop_render::packet::GpuCanvasVertex;
pub type GpuCanvasGlow = platform_desktop_render::packet::GpuCanvasGlow;
pub type TessellatedCanvas = platform_desktop_render::packet::TessellatedCanvas;

const MAX_DASH_SEGMENTS: usize = 65_536;

fn vtx(pos: [f32; 2], color: [f32; 4], aa_coord: f32, aa_feather: f32) -> GpuCanvasVertex {
    GpuCanvasVertex {
        pos,
        color,
        aa_coord,
        aa_feather,
        meta_idx: 0,
    }
}

#[derive(Default)]
struct CanvasScratch {
    pts: Vec<Vec2>,
    dash: Vec<Vec2>,
}

fn reserve_estimated_capacity(tess: &mut TessellatedCanvas, content: &CanvasContent) {
    let (mut verts, mut inds, mut glows) = (0usize, 0usize, 0usize);
    for layer in &content.layers {
        match layer {
            CanvasLayer::Bars(bars) => {
                verts += bars.len().saturating_mul(8);
                inds += bars.len().saturating_mul(12);
            }
            CanvasLayer::Polyline(line) => {
                verts += line.points.len().saturating_mul(4);
                inds += line.points.len().saturating_mul(6);
            }
            CanvasLayer::Arc(arc) => {
                let mul = if arc.glow.is_some() { 2 } else { 1 };
                verts += 288 * mul;
                inds += 900 * mul;
            }
            CanvasLayer::Mesh(mesh) => {
                verts += mesh.vertices.len();
                inds += mesh.indices.len();
            }
            CanvasLayer::Discs(discs) => {
                verts += discs.len().saturating_mul(21);
                inds += discs.len().saturating_mul(60);
            }
            CanvasLayer::ActiveGlow(_) => glows += 1,
        }
    }
    if tess.vertices.capacity() < verts {
        tess.vertices.reserve(verts - tess.vertices.len());
    }
    if tess.indices.capacity() < inds {
        tess.indices.reserve(inds - tess.indices.len());
    }
    if tess.glows.capacity() < glows {
        tess.glows.reserve(glows - tess.glows.len());
    }
}

pub fn build_tessellated_canvas(
    tess: &mut TessellatedCanvas,
    content: &CanvasContent,
    origin: LogicalPoint,
    scale: ScaleFactor,
) {
    let mut scratch = CanvasScratch::default();
    build_tessellated_canvas_with_scratch(tess, content, origin, scale, &mut scratch);
}

fn build_tessellated_canvas_with_scratch(
    tess: &mut TessellatedCanvas,
    content: &CanvasContent,
    origin: LogicalPoint,
    scale: ScaleFactor,
    scratch: &mut CanvasScratch,
) {
    CanvasTessellator {
        out: tess,
        scratch,
        min_x: f32::INFINITY,
        min_y: f32::INFINITY,
        max_x: f32::NEG_INFINITY,
        max_y: f32::NEG_INFINITY,
    }
    .build_from_content(content, origin, scale);
}

struct ArcBandSpec {
    cx: f32,
    cy: f32,
    r: f32,
    band_hw: f32,
    a0: f32,
    a1: f32,
    color: [f32; 4],
    feather: f32,
    round_start: bool,
    round_end: bool,
}

struct HalfCapSpec {
    c_pos: [f32; 2],
    band_hw: f32,
    start_angle: f32,
    sweep: f32,
    center_idx: u32,
    outer_idx: u32,
    inner_idx: u32,
    inner_cap_aa: f32,
    color: [f32; 4],
    feather: f32,
}

struct CanvasTessellator<'a> {
    out: &'a mut TessellatedCanvas,
    scratch: &'a mut CanvasScratch,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl CanvasTessellator<'_> {
    #[inline(always)]
    fn include_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.min_x = self.min_x.min(x0);
        self.min_y = self.min_y.min(y0);
        self.max_x = self.max_x.max(x1);
        self.max_y = self.max_y.max(y1);
    }

    fn build_from_content(
        &mut self,
        content: &CanvasContent,
        origin: LogicalPoint,
        scale: ScaleFactor,
    ) {
        self.out.vertices.clear();
        self.out.indices.clear();
        self.out.glows.clear();
        reserve_estimated_capacity(self.out, content);
        let (ox, oy, dpr) = (fin(origin.x.0), fin(origin.y.0), scale.value().max(1.0));
        for layer in &content.layers {
            match layer {
                CanvasLayer::Bars(bars) => bars.iter().for_each(|b| self.push_bar(b, ox, oy, dpr)),
                CanvasLayer::Polyline(line) => self.push_polyline(line, ox, oy, dpr),
                CanvasLayer::Arc(arc) => self.push_arc(arc, ox, oy, dpr),
                CanvasLayer::Mesh(mesh) => self.push_mesh(mesh, ox, oy, dpr),
                CanvasLayer::Discs(discs) => {
                    discs.iter().for_each(|d| self.push_disc(d, ox, oy, dpr))
                }
                CanvasLayer::ActiveGlow(glow) => self.push_active_glow(glow, ox, oy, dpr),
            }
        }
        self.out.bounds = if self.min_x.is_finite()
            && self.min_y.is_finite()
            && self.max_x.is_finite()
            && self.max_y.is_finite()
        {
            [
                self.min_x,
                self.min_y,
                (self.max_x - self.min_x).max(0.0),
                (self.max_y - self.min_y).max(0.0),
            ]
        } else {
            [0.0; 4]
        };
    }

    fn push_bar(&mut self, b: &BarInstance, ox: f32, oy: f32, dpr: f32) {
        if !b.x_center.is_finite() {
            return;
        }
        let cx = (ox + b.x_center) * dpr;
        let bw = (fin(b.body_width) * dpr).round().max(1.0);
        let (open_y, close_y) = (fin(b.open_y), fin(b.close_y));
        let (bt, bb) = (open_y.min(close_y), open_y.max(close_y));
        let bx0 = (cx - bw * 0.5).round();
        let bx1 = bx0 + bw;
        let by0 = ((oy + bt) * dpr).round();
        let by1 = ((oy + bb) * dpr).round().max(by0 + 1.0);
        let (wt, wb) = (fin(b.wick_top), fin(b.wick_bottom));
        let (wt, wb) = (wt.min(wb), wt.max(wb));

        match b.style {
            BarStyle::Solid => {
                if b.body_width > 0.0
                    && b.body_color.alpha() > 0.0
                    && let Some((gw, gc)) = glow_color(b.glow, b.body_color, dpr)
                {
                    self.push_rect_glow(bx0, by0, bx1, by1, gw, gc);
                }
                if b.wick_width.is_finite()
                    && b.wick_width > 0.0
                    && b.wick_color.alpha() > 0.0
                    && wb > wt
                {
                    let ww = snap_hairline_px(b.wick_width, dpr).max(1.0);
                    let (wx0, wy0) = ((cx - ww * 0.5).round(), ((oy + wt) * dpr).round());
                    self.push_solid_rect(
                        wx0,
                        wy0,
                        wx0 + ww,
                        ((oy + wb) * dpr).round().max(wy0 + 1.0),
                        b.wick_color.to_premul_linear(),
                    );
                }
                if b.body_width > 0.0 && b.body_color.alpha() > 0.0 {
                    self.push_solid_rect(bx0, by0, bx1, by1, b.body_color.to_premul_linear());
                }
            }
            BarStyle::Hollow => {
                if b.wick_width.is_finite()
                    && b.wick_width > 0.0
                    && b.wick_color.alpha() > 0.0
                    && wb > wt
                {
                    let ww = snap_hairline_px(b.wick_width, dpr).max(1.0);
                    let wx0 = (cx - ww * 0.5).round();
                    let wy0 = ((oy + wt) * dpr).round();
                    let wy1 = ((oy + wb) * dpr).round().max(wy0 + 1.0);
                    let wc = b.wick_color.to_premul_linear();
                    if by0 > wy0 {
                        self.push_solid_rect(wx0, wy0, wx0 + ww, by0, wc);
                    }
                    if wy1 > by1 {
                        self.push_solid_rect(wx0, by1, wx0 + ww, wy1, wc);
                    }
                }
                if b.body_width > 0.0 && b.body_color.alpha() > 0.0 {
                    let sw = snap_hairline_px(b.stroke_width.max(1.0), dpr).max(1.0);
                    let bc = b.body_color.to_premul_linear();
                    if bw <= sw * 2.0 || (by1 - by0) <= sw * 2.0 {
                        self.push_solid_rect(bx0, by0, bx1, by1, bc);
                    } else {
                        self.push_solid_rect(bx0, by0, bx1, by0 + sw, bc);
                        self.push_solid_rect(bx0, by1 - sw, bx1, by1, bc);
                        self.push_solid_rect(bx0, by0 + sw, bx0 + sw, by1 - sw, bc);
                        self.push_solid_rect(bx1 - sw, by0 + sw, bx1, by1 - sw, bc);
                    }
                }
            }
            BarStyle::Ohlc => {
                if b.body_color.alpha() <= 0.0 && b.wick_color.alpha() <= 0.0 {
                    return;
                }
                let sw = snap_hairline_px(b.stroke_width.max(1.0), dpr).max(1.0);
                let wx0 = (cx - sw * 0.5).round();
                let wx1 = wx0 + sw;
                let wy0 = ((oy + wt) * dpr).round();
                let wy1 = ((oy + wb) * dpr).round().max(wy0 + sw);
                let col = if b.body_color.alpha() > 0.0 {
                    b.body_color.to_premul_linear()
                } else {
                    b.wick_color.to_premul_linear()
                };
                self.push_solid_rect(wx0, wy0, wx1, wy1, col);
                let max_tick_y = (wy1 - sw).max(wy0);
                if wx0 > bx0 {
                    let oy_px = ((oy + open_y) * dpr - sw * 0.5)
                        .round()
                        .clamp(wy0, max_tick_y);
                    self.push_solid_rect(bx0, oy_px, wx0, oy_px + sw, col);
                }
                if bx1 > wx1 {
                    let cy_px = ((oy + close_y) * dpr - sw * 0.5)
                        .round()
                        .clamp(wy0, max_tick_y);
                    self.push_solid_rect(wx1, cy_px, bx1, cy_px + sw, col);
                }
            }
        }
    }

    fn push_active_glow(&mut self, g: &ActiveBarGlow, ox: f32, oy: f32, dpr: f32) {
        if g.color.alpha() <= 0.0 {
            return;
        }
        let s_in = (fin(g.inner_sigma) * dpr).clamp(0.5, 64.0 * dpr);
        let s_out = (fin(g.outer_sigma) * dpr).clamp(s_in, 96.0 * dpr);
        let a_in = fin(g.inner_alpha).clamp(0.0, 1.0);
        let a_out = fin(g.outer_alpha).clamp(0.0, 1.0);
        if a_in + a_out <= 1e-4 {
            return;
        }
        let max_r = s_out * 2.8 + 4.0 * dpr;
        let color = g.color.linear_rgba();
        let falloff = [s_in, s_out, a_in, a_out];

        let (kind, geom_a, geom_b, geom_c, raw_min, raw_max) = match g.shape {
            ActiveBarGlowShape::SolidCandle {
                x_center,
                body_width,
                open_y,
                close_y,
                wick_width,
                wick_top,
                wick_bottom,
            } => {
                if !x_center.is_finite() {
                    return;
                }
                let cx = (ox + x_center) * dpr;
                let bw = (fin(body_width) * dpr).round().max(1.0);
                let (o, c) = (fin(open_y), fin(close_y));
                let bx0 = (cx - bw * 0.5).round();
                let bx1 = bx0 + bw;
                let by0 = ((oy + o.min(c)) * dpr).round();
                let by1 = ((oy + o.max(c)) * dpr).round().max(by0 + 1.0);
                let (wt, wb) = (fin(wick_top), fin(wick_bottom));
                let wy0 = ((oy + wt.min(wb)) * dpr).round();
                let wy1 = ((oy + wt.max(wb)) * dpr).round().max(wy0);
                let ww = if wick_width.is_finite() && wick_width > 0.0 {
                    snap_hairline_px(wick_width, dpr).max(1.0)
                } else {
                    0.0
                };
                let wx_center = (cx - ww.max(1.0) * 0.5).round() + ww.max(1.0) * 0.5;
                (
                    0u32,
                    [bx0, by0, bx1, by1],
                    [wx_center, wy0, wy1, ww],
                    [0.0; 4],
                    [bx0.min(wx_center), by0.min(wy0)],
                    [bx1.max(wx_center), by1.max(wy1)],
                )
            }
            ActiveBarGlowShape::HollowCandle {
                x_center,
                body_width,
                open_y,
                close_y,
                wick_width,
                wick_top,
                wick_bottom,
                stroke_width,
            } => {
                if !x_center.is_finite() {
                    return;
                }
                let cx = (ox + x_center) * dpr;
                let bw = (fin(body_width) * dpr).round().max(1.0);
                let (o, c) = (fin(open_y), fin(close_y));
                let bx0 = (cx - bw * 0.5).round();
                let bx1 = bx0 + bw;
                let by0 = ((oy + o.min(c)) * dpr).round();
                let by1 = ((oy + o.max(c)) * dpr).round().max(by0 + 1.0);
                let (wt, wb) = (fin(wick_top), fin(wick_bottom));
                let wy0 = ((oy + wt.min(wb)) * dpr).round();
                let wy1 = ((oy + wt.max(wb)) * dpr).round().max(wy0);
                let ww = if wick_width.is_finite() && wick_width > 0.0 {
                    snap_hairline_px(wick_width, dpr).max(1.0)
                } else {
                    0.0
                };
                let sw = snap_hairline_px(stroke_width.max(1.0), dpr).max(1.0);
                let wx_center = (cx - ww.max(1.0) * 0.5).round() + ww.max(1.0) * 0.5;
                (
                    1u32,
                    [bx0, by0, bx1, by1],
                    [wx_center, wy0, wy1, ww],
                    [sw, 0.0, 0.0, 0.0],
                    [bx0.min(wx_center), by0.min(wy0)],
                    [bx1.max(wx_center), by1.max(wy1)],
                )
            }
            ActiveBarGlowShape::OhlcBar {
                x_center,
                body_width,
                open_y,
                close_y,
                wick_top,
                wick_bottom,
                stroke_width,
            } => {
                if !x_center.is_finite() {
                    return;
                }
                let cx = (ox + x_center) * dpr;
                let bw = (fin(body_width) * dpr).round().max(1.0);
                let sw = snap_hairline_px(stroke_width.max(1.0), dpr).max(1.0);
                let wx0 = (cx - sw * 0.5).round();
                let stem_x = wx0 + sw * 0.5;
                let bx0 = (cx - bw * 0.5).round();
                let bx1 = bx0 + bw;
                let (wt, wb) = (fin(wick_top), fin(wick_bottom));
                let wy0 = ((oy + wt.min(wb)) * dpr).round();
                let wy1 = ((oy + wt.max(wb)) * dpr).round().max(wy0 + sw);
                let max_tick_y = (wy1 - sw).max(wy0);
                let oy_c = ((oy + fin(open_y)) * dpr - sw * 0.5)
                    .round()
                    .clamp(wy0, max_tick_y)
                    + sw * 0.5;
                let cy_c = ((oy + fin(close_y)) * dpr - sw * 0.5)
                    .round()
                    .clamp(wy0, max_tick_y)
                    + sw * 0.5;
                (
                    2u32,
                    [stem_x, wy0, wy1, sw],
                    [bx0, oy_c, bx1, cy_c],
                    [0.0; 4],
                    [bx0.min(stem_x), wy0],
                    [bx1.max(stem_x), wy1],
                )
            }
            ActiveBarGlowShape::SegmentTip {
                tip,
                tip_radius,
                stroke_width,
                seg1_start,
                seg2_start,
            } => {
                if !tip.is_finite() {
                    return;
                }
                let tx = (ox + tip.x.0) * dpr;
                let ty = (oy + tip.y.0) * dpr;
                let tr = (fin(tip_radius) * dpr).max(0.5);
                let sw = (fin(stroke_width) * dpr).max(1.0);
                let mut min_x = tx - tr;
                let mut min_y = ty - tr;
                let mut max_x = tx + tr;
                let mut max_y = ty + tr;
                let (has_s1, s1x, s1y) = match seg1_start.filter(|p| p.is_finite()) {
                    Some(p) => {
                        let px_x = (ox + p.x.0) * dpr;
                        let px_y = (oy + p.y.0) * dpr;
                        min_x = min_x.min(px_x);
                        min_y = min_y.min(px_y);
                        max_x = max_x.max(px_x);
                        max_y = max_y.max(px_y);
                        (1.0f32, px_x, px_y)
                    }
                    None => (0.0, tx, ty),
                };
                let (has_s2, s2x, s2y) = match seg2_start.filter(|p| p.is_finite() && has_s1 > 0.5)
                {
                    Some(p) => {
                        let px_x = (ox + p.x.0) * dpr;
                        let px_y = (oy + p.y.0) * dpr;
                        min_x = min_x.min(px_x);
                        min_y = min_y.min(px_y);
                        max_x = max_x.max(px_x);
                        max_y = max_y.max(px_y);
                        (1.0f32, px_x, px_y)
                    }
                    None => (0.0, s1x, s1y),
                };
                (
                    3u32,
                    [tx, ty, tr, sw],
                    [s1x, s1y, s2x, s2y],
                    [has_s1, has_s2, 0.0, 0.0],
                    [min_x, min_y],
                    [max_x, max_y],
                )
            }
        };

        let bounds = [
            raw_min[0] - max_r,
            raw_min[1] - max_r,
            raw_max[0] + max_r,
            raw_max[1] + max_r,
        ];
        if !bounds.iter().all(|v| v.is_finite()) {
            return;
        }
        self.out.glows.push(GpuCanvasGlow {
            bounds,
            color,
            geom_a,
            geom_b,
            geom_c,
            falloff,
            kind,
            clip_id: 0,
            motion_id: 0,
            max_r,
        });
    }

    fn push_rect_glow(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, pad: f32, c: [f32; 4]) {
        const FEATHER: f32 = -3.2;
        const CORNER_SEGS: u32 = 6;
        self.include_rect(x0 - pad, y0 - pad, x1 + pad, y1 + pad);
        let b = self.out.vertices.len() as u32;
        for p in [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] {
            self.out.vertices.push(vtx(p, c, 0.0, FEATHER));
        }
        self.out
            .indices
            .extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);

        let edges: [([f32; 2], [f32; 2], [f32; 2], [f32; 2]); 4] = [
            ([x0, y0], [x1, y0], [x1, y0 - pad], [x0, y0 - pad]),
            ([x1, y0], [x1, y1], [x1 + pad, y1], [x1 + pad, y0]),
            ([x1, y1], [x0, y1], [x0, y1 + pad], [x1, y1 + pad]),
            ([x0, y1], [x0, y0], [x0 - pad, y0], [x0 - pad, y1]),
        ];
        for (i0, i1, o1, o0) in edges {
            let eb = self.out.vertices.len() as u32;
            self.out.vertices.extend_from_slice(&[
                vtx(i0, c, 0.0, FEATHER),
                vtx(i1, c, 0.0, FEATHER),
                vtx(o1, c, 1.0, FEATHER),
                vtx(o0, c, 1.0, FEATHER),
            ]);
            self.out
                .indices
                .extend_from_slice(&[eb, eb + 1, eb + 2, eb, eb + 2, eb + 3]);
        }

        let corners: [([f32; 2], f32); 4] = [
            ([x0, y0], std::f32::consts::PI),
            ([x1, y0], std::f32::consts::FRAC_PI_2 * 3.0),
            ([x1, y1], 0.0),
            ([x0, y1], std::f32::consts::FRAC_PI_2),
        ];
        for (center, start_angle) in corners {
            let cb = self.out.vertices.len() as u32;
            self.out.vertices.push(vtx(center, c, 0.0, FEATHER));
            for step in 0..=CORNER_SEGS {
                let angle =
                    start_angle + (step as f32 / CORNER_SEGS as f32) * std::f32::consts::FRAC_PI_2;
                let (sa, ca) = angle.sin_cos();
                self.out.vertices.push(vtx(
                    [center[0] + pad * ca, center[1] + pad * sa],
                    c,
                    1.0,
                    FEATHER,
                ));
            }
            for step in 0..CORNER_SEGS {
                self.out
                    .indices
                    .extend_from_slice(&[cb, cb + 1 + step, cb + 2 + step]);
            }
        }
    }

    fn push_disc(&mut self, d: &DiscInstance, ox: f32, oy: f32, dpr: f32) {
        if !(d.center.is_finite() && d.radius.is_finite()) || d.color.alpha() <= 0.0 {
            return;
        }
        let (cx, cy, r) = (
            (ox + d.center.x.0) * dpr,
            (oy + d.center.y.0) * dpr,
            (d.radius * dpr).max(0.5),
        );
        if let Some((gw, gc)) = glow_color(d.glow, d.color, dpr) {
            self.push_radial_fan(cx, cy, r + gw, gc, -3.0);
        }
        let outer = r + 0.75;
        self.push_radial_fan(
            cx,
            cy,
            outer,
            d.color.to_premul_linear(),
            (0.75 / outer).clamp(0.01, 1.0),
        );
    }

    fn push_radial_fan(&mut self, cx: f32, cy: f32, r: f32, c: [f32; 4], feather: f32) {
        let segs: u32 = if r <= 4.0 { 10 } else { 20 };
        self.include_rect(cx - r, cy - r, cx + r, cy + r);
        self.out.vertices.reserve(segs as usize + 1);
        self.out.indices.reserve(segs as usize * 3);
        let base = self.out.vertices.len() as u32;
        self.out.vertices.push(vtx([cx, cy], c, 0.0, feather));
        let (ds, dc) = (std::f64::consts::TAU / f64::from(segs)).sin_cos();
        let (mut sa, mut ca) = (0.0f64, 1.0f64);
        for i in 0..segs {
            self.out.vertices.push(vtx(
                [cx + r * ca as f32, cy + r * sa as f32],
                c,
                1.0,
                feather,
            ));
            self.out
                .indices
                .extend_from_slice(&[base, base + 1 + i, base + 1 + (i + 1) % segs]);
            let next_sa = sa * dc + ca * ds;
            let next_ca = ca * dc - sa * ds;
            sa = next_sa;
            ca = next_ca;
        }
    }

    fn push_solid_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: [f32; 4]) {
        self.include_rect(x0, y0, x1, y1);
        let b = self.out.vertices.len() as u32;
        for p in [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] {
            self.out.vertices.push(vtx(p, c, 0.0, 1.0));
        }
        self.out
            .indices
            .extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }

    fn push_polyline(&mut self, line: &PolylineLayer, ox: f32, oy: f32, dpr: f32) {
        let sw = line.stroke_width.0;
        if line.points.len() < 2 || !sw.is_finite() || sw <= 0.0 || line.color.alpha() <= 0.0 {
            return;
        }
        self.scratch.pts.clear();
        self.scratch.pts.extend(
            line.points
                .iter()
                .filter(|p| p.is_finite())
                .map(|p| Vec2::new((ox + p.x.0) * dpr, (oy + p.y.0) * dpr)),
        );
        if self.scratch.pts.len() < 2 {
            return;
        }
        let dash = line.dash.filter(|&(d, g)| {
            d.is_finite() && g.is_finite() && d > 0.0 && g > 0.0 && (d + g) * dpr >= 1e-3
        });
        let color = line.color.to_premul_linear();
        if self.scratch.pts.len() == 2 && line.glow.is_none() {
            let (a, b, w) = (
                self.scratch.pts[0],
                self.scratch.pts[1],
                snap_hairline_px(sw, dpr),
            );
            let horiz = (a.y - b.y).abs() <= 0.01;
            if w > 0.0 && (horiz || (a.x - b.x).abs() <= 0.01) {
                let (lo, hi, c0) = if horiz {
                    (
                        a.x.min(b.x).round(),
                        a.x.max(b.x).round(),
                        (a.y - w * 0.5).round(),
                    )
                } else {
                    (
                        a.y.min(b.y).round(),
                        a.y.max(b.y).round(),
                        (a.x - w * 0.5).round(),
                    )
                };
                self.push_axis_line(lo, hi, c0, c0 + w, horiz, dash, dpr, color);
                return;
            }
        }
        let hw = (sw * dpr * 0.5).max(0.5);
        let (outer_hw, feather) = (hw + 0.75, 0.75 / (hw + 0.75));
        let glow = glow_color(line.glow, line.color, dpr).map(|(gw, gc)| (hw + gw, gc));
        let bound_pad = glow.map_or(outer_hw, |(ghw, _)| ghw.max(outer_hw));
        let (mut px0, mut py0, mut px1, mut py1) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for p in &self.scratch.pts {
            px0 = px0.min(p.x);
            py0 = py0.min(p.y);
            px1 = px1.max(p.x);
            py1 = py1.max(p.y);
        }
        self.include_rect(
            px0 - bound_pad,
            py0 - bound_pad,
            px1 + bound_pad,
            py1 + bound_pad,
        );
        let out = &mut *self.out;
        let pts = &self.scratch.pts;
        if let Some((d, g)) = dash {
            let dash_buf = &mut self.scratch.dash;
            if let Some((ghw, gcol)) = glow {
                for_each_dash_segment(pts, line.closed, d * dpr, g * dpr, dash_buf, |seg| {
                    push_strip(out, seg, false, ghw, gcol, -3.0);
                });
            }
            for_each_dash_segment(pts, line.closed, d * dpr, g * dpr, dash_buf, |seg| {
                push_strip(out, seg, false, outer_hw, color, feather);
            });
        } else {
            if let Some((ghw, gcol)) = glow {
                push_strip(out, pts, line.closed, ghw, gcol, -3.0);
            }
            push_strip(out, pts, line.closed, outer_hw, color, feather);
        }
    }

    fn push_axis_line(
        &mut self,
        lo: f32,
        hi: f32,
        clo: f32,
        chi: f32,
        horiz: bool,
        dash: Option<(f32, f32)>,
        dpr: f32,
        col: [f32; 4],
    ) {
        let mut emit = |a, b| {
            if b > a {
                let (x0, y0, x1, y1) = if horiz {
                    (a, clo, b, chi)
                } else {
                    (clo, a, chi, b)
                };
                self.push_solid_rect(x0, y0, x1, y1, col);
            }
        };
        let Some((dp, gp)) = dash else {
            return emit(lo, hi);
        };
        let (d, g) = ((dp * dpr).round().max(1.0), (gp * dpr).round().max(1.0));
        let step = d + g;
        for k in 0..(((hi - lo).max(0.0) / step).ceil() as usize).min(MAX_DASH_SEGMENTS) {
            let s = lo + k as f32 * step;
            emit(s, (s + d).min(hi));
        }
    }

    fn push_arc(&mut self, arc: &ArcLayer, ox: f32, oy: f32, dpr: f32) {
        if !(arc.center.is_finite()
            && arc.radius.is_finite()
            && arc.radius > 0.0
            && arc.thickness.is_finite()
            && arc.thickness > 0.0
            && arc.start_angle.is_finite()
            && arc.end_angle.is_finite()
            && arc.color.alpha().is_finite()
            && arc.color.alpha() > 0.0)
        {
            return;
        }
        let (a0, mut a1, mut round_start, mut round_end) = if arc.end_angle < arc.start_angle {
            (
                arc.end_angle,
                arc.start_angle,
                arc.round_end,
                arc.round_start,
            )
        } else {
            (
                arc.start_angle,
                arc.end_angle,
                arc.round_start,
                arc.round_end,
            )
        };
        let span = a1 - a0;
        if !(span.is_finite() && span > 1e-5) {
            return;
        }
        if span >= std::f32::consts::TAU - 1e-4 {
            a1 = a0 + std::f32::consts::TAU;
            round_start = false;
            round_end = false;
        }
        let cx = (ox + arc.center.x.0) * dpr;
        let cy = (oy + arc.center.y.0) * dpr;
        let r = arc.radius * dpr;
        let hw = (arc.thickness * dpr * 0.5).max(0.5);
        let outer_hw = hw + 0.75;
        let feather = 0.75 / outer_hw;
        if let Some((gw, gc)) = glow_color(arc.glow, arc.color, dpr) {
            self.push_arc_band(ArcBandSpec {
                cx,
                cy,
                r,
                band_hw: hw + gw,
                a0,
                a1,
                color: gc,
                feather: -3.0,
                round_start,
                round_end,
            });
        }
        self.push_arc_band(ArcBandSpec {
            cx,
            cy,
            r,
            band_hw: outer_hw,
            a0,
            a1,
            color: arc.color.to_premul_linear(),
            feather,
            round_start,
            round_end,
        });
    }

    fn push_arc_band(&mut self, spec: ArcBandSpec) {
        let span = spec.a1 - spec.a0;
        let r_out = spec.r + spec.band_hw;
        let r_in = (spec.r - spec.band_hw).max(0.0);
        self.include_rect(
            spec.cx - r_out,
            spec.cy - r_out,
            spec.cx + r_out,
            spec.cy + r_out,
        );
        let inner_aa = -(spec.r / spec.band_hw).min(1.0);
        let segs = (((r_out * span) / 3.0).ceil() as u32).clamp(8, 128);
        let cap_count = usize::from(spec.round_start) + usize::from(spec.round_end);
        self.out
            .vertices
            .reserve((segs as usize + 1) * 2 + cap_count * 13);
        self.out
            .indices
            .reserve((segs as usize) * 6 + cap_count * 39);
        let base = self.out.vertices.len() as u32;
        let d_theta = f64::from(span) / f64::from(segs);
        let (ds, dc) = d_theta.sin_cos();
        let (sa0_d, ca0_d) = f64::from(spec.a0).sin_cos();
        let (san_d, can_d) = f64::from(spec.a1).sin_cos();
        let (mut sa, mut ca) = (sa0_d, ca0_d);
        for k in 0..=segs {
            let (s_f, c_f) = if k == segs {
                (san_d as f32, can_d as f32)
            } else {
                (sa as f32, ca as f32)
            };
            self.out.vertices.push(vtx(
                [spec.cx + r_out * c_f, spec.cy + r_out * s_f],
                spec.color,
                1.0,
                spec.feather,
            ));
            self.out.vertices.push(vtx(
                [spec.cx + r_in * c_f, spec.cy + r_in * s_f],
                spec.color,
                inner_aa,
                spec.feather,
            ));
            let next_sa = sa * dc + ca * ds;
            let next_ca = ca * dc - sa * ds;
            sa = next_sa;
            ca = next_ca;
        }

        let (sa0, ca0) = (sa0_d as f32, ca0_d as f32);
        let c0_pos = [spec.cx + spec.r * ca0, spec.cy + spec.r * sa0];
        let c0_idx = if spec.round_start {
            let idx = self.out.vertices.len() as u32;
            self.out
                .vertices
                .push(vtx(c0_pos, spec.color, 0.0, spec.feather));
            Some(idx)
        } else {
            None
        };

        let (san, can) = (san_d as f32, can_d as f32);
        let cn_pos = [spec.cx + spec.r * can, spec.cy + spec.r * san];
        let cn_idx = if spec.round_end {
            let idx = self.out.vertices.len() as u32;
            self.out
                .vertices
                .push(vtx(cn_pos, spec.color, 0.0, spec.feather));
            Some(idx)
        } else {
            None
        };

        for k in 0..segs {
            let o0 = base + k * 2;
            let i0 = o0 + 1;
            let o1 = o0 + 2;
            let i1 = o0 + 3;
            if k == 0
                && let Some(c0) = c0_idx
            {
                self.out
                    .indices
                    .extend_from_slice(&[o0, c0, o1, c0, i1, o1, c0, i0, i1]);
            } else if k + 1 == segs
                && let Some(cn) = cn_idx
            {
                self.out
                    .indices
                    .extend_from_slice(&[o0, cn, o1, o0, i0, cn, cn, i0, i1]);
            } else {
                self.out
                    .indices
                    .extend_from_slice(&[o0, i0, o1, i0, i1, o1]);
            }
        }

        let inner_cap_aa = (spec.r / spec.band_hw).min(1.0);
        if let Some(c0) = c0_idx {
            self.push_half_cap_fan(HalfCapSpec {
                c_pos: c0_pos,
                band_hw: spec.band_hw,
                start_angle: spec.a0,
                sweep: -std::f32::consts::PI,
                center_idx: c0,
                outer_idx: base,
                inner_idx: base + 1,
                inner_cap_aa,
                color: spec.color,
                feather: spec.feather,
            });
        }
        if let Some(cn) = cn_idx {
            let on = base + segs * 2;
            self.push_half_cap_fan(HalfCapSpec {
                c_pos: cn_pos,
                band_hw: spec.band_hw,
                start_angle: spec.a1,
                sweep: std::f32::consts::PI,
                center_idx: cn,
                outer_idx: on,
                inner_idx: on + 1,
                inner_cap_aa,
                color: spec.color,
                feather: spec.feather,
            });
        }
    }

    fn push_half_cap_fan(&mut self, spec: HalfCapSpec) {
        const CAP_SEGS: u32 = 12;
        let first_ext = self.out.vertices.len() as u32;
        let step = f64::from(spec.sweep) / f64::from(CAP_SEGS);
        let (ds, dc) = step.sin_cos();
        let (mut st, mut ct) = f64::from(spec.start_angle).sin_cos();
        for _ in 1..CAP_SEGS {
            let next_st = st * dc + ct * ds;
            let next_ct = ct * dc - st * ds;
            st = next_st;
            ct = next_ct;
            self.out.vertices.push(vtx(
                [
                    spec.c_pos[0] + spec.band_hw * ct as f32,
                    spec.c_pos[1] + spec.band_hw * st as f32,
                ],
                spec.color,
                1.0,
                spec.feather,
            ));
        }
        let i_pos = self.out.vertices[spec.inner_idx as usize].pos;
        let i_cap_idx = self.out.vertices.len() as u32;
        self.out
            .vertices
            .push(vtx(i_pos, spec.color, spec.inner_cap_aa, spec.feather));
        for s in 0..CAP_SEGS {
            let p0 = if s == 0 {
                spec.outer_idx
            } else {
                first_ext + s - 1
            };
            let p1 = if s + 1 == CAP_SEGS {
                i_cap_idx
            } else {
                first_ext + s
            };
            if spec.sweep < 0.0 {
                self.out
                    .indices
                    .extend_from_slice(&[spec.center_idx, p0, p1]);
            } else {
                self.out
                    .indices
                    .extend_from_slice(&[spec.center_idx, p1, p0]);
            }
        }
    }

    fn push_mesh(&mut self, mesh: &ColoredMesh, ox: f32, oy: f32, dpr: f32) {
        if mesh.vertices.is_empty() || mesh.indices.len() < 3 {
            return;
        }
        let (base, vlen) = (self.out.vertices.len() as u32, mesh.vertices.len());
        let (mut mx0, mut my0, mut mx1, mut my1) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        self.out.vertices.extend(mesh.vertices.iter().map(|v| {
            let px = (ox + fin(v.position.x)) * dpr;
            let py = (oy + fin(v.position.y)) * dpr;
            mx0 = mx0.min(px);
            my0 = my0.min(py);
            mx1 = mx1.max(px);
            my1 = my1.max(py);
            vtx([px, py], v.color.to_premul_linear(), 0.0, 1.0)
        }));
        self.include_rect(mx0, my0, mx1, my1);
        for tri in mesh.indices.as_chunks::<3>().0 {
            if tri.iter().all(|&i| (i as usize) < vlen) {
                self.out
                    .indices
                    .extend_from_slice(&[base + tri[0], base + tri[1], base + tri[2]]);
            }
        }
    }
}

fn push_strip(
    out: &mut TessellatedCanvas,
    pts: &[Vec2],
    closed: bool,
    hw: f32,
    c: [f32; 4],
    feather: f32,
) {
    let (segs, mut first, mut prev) = (if closed { pts.len() } else { pts.len() - 1 }, None, None);
    for i in 0..segs {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let d = b - a;
        let len = d.length();
        if !len.is_finite() || len <= 1e-4 {
            continue;
        }
        let off = Vec2::new(-d.y / len * hw, d.x / len * hw);
        let (p0, p1, p2, p3) = (a + off, a - off, b + off, b - off);
        let base = out.vertices.len() as u32;
        out.vertices.extend_from_slice(&[
            vtx([p0.x, p0.y], c, 1.0, feather),
            vtx([p1.x, p1.y], c, -1.0, feather),
            vtx([p2.x, p2.y], c, 1.0, feather),
            vtx([p3.x, p3.y], c, -1.0, feather),
        ]);
        out.indices
            .extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 1, base + 3]);
        if let Some((pt, pb)) = prev {
            push_join(out, a, pt, pb, p0, p1, c, feather);
        } else {
            first = Some((a, p0, p1));
        }
        prev = Some((p2, p3));
    }
    if closed && let (Some((a, ft, fb)), Some((lt, lb))) = (first, prev) {
        push_join(out, a, lt, lb, ft, fb, c, feather);
    }
}

fn push_join(
    out: &mut TessellatedCanvas,
    ct: Vec2,
    pt: Vec2,
    pb: Vec2,
    nt: Vec2,
    nb: Vec2,
    c: [f32; 4],
    feather: f32,
) {
    let b = out.vertices.len() as u32;
    out.vertices.extend_from_slice(&[
        vtx([ct.x, ct.y], c, 0.0, feather),
        vtx([pt.x, pt.y], c, 1.0, feather),
        vtx([nt.x, nt.y], c, 1.0, feather),
        vtx([pb.x, pb.y], c, -1.0, feather),
        vtx([nb.x, nb.y], c, -1.0, feather),
    ]);
    out.indices
        .extend_from_slice(&[b, b + 1, b + 2, b, b + 3, b + 4]);
}

fn for_each_dash_segment(
    pts: &[Vec2],
    closed: bool,
    dash: f32,
    gap: f32,
    cur: &mut Vec<Vec2>,
    mut emit: impl FnMut(&[Vec2]),
) {
    let period = (dash + gap).max(1e-3);
    let dash = clamp_f32(dash, 1e-4, period);
    cur.clear();
    let (mut dist, mut steps) = (0.0f32, 0usize);
    let flush = |cur: &mut Vec<Vec2>, emit: &mut dyn FnMut(&[Vec2])| {
        if cur.len() >= 2 {
            emit(cur.as_slice());
        }
        cur.clear();
    };
    for i in 0..if closed { pts.len() } else { pts.len() - 1 } {
        if steps >= MAX_DASH_SEGMENTS {
            break;
        }
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let d = b - a;
        let len = d.length();
        if !len.is_finite() || len <= 1e-4 {
            continue;
        }
        let mut cursor = 0.0f32;
        let lim =
            (((len / period).ceil() as usize).saturating_mul(2) + 2).min(MAX_DASH_SEGMENTS - steps);
        for _ in 0..lim {
            if cursor >= len - 1e-4 {
                break;
            }
            steps += 1;
            let phase = dist.rem_euclid(period);
            let on = phase < dash;
            let step = (if on { dash - phase } else { period - phase })
                .min(len - cursor)
                .max(1e-4);
            let (t0, t1) = (cursor / len, (cursor + step).min(len) / len);
            let p0 = Vec2::new(a.x + d.x * t0, a.y + d.y * t0);
            let p1 = Vec2::new(a.x + d.x * t1, a.y + d.y * t1);
            if on {
                if cur.last().is_none_or(|&l| (l - p0).length() > 1e-3) {
                    flush(cur, &mut emit);
                    cur.push(p0);
                }
                cur.push(p1);
            } else {
                flush(cur, &mut emit);
            }
            cursor += step;
            dist += step;
        }
    }
    flush(cur, &mut emit);
}

#[inline]
fn fin(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

type TessCacheKey = (u64, u32, u32, u32);
const MAX_SPARE_TESSELLATIONS: usize = 72;

#[derive(Default)]
pub struct CanvasStore {
    entries: AHashMap<NodeId, (u64, CanvasContent)>,
    cache: AHashMap<NodeId, (TessCacheKey, Arc<TessellatedCanvas>)>,
    spare: Vec<TessellatedCanvas>,
    scratch: CanvasScratch,
    next_rev: u64,
}

impl CanvasStore {
    fn recycle_arc(&mut self, arc: Arc<TessellatedCanvas>) {
        if self.spare.len() >= MAX_SPARE_TESSELLATIONS {
            return;
        }
        if let Ok(mut tess) = Arc::try_unwrap(arc) {
            tess.vertices.clear();
            tess.indices.clear();
            tess.glows.clear();
            self.spare.push(tess);
        }
    }

    pub fn set(&mut self, node: NodeId, content: CanvasContent) {
        self.next_rev = self.next_rev.wrapping_add(1).max(1);
        self.entries.insert(node, (self.next_rev, content));
    }
    pub fn update_in_place(&mut self, node: NodeId, f: impl FnOnce(&mut CanvasContent)) {
        self.next_rev = self.next_rev.wrapping_add(1).max(1);
        let entry = self
            .entries
            .entry(node)
            .or_insert_with(|| (0, CanvasContent::default()));
        entry.0 = self.next_rev;
        f(&mut entry.1);
    }
    pub fn get(&self, node: NodeId) -> Option<&CanvasContent> {
        self.entries.get(&node).map(|(_, c)| c)
    }
    pub fn remove(&mut self, node: NodeId) {
        self.entries.remove(&node);
        if let Some((_, old)) = self.cache.remove(&node) {
            self.recycle_arc(old);
        }
    }

    pub fn get_or_tessellate(
        &mut self,
        node: NodeId,
        origin: LogicalPoint,
        scale: ScaleFactor,
    ) -> Option<Arc<TessellatedCanvas>> {
        let (rev, content) = self.entries.get(&node)?;
        let key = (
            *rev,
            fin(origin.x.0).to_bits(),
            fin(origin.y.0).to_bits(),
            scale.value().to_bits(),
        );
        if let Some((ck, cached)) = self.cache.get(&node)
            && *ck == key
        {
            return Some(Arc::clone(cached));
        }
        let mut tess = self.spare.pop().unwrap_or_default();
        build_tessellated_canvas_with_scratch(&mut tess, content, origin, scale, &mut self.scratch);
        let arc = Arc::new(tess);
        if let Some((_, old)) = self.cache.insert(node, (key, Arc::clone(&arc))) {
            self.recycle_arc(old);
        }
        Some(arc)
    }
}
