use std::{path::Path, sync::Arc};

use bytemuck::{Pod, Zeroable};
use bytes::Bytes;

use crate::{color::premultiply_linear_srgba8, error::RenderError};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuClipEntry {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub parent: i32,
    pub motion_id: u32,
    pub pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct EffectQuad {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub fills: [[f32; 4]; 2],
    pub border_shadow: [[f32; 4]; 2],
    pub metrics: [f32; 6],
    pub meta: [u32; 6],
}

impl EffectQuad {
    pub fn solid(rect: [f32; 4], radii: [f32; 4], color: [f32; 4], clip_id: u32, mid: u32) -> Self {
        Self {
            rect,
            radii,
            fills: [color, [0.0; 4]],
            meta: [0, clip_id, mid, 0, 0, 0],
            ..Default::default()
        }
    }

    pub const fn flags(self) -> u32 {
        self.meta[3]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct BackdropBlurItem {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub blur_px: f32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TexQuad {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub radii: [f32; 4],
    pub meta: [u32; 4],
}

impl TexQuad {
    pub const MODE_MASK: u32 = 0;
    pub const MODE_COLOR: u32 = 1;
    pub const MODE_IMAGE: u32 = 2;

    pub fn glyph(
        pos: [f32; 2],
        uv_px: [u16; 4],
        atlas_sz: f32,
        color: [f32; 4],
        clip_id: u32,
        motion_id: u32,
        is_color: bool,
    ) -> Self {
        let inv = 1.0 / atlas_sz.max(1.0);
        let [ax, ay, aw, ah] = uv_px.map(f32::from);
        Self {
            rect: [pos[0], pos[1], aw, ah],
            uv: [ax * inv, ay * inv, (ax + aw) * inv, (ay + ah) * inv],
            color,
            radii: [0.0; 4],
            meta: [
                clip_id,
                motion_id,
                if is_color {
                    Self::MODE_COLOR
                } else {
                    Self::MODE_MASK
                },
                0,
            ],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuBrandLoader {
    pub rect: [f32; 4],
    pub opacity: f32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub variant: u32,
}

const _: () = assert!(std::mem::size_of::<GpuBrandLoader>() == 32);

pub const MICRO_CANVAS_MAX_VERTS: usize = 256;
pub const MICRO_CANVAS_MAX_INDICES: usize = 384;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuCanvasVertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
    pub aa_coord: f32,
    pub aa_feather: f32,
    pub meta_idx: u32,
}

const _: () = assert!(core::mem::size_of::<GpuCanvasVertex>() == 36);

pub fn compute_vertex_bounds(vertices: &[GpuCanvasVertex]) -> [f32; 4] {
    if vertices.is_empty() {
        return [0.0; 4];
    }
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for v in vertices {
        if v.pos[0].is_finite() && v.pos[1].is_finite() {
            min_x = min_x.min(v.pos[0]);
            min_y = min_y.min(v.pos[1]);
            max_x = max_x.max(v.pos[0]);
            max_y = max_y.max(v.pos[1]);
        }
    }
    if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite() {
        [
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        ]
    } else {
        [0.0; 4]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuCanvasGlow {
    pub bounds: [f32; 4],
    pub color: [f32; 4],
    pub geom_a: [f32; 4],
    pub geom_b: [f32; 4],
    pub geom_c: [f32; 4],
    pub falloff: [f32; 4],
    pub kind: u32,
    pub clip_id: u32,
    pub motion_id: u32,
    pub max_r: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuMotionSlot {
    pub affine_row0: [f32; 4],
    pub affine_row1: [f32; 4],
    pub color_override: [f32; 4],
    pub border_override: [f32; 4],
    pub rect_override: [f32; 4],
    pub params: [f32; 4],
}

impl Default for GpuMotionSlot {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl GpuMotionSlot {
    pub const IDENTITY: Self = Self {
        affine_row0: [1.0, 0.0, 0.0, 0.0],
        affine_row1: [0.0, 1.0, 0.0, 0.0],
        color_override: [0.0; 4],
        border_override: [0.0; 4],
        rect_override: [0.0; 4],
        params: [1.0, 0.0, 0.0, 0.0],
    };

    pub fn without_paint_overrides(mut self) -> Self {
        self.affine_row0[3] = 0.0;
        (
            self.color_override,
            self.border_override,
            self.rect_override,
            self.params,
        ) = (
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [self.params[0], 0.0, 0.0, 0.0],
        );
        self
    }

    pub fn without_opacity(mut self) -> Self {
        self.params[0] = 1.0;
        self
    }

    pub fn without_opacity_and_overrides(mut self) -> Self {
        self.affine_row0[3] = 0.0;
        (
            self.color_override,
            self.border_override,
            self.rect_override,
            self.params,
        ) = ([0.0; 4], [0.0; 4], [0.0; 4], [1.0, 0.0, 0.0, 0.0]);
        self
    }

    pub fn custom_scalar(&self) -> f32 {
        self.affine_row0[3]
    }

    pub fn has_rect_override(&self) -> bool {
        self.params[3] > 0.5
    }

    pub fn opacity(&self) -> f32 {
        self.params[0]
    }

    pub fn affine_raw(&self) -> [f32; 6] {
        [
            self.affine_row0[0],
            self.affine_row0[1],
            self.affine_row0[2],
            self.affine_row1[0],
            self.affine_row1[1],
            self.affine_row1[2],
        ]
    }

    pub fn is_affine_identity_raw(m: [f32; 6]) -> bool {
        (m[0] - 1.0).abs() < 1e-6
            && m[1].abs() < 1e-6
            && m[2].abs() < 1e-6
            && m[3].abs() < 1e-6
            && (m[4] - 1.0).abs() < 1e-6
            && m[5].abs() < 1e-6
    }

    pub fn is_affine_translation_only_raw(m: [f32; 6]) -> bool {
        (m[0] - 1.0).abs() < 1e-6
            && m[1].abs() < 1e-6
            && m[3].abs() < 1e-6
            && (m[4] - 1.0).abs() < 1e-6
    }

    pub fn transform_rect_with_raw(rect: [f32; 4], m: [f32; 6]) -> [f32; 4] {
        let (x, y, w, h) = (rect[0], rect[1], rect[2], rect[3]);
        let corners = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)];
        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (cx, cy) in corners {
            let px = m[0] * cx + m[1] * cy + m[2];
            let py = m[3] * cx + m[4] * cy + m[5];
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        [
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Bytes,
}

impl DecodedImage {
    fn checked(width: u32, height: u32, pixels: Bytes) -> Self {
        let ok = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            == Some(pixels.len());
        if ok {
            Self {
                width,
                height,
                pixels,
            }
        } else {
            Self {
                width: 0,
                height: 0,
                pixels: Bytes::new(),
            }
        }
    }

    pub fn from_srgb_rgba8(width: u32, height: u32, mut rgba: Vec<u8>) -> Self {
        premultiply_linear_srgba8(&mut rgba);
        Self::checked(width, height, Bytes::from(rgba))
    }

    pub fn from_linear_premul_srgba8(width: u32, height: u32, pixels: Bytes) -> Self {
        Self::checked(width, height, pixels)
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }
}

#[derive(Clone, Debug, Default)]
pub struct TessellatedCanvas {
    pub vertices: Vec<GpuCanvasVertex>,
    pub indices: Vec<u32>,
    pub glows: Vec<GpuCanvasGlow>,
    pub bounds: [f32; 4],
}

impl TessellatedCanvas {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn has_content(&self) -> bool {
        !self.indices.is_empty() || !self.glows.is_empty()
    }

    pub fn is_micro_batchable(&self) -> bool {
        !self.indices.is_empty()
            && self.vertices.len() <= MICRO_CANVAS_MAX_VERTS
            && self.indices.len() <= MICRO_CANVAS_MAX_INDICES
    }
}

#[derive(Clone, Debug)]
pub struct CanvasDrawItem {
    pub clip_id: u32,
    pub motion_id: u32,
    pub bounds: [f32; 4],
    pub tess: Arc<TessellatedCanvas>,
}

impl CanvasDrawItem {
    pub fn effective_bounds(&self) -> [f32; 4] {
        if self.bounds[2].is_finite()
            && self.bounds[3].is_finite()
            && (self.bounds[2] > 0.0 || self.bounds[3] > 0.0)
        {
            self.bounds
        } else if self.tess.bounds[2].is_finite()
            && self.tess.bounds[3].is_finite()
            && (self.tess.bounds[2] > 0.0 || self.tess.bounds[3] > 0.0)
        {
            self.tess.bounds
        } else {
            compute_vertex_bounds(&self.tess.vertices)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexSource {
    Atlas(u16),
    Image(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RenderBatch {
    Quads {
        start: u32,
        count: u32,
    },
    TexQuads {
        start: u32,
        count: u32,
        source: TexSource,
    },
    Canvas(u32),
    CanvasBatch {
        order_start: u32,
        order_count: u32,
    },
    CanvasGlows {
        start: u32,
        count: u32,
    },
    BackdropBlur(u32),
    BrandLoaders {
        start: u32,
        count: u32,
    },
    PushLayer {
        bounds: [f32; 4],
        opacity: f32,
        clip_id: u32,
        motion_id: u32,
    },
    PopLayer,
}

#[derive(Clone, Copy, Debug)]
pub struct FramePacket<'a> {
    pub viewport_px: [u32; 2],
    pub clear_color_linear: [f32; 4],
    pub generation: u64,
    pub clips: &'a [GpuClipEntry],
    pub quads: &'a [EffectQuad],
    pub tex_quads: &'a [TexQuad],
    pub canvases: &'a [CanvasDrawItem],
    pub canvas_glows: &'a [GpuCanvasGlow],
    pub images: &'a [(ResourceId, Arc<DecodedImage>)],
    pub backdrop_blurs: &'a [BackdropBlurItem],
    pub brand_loaders: &'a [GpuBrandLoader],
    pub items: &'a [RenderBatch],
    pub motion_slots: &'a [GpuMotionSlot],
    pub motion_affine_animated: &'a [bool],
    pub motion_affine_groups: &'a [u32],
    pub motion_generation: u64,
}

impl Default for FramePacket<'_> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<'a> FramePacket<'a> {
    pub const fn empty() -> Self {
        Self {
            viewport_px: [1, 1],
            clear_color_linear: [0.0, 0.0, 0.0, 1.0],
            generation: 0,
            clips: &[],
            quads: &[],
            tex_quads: &[],
            canvases: &[],
            canvas_glows: &[],
            images: &[],
            backdrop_blurs: &[],
            brand_loaders: &[],
            items: &[],
            motion_slots: &[],
            motion_affine_animated: &[],
            motion_affine_groups: &[],
            motion_generation: 0,
        }
    }

    pub fn motion_slot(&self, id: u32) -> GpuMotionSlot {
        self.motion_slots
            .get(id as usize)
            .copied()
            .unwrap_or(GpuMotionSlot::IDENTITY)
    }

    pub fn is_motion_affine_animated(&self, id: u32) -> bool {
        self.motion_affine_animated
            .get(id as usize)
            .copied()
            .unwrap_or(false)
    }

    pub fn motion_affine_group(&self, id: u32) -> u32 {
        self.motion_affine_groups
            .get(id as usize)
            .copied()
            .unwrap_or_else(|| {
                if self.is_motion_affine_animated(id) {
                    id
                } else {
                    0
                }
            })
    }
}

#[derive(Clone, Debug)]
struct TileGrid<T> {
    heads: [u32; 64],
    nodes: Vec<(T, u32)>,
    mask: u64,
}

impl<T: Copy> Default for TileGrid<T> {
    fn default() -> Self {
        Self {
            heads: [u32::MAX; 64],
            nodes: Vec::new(),
            mask: 0,
        }
    }
}

impl<T: Copy> TileGrid<T> {
    fn clear(&mut self) {
        let mut bits = self.mask;
        while bits != 0 {
            self.heads[bits.trailing_zeros() as usize] = u32::MAX;
            bits &= bits - 1;
        }
        self.nodes.clear();
        self.mask = 0;
    }

    fn push(&mut self, mask: u64, val: T) {
        let mut bits = mask;
        while bits != 0 {
            let t = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let idx = self.nodes.len() as u32;
            self.nodes.push((val, self.heads[t]));
            self.heads[t] = idx;
        }
        self.mask |= mask;
    }

    fn any(&self, mask: u64, mut f: impl FnMut(T) -> bool) -> bool {
        let mut bits = self.mask & mask;
        while bits != 0 {
            let mut cur = self.heads[bits.trailing_zeros() as usize];
            bits &= bits - 1;
            while cur != u32::MAX {
                let (v, next) = self.nodes[cur as usize];
                if f(v) {
                    return true;
                }
                cur = next;
            }
        }
        false
    }
}

#[derive(Clone, Debug, Default)]
struct BatchScratch {
    quad_ranges: Vec<(u32, u32)>,
    quad_count: u32,
    tex_groups: Vec<(TexSource, u32, u32, u32)>,
    tex_slices: Vec<(u32, u32, u32)>,
    grid: TileGrid<([f32; 4], TexSource)>,
    canvas_indices: Vec<u32>,
    canvas_grid: TileGrid<[f32; 4]>,
    runs: Vec<[f32; 4]>,
}

#[derive(Clone, Debug, Default)]
pub struct BatchPlan {
    pub quads: Vec<EffectQuad>,
    pub tex_quads: Vec<TexQuad>,
    pub canvas_order: Vec<u32>,
    pub batches: Vec<RenderBatch>,
    pub draw_call_count: usize,
    pub canvas_batches_coalesced: u64,
    solid_quads: usize,
    glyph_quads: usize,
    scratch: BatchScratch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchMotion {
    Unset,
    Static,
    TranslateOnly,
    Affine(u32),
    Mixed,
}

#[inline(always)]
fn motion_info(packet: &FramePacket<'_>, mid: u32) -> (BatchMotion, [f32; 2], Option<[f32; 6]>) {
    if mid == 0 {
        return (BatchMotion::Static, [0.0, 0.0], None);
    }
    let grp = packet.motion_affine_group(mid);
    let Some(slot) = packet.motion_slots.get(mid as usize) else {
        let mode = if grp == 0 {
            BatchMotion::Static
        } else {
            BatchMotion::TranslateOnly
        };
        return (mode, [0.0, 0.0], None);
    };
    let m = slot.affine_raw();
    let is_trans = GpuMotionSlot::is_affine_translation_only_raw(m);
    let mode = if grp == 0 {
        BatchMotion::Static
    } else if !slot.has_rect_override() && is_trans {
        BatchMotion::TranslateOnly
    } else {
        BatchMotion::Affine(grp)
    };
    if is_trans {
        (mode, [m[2], m[5]], None)
    } else {
        (mode, [0.0, 0.0], Some(m))
    }
}

#[inline(always)]
fn apply_motion_rect(r: [f32; 4], tx: [f32; 2], affine: Option<[f32; 6]>) -> [f32; 4] {
    match affine {
        Some(m) => GpuMotionSlot::transform_rect_with_raw(r, m),
        None => [r[0] + tx[0], r[1] + tx[1], r[2], r[3]],
    }
}

#[inline(always)]
fn push_tex_slice(sc: &mut BatchScratch, source: TexSource, start: u32, count: u32) {
    if let Some((_, _, tail, total)) = sc.tex_groups.iter_mut().find(|(s, _, _, _)| *s == source) {
        let tail_slice = &mut sc.tex_slices[*tail as usize];
        if tail_slice.0 + tail_slice.1 == start {
            tail_slice.1 += count;
        } else {
            let slice_idx = sc.tex_slices.len() as u32;
            sc.tex_slices.push((start, count, u32::MAX));
            sc.tex_slices[*tail as usize].2 = slice_idx;
            *tail = slice_idx;
        }
        *total += count;
    } else {
        let slice_idx = sc.tex_slices.len() as u32;
        sc.tex_slices.push((start, count, u32::MAX));
        sc.tex_groups.push((source, slice_idx, slice_idx, count));
    }
}

impl BatchPlan {
    pub fn rebuild(&mut self, packet: &FramePacket<'_>) {
        self.quads.clear();
        self.tex_quads.clear();
        self.canvas_order.clear();
        self.batches.clear();
        self.draw_call_count = 0;
        self.canvas_batches_coalesced = 0;
        self.solid_quads = 0;
        self.glyph_quads = 0;
        self.quads.reserve(packet.quads.len());
        self.tex_quads.reserve(packet.tex_quads.len());
        self.canvas_order.reserve(packet.canvases.len());
        let (inv_w, inv_h) = (
            8.0 / packet.viewport_px[0].max(1) as f32,
            8.0 / packet.viewport_px[1].max(1) as f32,
        );
        let has_motion = packet.motion_slots.len() > 1
            || !packet.motion_affine_animated.is_empty()
            || !packet.motion_affine_groups.is_empty();
        let mut sc = std::mem::take(&mut self.scratch);
        let mut runs_buf = std::mem::take(&mut sc.runs);
        let mut tex_mode = BatchMotion::Unset;
        let mut canvas_mode = BatchMotion::Unset;
        sc.grid.nodes.reserve(packet.items.len());
        sc.canvas_grid.nodes.reserve(packet.canvases.len());
        let flush = |p: &mut Self,
                     sc: &mut BatchScratch,
                     tex_mode: &mut BatchMotion,
                     canvas_mode: &mut BatchMotion| {
            if sc.quad_count > 0 {
                let out_start = p.quads.len() as u32;
                for &(s, c) in &sc.quad_ranges {
                    let qsl = &packet.quads[s as usize..(s + c) as usize];
                    p.solid_quads += qsl.iter().filter(|q| q.flags() == 0).count();
                    p.quads.extend_from_slice(qsl);
                }
                p.batches.push(RenderBatch::Quads {
                    start: out_start,
                    count: sc.quad_count,
                });
                p.draw_call_count += 1;
                sc.quad_ranges.clear();
                sc.quad_count = 0;
            }
            for &(source, head, _, total) in &sc.tex_groups {
                let out_start = p.tex_quads.len() as u32;
                let mut cur = head;
                while cur != u32::MAX {
                    let (s, c, next) = sc.tex_slices[cur as usize];
                    p.tex_quads
                        .extend_from_slice(&packet.tex_quads[s as usize..(s + c) as usize]);
                    cur = next;
                }
                p.batches.push(RenderBatch::TexQuads {
                    start: out_start,
                    count: total,
                    source,
                });
                p.draw_call_count += 1;
            }
            sc.tex_groups.clear();
            sc.tex_slices.clear();
            sc.grid.clear();
            *tex_mode = BatchMotion::Unset;
            if !sc.canvas_indices.is_empty() {
                let order_start = p.canvas_order.len() as u32;
                let order_count = sc.canvas_indices.len() as u32;
                p.canvas_order.extend_from_slice(&sc.canvas_indices);
                p.batches.push(RenderBatch::CanvasBatch {
                    order_start,
                    order_count,
                });
                p.draw_call_count += 1;
                p.canvas_batches_coalesced += order_count.saturating_sub(1) as u64;
                sc.canvas_indices.clear();
                sc.canvas_grid.clear();
                *canvas_mode = BatchMotion::Unset;
            }
        };
        for &item in packet.items {
            match item {
                RenderBatch::Quads { start, count } => {
                    let mut cur = start;
                    let end = start + count;
                    let mut cached_mid = u32::MAX;
                    let mut cached_mode = BatchMotion::Static;
                    let mut cached_tx = [0.0f32; 2];
                    let mut cached_affine: Option<[f32; 6]> = None;
                    while cur < end {
                        if sc.grid.mask == 0 && sc.canvas_indices.is_empty() {
                            let rem = end - cur;
                            if let Some((s, c)) = sc.quad_ranges.last_mut()
                                && *s + *c == cur
                            {
                                *c += rem;
                            } else {
                                sc.quad_ranges.push((cur, rem));
                            }
                            sc.quad_count += rem;
                            break;
                        }
                        let q = &packet.quads[cur as usize];
                        let (next_mode, tx, affine) = if has_motion {
                            let mid = q.meta[2];
                            if mid != cached_mid {
                                cached_mid = mid;
                                (cached_mode, cached_tx, cached_affine) = motion_info(packet, mid);
                            }
                            (cached_mode, cached_tx, cached_affine)
                        } else {
                            (BatchMotion::Static, [0.0, 0.0], None)
                        };
                        if (sc.grid.mask != 0 && tex_mode != next_mode)
                            || (!sc.canvas_indices.is_empty() && canvas_mode != next_mode)
                        {
                            flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                            continue;
                        }
                        let pad = if q.flags() == 0 {
                            1.0
                        } else {
                            (nn_f32(q.metrics[1]) * 2.5
                                + fin_f32(q.metrics[2], 0.0).abs()
                                + fin_f32(q.metrics[4], 0.0)
                                    .abs()
                                    .max(fin_f32(q.metrics[5], 0.0).abs())
                                + 2.0)
                                .max(2.0)
                        };
                        let base_r = [
                            q.rect[0] - pad,
                            q.rect[1] - pad,
                            q.rect[2] + pad * 2.0,
                            q.rect[3] + pad * 2.0,
                        ];
                        let r = if has_motion {
                            apply_motion_rect(base_r, tx, affine)
                        } else {
                            base_r
                        };
                        let tm = tile_mask(r, inv_w, inv_h);
                        if sc.grid.any(tm, |(g, _)| overlaps(g, r))
                            || sc.canvas_grid.any(tm, |c| overlaps(c, r))
                        {
                            flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                            continue;
                        }
                        if let Some((s, c)) = sc.quad_ranges.last_mut()
                            && *s + *c == cur
                        {
                            *c += 1;
                        } else {
                            sc.quad_ranges.push((cur, 1));
                        }
                        sc.quad_count += 1;
                        cur += 1;
                    }
                }
                RenderBatch::TexQuads {
                    start,
                    count,
                    source,
                } => {
                    let sl = &packet.tex_quads[start as usize..(start + count) as usize];
                    if sl.is_empty() {
                        continue;
                    }
                    let mut slice_mode: Option<BatchMotion> = None;
                    let mut single_run: Option<[f32; 4]> = None;
                    let mut multi_runs = false;
                    let mut sl_glyphs = 0usize;
                    let mut cached_mid = u32::MAX;
                    let mut cached_mode = BatchMotion::Static;
                    let mut cached_tx = [0.0f32; 2];
                    let mut cached_affine: Option<[f32; 6]> = None;
                    for g in sl {
                        sl_glyphs += usize::from(g.meta[2] < TexQuad::MODE_IMAGE);
                        let (g_mode, tx, affine) = if has_motion {
                            let mid = g.meta[1];
                            if mid != cached_mid {
                                cached_mid = mid;
                                (cached_mode, cached_tx, cached_affine) = motion_info(packet, mid);
                            }
                            (cached_mode, cached_tx, cached_affine)
                        } else {
                            (BatchMotion::Static, [0.0, 0.0], None)
                        };
                        match slice_mode {
                            None => slice_mode = Some(g_mode),
                            Some(m) if m == g_mode => {}
                            Some(_) => slice_mode = Some(BatchMotion::Mixed),
                        }
                        if slice_mode == Some(BatchMotion::Mixed) {
                            continue;
                        }
                        let tr = if has_motion {
                            apply_motion_rect(g.rect, tx, affine)
                        } else {
                            g.rect
                        };
                        let (x0, y0, w, h) = (tr[0], tr[1], tr[2], tr[3]);
                        if !(w > 0.0 && h > 0.0) {
                            continue;
                        }
                        let (x1, y1) = (x0 + w, y0 + h);
                        if !(x1.is_finite() && y1.is_finite()) {
                            continue;
                        }
                        if let Some(c) = &mut single_run {
                            if y0 <= c[3] + 2.0 && y1 >= c[1] - 2.0 {
                                c[0] = c[0].min(x0);
                                c[1] = c[1].min(y0);
                                c[2] = c[2].max(x1);
                                c[3] = c[3].max(y1);
                                continue;
                            }
                            if !multi_runs {
                                runs_buf.clear();
                                multi_runs = true;
                            }
                            runs_buf.push([
                                c[0],
                                c[1],
                                (c[2] - c[0]).max(0.0),
                                (c[3] - c[1]).max(0.0),
                            ]);
                        }
                        single_run = Some([x0, y0, x1, y1]);
                    }
                    if slice_mode == Some(BatchMotion::Mixed) {
                        let can_append_in_order = sc.canvas_indices.is_empty()
                            && (sc.tex_groups.is_empty()
                                || (sc.tex_groups.len() == 1
                                    && sc.tex_groups[0].0 == source
                                    && !matches!(tex_mode, BatchMotion::Affine(_))));
                        if !can_append_in_order {
                            flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                        }
                        tex_mode = BatchMotion::Mixed;
                        sc.grid.mask |= 1;
                        push_tex_slice(&mut sc, source, start, count);
                        self.glyph_quads += sl_glyphs;
                        continue;
                    }
                    let Some(last) = single_run else {
                        continue;
                    };
                    let next_mode = slice_mode.unwrap_or(BatchMotion::Static);
                    let last_rect = [
                        last[0],
                        last[1],
                        (last[2] - last[0]).max(0.0),
                        (last[3] - last[1]).max(0.0),
                    ];
                    let runs: &[[f32; 4]] = if multi_runs {
                        runs_buf.push(last_rect);
                        &runs_buf
                    } else {
                        std::slice::from_ref(&last_rect)
                    };
                    if !sc.canvas_indices.is_empty()
                        && (canvas_mode != next_mode
                            || runs.iter().any(|&r| {
                                sc.canvas_grid
                                    .any(tile_mask(r, inv_w, inv_h), |c| overlaps(c, r))
                            }))
                    {
                        flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                    }
                    if tex_mode != BatchMotion::Unset && tex_mode != next_mode {
                        let can_tail_merge = sc.canvas_indices.is_empty()
                            && sc.tex_groups.len() == 1
                            && sc.tex_groups[0].0 == source
                            && matches!(
                                tex_mode,
                                BatchMotion::Static
                                    | BatchMotion::TranslateOnly
                                    | BatchMotion::Mixed
                            )
                            && matches!(
                                next_mode,
                                BatchMotion::Static | BatchMotion::TranslateOnly
                            );
                        if can_tail_merge {
                            tex_mode = BatchMotion::Mixed;
                            sc.grid.mask |= 1;
                            push_tex_slice(&mut sc, source, start, count);
                            self.glyph_quads += sl_glyphs;
                            continue;
                        }
                        flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                    }
                    if (sc.tex_groups.len() > 1
                        || (sc.tex_groups.len() == 1 && sc.tex_groups[0].0 != source))
                        && runs.iter().any(|&r| {
                            sc.grid.any(tile_mask(r, inv_w, inv_h), |(g, s)| {
                                s != source && overlaps(g, r)
                            })
                        })
                    {
                        flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                    }
                    tex_mode = next_mode;
                    for &r in runs {
                        sc.grid.push(tile_mask(r, inv_w, inv_h), (r, source));
                    }
                    push_tex_slice(&mut sc, source, start, count);
                    self.glyph_quads += sl_glyphs;
                }
                RenderBatch::Canvas(idx) => {
                    let Some(ch) = packet.canvases.get(idx as usize) else {
                        flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                        self.batches.push(RenderBatch::Canvas(idx));
                        self.draw_call_count += 1;
                        continue;
                    };
                    if !ch.tess.is_micro_batchable() {
                        flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                        self.batches.push(RenderBatch::Canvas(idx));
                        self.draw_call_count += 1;
                        continue;
                    }
                    let (next_mode, tx, affine) = if has_motion {
                        motion_info(packet, ch.motion_id)
                    } else {
                        (BatchMotion::Static, [0.0, 0.0], None)
                    };
                    let b = ch.effective_bounds();
                    let padded = [b[0] - 1.0, b[1] - 1.0, b[2] + 2.0, b[3] + 2.0];
                    let r = if has_motion {
                        apply_motion_rect(padded, tx, affine)
                    } else {
                        padded
                    };
                    if canvas_mode == BatchMotion::Unset {
                        canvas_mode = next_mode;
                    } else if canvas_mode != next_mode {
                        canvas_mode = BatchMotion::Mixed;
                    }
                    sc.canvas_grid.push(tile_mask(r, inv_w, inv_h), r);
                    sc.canvas_indices.push(idx);
                }
                other => {
                    flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
                    self.batches.push(other);
                    self.draw_call_count +=
                        usize::from(!matches!(other, RenderBatch::PushLayer { .. }));
                }
            }
        }
        flush(self, &mut sc, &mut tex_mode, &mut canvas_mode);
        sc.runs = runs_buf;
        self.scratch = sc;
    }

    pub fn stats(
        &self,
        canvas_triangles: usize,
        atlas_upload_bytes: u64,
        frame_time_us: u64,
        backend_name: &'static str,
    ) -> RenderStats {
        RenderStats {
            draw_calls: self.draw_call_count,
            solid_quads: self.solid_quads,
            effect_quads: self.quads.len() - self.solid_quads,
            glyph_quads: self.glyph_quads,
            canvas_triangles,
            atlas_upload_bytes,
            frame_time_us,
            backend_name,
            skipped: false,
        }
    }
}

#[inline(always)]
fn fin_f32(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

#[inline(always)]
fn nn_f32(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[inline(always)]
fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

#[inline(always)]
fn tile_mask(r: [f32; 4], inv_w: f32, inv_h: f32) -> u64 {
    if r[2] <= 0.0 || r[3] <= 0.0 {
        return 0;
    }
    if !r.iter().all(|v| v.is_finite()) {
        return u64::MAX;
    }
    let cl = |v: f32| (v.floor() as i32).clamp(0, 7) as u32;
    let (x0, x1, y0, y1) = (
        cl(r[0] * inv_w),
        cl((r[0] + r[2]) * inv_w),
        cl(r[1] * inv_h),
        cl((r[1] + r[3]) * inv_h),
    );
    let row = ((1u64 << (x1 - x0 + 1)) - 1) << x0;
    (y0..=y1).fold(0u64, |m, y| m | (row << (y * 8)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasKind {
    Mask,
    Color,
}

impl AtlasKind {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Mask => 1,
            Self::Color => 4,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AtlasPageRef<'a> {
    pub kind: AtlasKind,
    pub size: u16,
    pub epoch: u64,
    pub revision: u64,
    pub pixels: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct AtlasDirtyRectRef<'a> {
    pub page: u16,
    pub epoch: u64,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub pixels: &'a [u8],
}

pub trait AtlasSource {
    fn current_seq(&self) -> u64;
    fn page_size(&self) -> u16;
    fn page_count(&self) -> usize;
    fn page_ref(&self, page: u16) -> Option<AtlasPageRef<'_>>;
    fn page_used_height(&self, page: u16) -> Option<u16> {
        self.page_ref(page).map(|p| p.size)
    }
    fn for_each_dirty_rect_since(
        &self,
        after_seq: u64,
        f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderDamage {
    Empty,
    Partial([u32; 4]),
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuTelemetry {
    pub command_allocators: usize,
    pub max_in_flight: usize,
    pub committed_gpu_bytes: u64,
    pub gpu_alloc_count: u64,
    pub partial_scissor_frames: u64,
    pub full_render_frames: u64,
    pub swapchain_recreate_count: u64,
    pub resize_buffers_count: u64,
    pub dirty_present_count: u64,
    pub current_max_latency: u32,
    pub last_gpu_time_us: f64,
    pub upload_arena_reallocs: u64,
    pub canvas_geom_uploads: u64,
    pub canvas_meta_uploads: u64,
    pub canvas_glow_uploads: u64,
    pub canvas_batches_coalesced: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub draw_calls: usize,
    pub solid_quads: usize,
    pub effect_quads: usize,
    pub glyph_quads: usize,
    pub canvas_triangles: usize,
    pub atlas_upload_bytes: u64,
    pub frame_time_us: u64,
    pub backend_name: &'static str,
    pub skipped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageDiffMetrics {
    pub max_channel_diff: u8,
    pub mean_abs_diff: f32,
    pub differing_pixels: usize,
    pub total_pixels: usize,
}

impl ImageDiffMetrics {
    pub fn differing_ratio(&self) -> f32 {
        if self.total_pixels == 0 {
            0.0
        } else {
            self.differing_pixels as f32 / self.total_pixels as f32
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RegionStats {
    pub pixel_count: usize,
    pub mean_rgba: [f32; 4],
    pub non_bg_pixels: usize,
    pub min_luma: u8,
    pub max_luma: u8,
}

impl RegionStats {
    pub fn non_bg_ratio(&self) -> f32 {
        if self.pixel_count == 0 {
            0.0
        } else {
            self.non_bg_pixels as f32 / self.pixel_count as f32
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel_at(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let o = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[o..o + 4].try_into().unwrap_or([0; 4])
    }

    pub fn region_stats(
        &self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        bg: [u8; 4],
        tol: u8,
    ) -> RegionStats {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return RegionStats::default();
        }
        let (mut sum, mut count, mut non_bg) = ([0u64; 4], 0usize, 0usize);
        let (mut min_luma, mut max_luma) = (255u8, 0u8);
        for py in y0..y1 {
            for px_x in x0..x1 {
                let p = self.pixel_at(px_x, py);
                for c in 0..4 {
                    sum[c] += p[c] as u64;
                }
                let luma = ((p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8) as u8;
                min_luma = min_luma.min(luma);
                max_luma = max_luma.max(luma);
                let diff = p[0]
                    .abs_diff(bg[0])
                    .max(p[1].abs_diff(bg[1]))
                    .max(p[2].abs_diff(bg[2]))
                    .max(p[3].abs_diff(bg[3]));
                non_bg += usize::from(diff > tol);
                count += 1;
            }
        }
        let denom = count as f32;
        RegionStats {
            pixel_count: count,
            mean_rgba: [
                sum[0] as f32 / denom,
                sum[1] as f32 / denom,
                sum[2] as f32 / denom,
                sum[3] as f32 / denom,
            ],
            non_bg_pixels: non_bg,
            min_luma,
            max_luma,
        }
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<(), RenderError> {
        self.save_png_path(path.as_ref())
    }

    fn save_png_path(&self, path: &Path) -> Result<(), RenderError> {
        if let Some(p) = path.parent()
            && !p.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(p);
        }
        image::RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .ok_or_else(|| RenderError::Readback("invalid image buffer size".into()))?
            .save(path)
            .map_err(|e| RenderError::Readback(e.to_string().into()))
    }

    pub fn diff(&self, other: &Self, tol: u8) -> Result<ImageDiffMetrics, RenderError> {
        if (self.width, self.height) != (other.width, other.height) {
            return Err(RenderError::Readback(
                "image dimensions do not match".into(),
            ));
        }
        let total = self.width as usize * self.height as usize;
        let (mut max_diff, mut sum_diff, mut diff_pixels) = (0u8, 0u64, 0usize);
        for (a, b) in self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(other.pixels.as_chunks::<4>().0)
        {
            let d = [0, 1, 2, 3].map(|i| a[i].abs_diff(b[i]));
            let m = d[0].max(d[1]).max(d[2]).max(d[3]);
            max_diff = max_diff.max(m);
            diff_pixels += usize::from(m > tol);
            sum_diff += d.iter().map(|&v| v as u64).sum::<u64>();
        }
        Ok(ImageDiffMetrics {
            max_channel_diff: max_diff,
            mean_abs_diff: if total > 0 {
                sum_diff as f32 / (total as f32 * 4.0)
            } else {
                0.0
            },
            differing_pixels: diff_pixels,
            total_pixels: total,
        })
    }
}
