use crate::{
    canvas::{
        BarInstance, CanvasContent, CanvasLayer, ColoredMesh, ColoredVertex, DiscInstance,
        PolylineLayer,
    },
    color::Color,
    controls::plot::{
        scale::{AxisScale, NiceScale, PlotRect},
        viewport::PlotViewport,
    },
    math::{LogicalPoint, clamp_f32, px},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeriesKind {
    Line,
    Area,
    Step,
    Bar,
    StackedDivergenceBar,
    ScatterMarkers,
    RefLine,
    RefBand,
    TipGlow,
}

#[derive(Clone, Copy, Debug)]
pub struct SeriesData<'a> {
    pub kind: SeriesKind,
    pub xs: &'a [f64],
    pub ys: &'a [f64],
    pub aux: &'a [f64],
    pub color: Color,
    pub secondary_color: Option<Color>,
    pub stroke_w: f32,
}

impl<'a> SeriesData<'a> {
    pub const fn line(xs: &'a [f64], ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::Line,
            xs,
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 1.5,
        }
    }

    pub const fn area(xs: &'a [f64], ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::Area,
            xs,
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 1.5,
        }
    }

    pub const fn step(xs: &'a [f64], ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::Step,
            xs,
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 1.5,
        }
    }

    pub const fn bar(xs: &'a [f64], ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::Bar,
            xs,
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 1.0,
        }
    }

    pub const fn stacked_divergence(
        xs: &'a [f64],
        ys: &'a [f64],
        aux: &'a [f64],
        pos_color: Color,
        neg_color: Color,
    ) -> Self {
        Self {
            kind: SeriesKind::StackedDivergenceBar,
            xs,
            ys,
            aux,
            color: pos_color,
            secondary_color: Some(neg_color),
            stroke_w: 1.0,
        }
    }

    pub const fn scatter(xs: &'a [f64], ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::ScatterMarkers,
            xs,
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 3.0,
        }
    }

    pub const fn ref_line(ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::RefLine,
            xs: &[],
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 1.0,
        }
    }

    pub const fn ref_band(ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::RefBand,
            xs: &[],
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 1.0,
        }
    }

    pub const fn tip_glow(xs: &'a [f64], ys: &'a [f64], color: Color) -> Self {
        Self {
            kind: SeriesKind::TipGlow,
            xs,
            ys,
            aux: &[],
            color,
            secondary_color: None,
            stroke_w: 3.0,
        }
    }

    pub const fn with_secondary_color(mut self, color: Color) -> Self {
        self.secondary_color = Some(color);
        self
    }

    pub const fn with_stroke_w(mut self, stroke_w: f32) -> Self {
        self.stroke_w = stroke_w;
        self
    }

    pub const fn with_aux(mut self, aux: &'a [f64]) -> Self {
        self.aux = aux;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct LayerPool {
    points: Vec<Vec<LogicalPoint>>,
    bars: Vec<Vec<BarInstance>>,
    discs: Vec<Vec<DiscInstance>>,
    vertices: Vec<Vec<ColoredVertex>>,
    indices: Vec<Vec<u32>>,
    layers: Vec<CanvasLayer>,
}

impl LayerPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn recycle(&mut self, mut content: CanvasContent) {
        for layer in content.layers.drain(..) {
            match layer {
                CanvasLayer::Polyline(mut p) => {
                    p.points.clear();
                    self.points.push(p.points);
                }
                CanvasLayer::Bars(mut b) => {
                    b.clear();
                    self.bars.push(b);
                }
                CanvasLayer::Discs(mut d) => {
                    d.clear();
                    self.discs.push(d);
                }
                CanvasLayer::Mesh(mut m) => {
                    m.vertices.clear();
                    m.indices.clear();
                    self.vertices.push(m.vertices);
                    self.indices.push(m.indices);
                }
                CanvasLayer::Arc(_) | CanvasLayer::ActiveGlow(_) => {}
            }
        }
        if content.layers.capacity() >= self.layers.capacity() {
            self.layers = content.layers;
        }
    }

    pub fn take_points(&mut self, cap: usize) -> Vec<LogicalPoint> {
        let mut buf = self.points.pop().unwrap_or_default();
        buf.clear();
        if buf.capacity() < cap {
            buf.reserve(cap - buf.len());
        }
        buf
    }

    pub fn take_bars(&mut self, cap: usize) -> Vec<BarInstance> {
        let mut buf = self.bars.pop().unwrap_or_default();
        buf.clear();
        if buf.capacity() < cap {
            buf.reserve(cap - buf.len());
        }
        buf
    }

    pub fn take_discs(&mut self, cap: usize) -> Vec<DiscInstance> {
        let mut buf = self.discs.pop().unwrap_or_default();
        buf.clear();
        if buf.capacity() < cap {
            buf.reserve(cap - buf.len());
        }
        buf
    }

    pub fn take_mesh(&mut self, vert_cap: usize, idx_cap: usize) -> ColoredMesh {
        let mut vertices = self.vertices.pop().unwrap_or_default();
        let mut indices = self.indices.pop().unwrap_or_default();
        vertices.clear();
        indices.clear();
        if vertices.capacity() < vert_cap {
            vertices.reserve(vert_cap - vertices.len());
        }
        if indices.capacity() < idx_cap {
            indices.reserve(idx_cap - indices.len());
        }
        ColoredMesh { vertices, indices }
    }

    pub fn take_layers(&mut self, cap: usize) -> Vec<CanvasLayer> {
        let mut layers = std::mem::take(&mut self.layers);
        layers.clear();
        if layers.capacity() < cap {
            layers.reserve(cap - layers.len());
        }
        layers
    }

    pub fn pooled_buffers(&self) -> usize {
        self.points.len()
            + self.bars.len()
            + self.discs.len()
            + self.vertices.len()
            + self.indices.len()
    }
}

fn push_segment(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    a: (f32, f32),
    b: (f32, f32),
    color: Color,
    dash: Option<(f32, f32)>,
) {
    let mut pts = pool.take_points(2);
    pts.push(LogicalPoint::new(px(a.0), px(a.1)));
    pts.push(LogicalPoint::new(px(b.0), px(b.1)));
    let mut line = PolylineLayer::new(pts, px(1.0), color);
    if let Some((d, g)) = dash {
        line = line.with_dash(d, g);
    }
    content.push_polyline(line);
}

pub fn push_horizontal_grid(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    tick_ys: &[f32],
    color: Color,
    dashed: bool,
) {
    if !rect.is_valid() {
        return;
    }
    let dash = dashed.then_some((2.0, 3.0));
    for &y in tick_ys {
        if y.is_finite() {
            push_segment(
                content,
                pool,
                (rect.x, y),
                (rect.x + rect.width, y),
                color,
                dash,
            );
        }
    }
}

pub fn push_vertical_grid(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    tick_xs: &[f32],
    color: Color,
    dashed: bool,
) {
    if !rect.is_valid() {
        return;
    }
    let dash = dashed.then_some((2.0, 3.0));
    for &x in tick_xs {
        if x.is_finite() {
            push_segment(
                content,
                pool,
                (x, rect.y),
                (x, rect.y + rect.height),
                color,
                dash,
            );
        }
    }
}

pub fn push_vertical_crosshair(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    x: f32,
    color: Color,
) {
    if rect.is_valid() && x.is_finite() {
        push_segment(
            content,
            pool,
            (x, rect.y),
            (x, rect.y + rect.height),
            color,
            Some((4.0, 3.0)),
        );
    }
}

fn series_visible_range(xs: &[f64], len: usize, viewport: PlotViewport) -> std::ops::Range<usize> {
    if len == 0 {
        return 0..0;
    }
    let slice = &xs[..len];
    if len >= 2 && slice[0] > slice[len - 1] {
        0..len
    } else {
        viewport.visible_slice_range(slice)
    }
}

fn estimate_bar_width(
    xs: &[f64],
    range: std::ops::Range<usize>,
    viewport: PlotViewport,
    rect: PlotRect,
) -> f32 {
    let count = range.len();
    if count <= 1 {
        return clamp_f32(rect.width * 0.12, 2.0, 28.0);
    }
    let first_x = viewport.x_to_px(xs[range.start], rect);
    let last_x = viewport.x_to_px(xs[range.end - 1], rect);
    let avg_step = ((last_x - first_x).abs() / (count - 1) as f32).max(1.0);
    clamp_f32(avg_step * 0.68, 1.0, 28.0)
}

fn flush_line_run(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    run: &mut Vec<LogicalPoint>,
    stroke_w: f32,
    color: Color,
) {
    if run.len() >= 2 {
        let next = pool.take_points(0);
        let pts = std::mem::replace(run, next);
        content.push_polyline(PolylineLayer::new(pts, px(stroke_w), color));
    } else {
        run.clear();
    }
}

fn flush_area_run(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    run: &mut Vec<LogicalPoint>,
    base_y: f32,
    stroke_w: f32,
    color: Color,
    top_col: Color,
) {
    if run.len() >= 2 {
        let bot_col = color.with_opacity(0.0);
        let mut mesh = pool.take_mesh(run.len() * 2, (run.len() - 1) * 6);
        for p in run.iter() {
            mesh.vertices
                .push(ColoredVertex::new(p.x.0, p.y.0, top_col));
            mesh.vertices
                .push(ColoredVertex::new(p.x.0, base_y, bot_col));
        }
        for i in 0..run.len() - 1 {
            let b = (i * 2) as u32;
            mesh.indices
                .extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
        }
        content.push_mesh(mesh);
        let next = pool.take_points(0);
        let pts = std::mem::replace(run, next);
        content.push_polyline(PolylineLayer::new(pts, px(stroke_w), color));
    } else {
        run.clear();
    }
}

fn build_line_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let len = s.xs.len().min(s.ys.len());
    let range = series_visible_range(s.xs, len, viewport);
    if range.is_empty() {
        return;
    }
    let stroke_w = clamp_f32(s.stroke_w, 0.5, 12.0);
    let mut run = pool.take_points(range.len());
    for i in range {
        let (x, y) = (s.xs[i], s.ys[i]);
        if x.is_finite() && y.is_finite() {
            let px_x = viewport.x_to_px(x, rect);
            let px_y = rect.value_to_y(y, y_scale.min, y_scale.max, y_scale.scale);
            run.push(LogicalPoint::new(px(px_x), px(px_y)));
        } else {
            flush_line_run(content, pool, &mut run, stroke_w, s.color);
        }
    }
    flush_line_run(content, pool, &mut run, stroke_w, s.color);
    if run.capacity() > 0 {
        pool.points.push(run);
    }
}

fn build_area_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let len = s.xs.len().min(s.ys.len());
    let range = series_visible_range(s.xs, len, viewport);
    if range.is_empty() {
        return;
    }
    let stroke_w = clamp_f32(s.stroke_w, 0.5, 12.0);
    let base_y = match s.aux.first().copied().filter(|v| v.is_finite()) {
        Some(b) => rect.value_to_y(b, y_scale.min, y_scale.max, y_scale.scale),
        None => rect.y + rect.height,
    };
    let top_col = s
        .secondary_color
        .unwrap_or_else(|| s.color.with_opacity(0.22));
    let mut run = pool.take_points(range.len());
    for i in range {
        let (x, y) = (s.xs[i], s.ys[i]);
        if x.is_finite() && y.is_finite() {
            let px_x = viewport.x_to_px(x, rect);
            let px_y = rect.value_to_y(y, y_scale.min, y_scale.max, y_scale.scale);
            run.push(LogicalPoint::new(px(px_x), px(px_y)));
        } else {
            flush_area_run(content, pool, &mut run, base_y, stroke_w, s.color, top_col);
        }
    }
    flush_area_run(content, pool, &mut run, base_y, stroke_w, s.color, top_col);
    if run.capacity() > 0 {
        pool.points.push(run);
    }
}

fn build_step_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let len = s.xs.len().min(s.ys.len());
    let range = series_visible_range(s.xs, len, viewport);
    if range.is_empty() {
        return;
    }
    let stroke_w = clamp_f32(s.stroke_w, 0.5, 12.0);
    let mut run = pool.take_points(range.len() * 2);
    for i in range {
        let (x, y) = (s.xs[i], s.ys[i]);
        if x.is_finite() && y.is_finite() {
            let px_x = viewport.x_to_px(x, rect);
            let px_y = rect.value_to_y(y, y_scale.min, y_scale.max, y_scale.scale);
            if let Some(&prev) = run.last() {
                run.push(LogicalPoint::new(px(px_x), prev.y));
            }
            run.push(LogicalPoint::new(px(px_x), px(px_y)));
        } else {
            flush_line_run(content, pool, &mut run, stroke_w, s.color);
        }
    }
    flush_line_run(content, pool, &mut run, stroke_w, s.color);
    if run.capacity() > 0 {
        pool.points.push(run);
    }
}

fn build_bar_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let len = s.xs.len().min(s.ys.len());
    let range = series_visible_range(s.xs, len, viewport);
    if range.is_empty() {
        return;
    }
    let base_val = if y_scale.scale == AxisScale::Linear && y_scale.min <= 0.0 && y_scale.max >= 0.0
    {
        0.0
    } else {
        y_scale.min
    };
    let base_y = rect.value_to_y(base_val, y_scale.min, y_scale.max, y_scale.scale);
    let bar_w = estimate_bar_width(s.xs, range.clone(), viewport, rect);
    let neg_col = s.secondary_color.unwrap_or(s.color);
    let mut bars = pool.take_bars(range.len());
    for i in range {
        let (x, y) = (s.xs[i], s.ys[i]);
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        let x_px = viewport.x_to_px(x, rect);
        let y_px = rect.value_to_y(y, y_scale.min, y_scale.max, y_scale.scale);
        let col = if y < base_val { neg_col } else { s.color };
        bars.push(BarInstance::volume_bar(x_px, bar_w, y_px, base_y, col));
    }
    if !bars.is_empty() {
        content.push_bars(bars);
    } else if bars.capacity() > 0 {
        pool.bars.push(bars);
    }
}

fn build_stacked_divergence_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let len = s.xs.len().min(s.ys.len().max(s.aux.len()));
    let range = series_visible_range(s.xs, len, viewport);
    if range.is_empty() {
        return;
    }
    let bar_w = estimate_bar_width(s.xs, range.clone(), viewport, rect);
    let neg_col = s.secondary_color.unwrap_or(s.color);
    let mut bars = pool.take_bars(range.len() * 2);
    for i in range {
        let x = s.xs[i];
        if !x.is_finite() {
            continue;
        }
        let x_px = viewport.x_to_px(x, rect);
        let mut pos_top = 0.0f64;
        let mut neg_bot = 0.0f64;
        let components = [
            (s.ys.get(i).copied(), s.color),
            (s.aux.get(i).copied(), neg_col),
        ];
        for (val_opt, col) in components {
            let Some(v) = val_opt.filter(|v| v.is_finite() && *v != 0.0) else {
                continue;
            };
            if v > 0.0 {
                let y0 = rect.value_to_y(pos_top, y_scale.min, y_scale.max, y_scale.scale);
                pos_top += v;
                let y1 = rect.value_to_y(pos_top, y_scale.min, y_scale.max, y_scale.scale);
                bars.push(BarInstance::volume_bar(x_px, bar_w, y1, y0, col));
            } else {
                let y0 = rect.value_to_y(neg_bot, y_scale.min, y_scale.max, y_scale.scale);
                neg_bot += v;
                let y1 = rect.value_to_y(neg_bot, y_scale.min, y_scale.max, y_scale.scale);
                let c = if col == s.color { neg_col } else { col };
                bars.push(BarInstance::volume_bar(x_px, bar_w, y0, y1, c));
            }
        }
    }
    if !bars.is_empty() {
        content.push_bars(bars);
    } else if bars.capacity() > 0 {
        pool.bars.push(bars);
    }
}

fn build_scatter_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let len = s.xs.len().min(s.ys.len());
    let range = series_visible_range(s.xs, len, viewport);
    if range.is_empty() {
        return;
    }
    let radius = clamp_f32(
        if s.stroke_w.is_finite() && s.stroke_w > 0.0 {
            s.stroke_w
        } else {
            3.0
        },
        1.0,
        16.0,
    );
    let mut discs = pool.take_discs(range.len());
    for i in range {
        let (x, y) = (s.xs[i], s.ys[i]);
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        let px_x = viewport.x_to_px(x, rect);
        let px_y = rect.value_to_y(y, y_scale.min, y_scale.max, y_scale.scale);
        discs.push(DiscInstance::new(
            LogicalPoint::new(px(px_x), px(px_y)),
            radius,
            s.color,
        ));
    }
    if !discs.is_empty() {
        content.push_discs(discs);
    } else if discs.capacity() > 0 {
        pool.discs.push(discs);
    }
}

fn build_ref_line_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let stroke_w = clamp_f32(s.stroke_w, 0.5, 6.0);
    for &y in s.ys {
        if !y.is_finite() {
            continue;
        }
        let py = rect.value_to_y(y, y_scale.min, y_scale.max, y_scale.scale);
        let mut pts = pool.take_points(2);
        pts.push(LogicalPoint::new(px(rect.x), px(py)));
        pts.push(LogicalPoint::new(px(rect.x + rect.width), px(py)));
        content.push_polyline(PolylineLayer::new(pts, px(stroke_w), s.color).with_dash(4.0, 3.0));
    }
}

fn build_ref_band_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let Some(&y0) = s.ys.first().filter(|v| v.is_finite()) else {
        return;
    };
    let Some(&y1) =
        s.ys.get(1)
            .or_else(|| s.aux.first())
            .filter(|v| v.is_finite())
    else {
        return;
    };
    let py0 = rect.value_to_y(y0, y_scale.min, y_scale.max, y_scale.scale);
    let py1 = rect.value_to_y(y1, y_scale.min, y_scale.max, y_scale.scale);
    let top = py0.min(py1);
    let bot = py0.max(py1);
    let top_col = s.color;
    let bot_col = s.secondary_color.unwrap_or(s.color);
    let mut mesh = pool.take_mesh(4, 6);
    mesh.vertices.push(ColoredVertex::new(rect.x, top, top_col));
    mesh.vertices
        .push(ColoredVertex::new(rect.x + rect.width, top, top_col));
    mesh.vertices
        .push(ColoredVertex::new(rect.x + rect.width, bot, bot_col));
    mesh.vertices.push(ColoredVertex::new(rect.x, bot, bot_col));
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    content.push_mesh(mesh);
}

fn build_tip_glow_series(
    content: &mut CanvasContent,
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: &NiceScale,
    s: &SeriesData<'_>,
) {
    let len = s.xs.len().min(s.ys.len());
    let range = series_visible_range(s.xs, len, viewport);
    let last_pt = range.rev().find_map(|i| {
        let (x, y) = (s.xs[i], s.ys[i]);
        (x.is_finite() && y.is_finite()).then(|| {
            LogicalPoint::new(
                px(viewport.x_to_px(x, rect)),
                px(rect.value_to_y(y, y_scale.min, y_scale.max, y_scale.scale)),
            )
        })
    });
    let Some(pt) = last_pt else {
        return;
    };
    let core_r = clamp_f32(
        if s.stroke_w.is_finite() && s.stroke_w > 0.0 {
            s.stroke_w
        } else {
            3.0
        },
        1.5,
        10.0,
    );
    let halo_col = s
        .secondary_color
        .unwrap_or_else(|| s.color.with_opacity(0.24));
    let mut discs = pool.take_discs(2);
    discs.push(DiscInstance::new(pt, core_r * 2.4, halo_col));
    discs.push(DiscInstance::new(pt, core_r, s.color));
    content.push_discs(discs);
}

pub fn build_series_canvas(
    pool: &mut LayerPool,
    rect: PlotRect,
    viewport: PlotViewport,
    y_scale: NiceScale,
    series: &[SeriesData<'_>],
) -> CanvasContent {
    let layers = pool.take_layers(series.len() * 2);
    let mut content = CanvasContent { layers, version: 1 };
    if !rect.is_valid() {
        return content;
    }
    for s in series {
        match s.kind {
            SeriesKind::Line => build_line_series(&mut content, pool, rect, viewport, &y_scale, s),
            SeriesKind::Area => build_area_series(&mut content, pool, rect, viewport, &y_scale, s),
            SeriesKind::Step => build_step_series(&mut content, pool, rect, viewport, &y_scale, s),
            SeriesKind::Bar => build_bar_series(&mut content, pool, rect, viewport, &y_scale, s),
            SeriesKind::StackedDivergenceBar => {
                build_stacked_divergence_series(&mut content, pool, rect, viewport, &y_scale, s)
            }
            SeriesKind::ScatterMarkers => {
                build_scatter_series(&mut content, pool, rect, viewport, &y_scale, s)
            }
            SeriesKind::RefLine => build_ref_line_series(&mut content, pool, rect, &y_scale, s),
            SeriesKind::RefBand => build_ref_band_series(&mut content, pool, rect, &y_scale, s),
            SeriesKind::TipGlow => {
                build_tip_glow_series(&mut content, pool, rect, viewport, &y_scale, s)
            }
        }
    }
    content
}
