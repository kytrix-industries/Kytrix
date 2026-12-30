use std::sync::{Arc, Weak};

use crate::{
    error::RenderError,
    packet::{CanvasDrawItem, GpuCanvasGlow, RenderDamage, TessellatedCanvas},
};

#[cfg(any(test, target_os = "windows"))]
pub(crate) const SURFACE_CAPACITY_QUANTUM: u32 = 512;
#[cfg(any(test, target_os = "windows"))]
pub(crate) const SURFACE_CAPACITY_HEADROOM: u32 = 256;
pub(crate) const AUX_TARGET_QUANTUM: u32 = 512;
#[cfg(target_os = "windows")]
pub(crate) const MAX_IN_FLIGHT_FRAMES: usize = 2;
#[cfg(target_os = "linux")]
pub(crate) const MAX_IN_FLIGHT_FRAMES: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendMode {
    Hardware,
    Software,
    #[default]
    Auto,
}

pub(crate) fn select_adapter_mode<T, E>(
    mode: BackendMode,
    mut req: impl FnMut(bool) -> Result<T, E>,
) -> Result<T, RenderError> {
    match mode {
        BackendMode::Hardware => req(false),
        BackendMode::Software => req(true),
        BackendMode::Auto => req(false).or_else(|_| req(true)),
    }
    .map_err(|_| RenderError::NoAdapter)
}

#[cfg(any(test, target_os = "windows"))]
pub(crate) fn quantize_surface_capacity(
    requested: (u32, u32),
    floor: (u32, u32),
    max_dim: u32,
) -> (u32, u32) {
    let cap_limit = max_dim.max(1);
    let q = SURFACE_CAPACITY_QUANTUM;
    let quant = |req: u32, fl: u32| -> u32 {
        let need = req.saturating_add(SURFACE_CAPACITY_HEADROOM).max(fl).max(1);
        need.div_ceil(q).saturating_mul(q).min(cap_limit).max(1)
    };
    (quant(requested.0, floor.0), quant(requested.1, floor.1))
}

pub(crate) fn quantize_aux_capacity(active: (u32, u32), current_cap: (u32, u32)) -> (u32, u32) {
    let q = AUX_TARGET_QUANTUM;
    let grow = |need: u32, cur: u32| -> u32 {
        let need = need.max(1);
        if cur >= need {
            cur
        } else {
            need.div_ceil(q).saturating_mul(q).max(1)
        }
    };
    (grow(active.0, current_cap.0), grow(active.1, current_cap.1))
}

pub(crate) fn should_trim_capacity(cur: (u32, u32), target: (u32, u32), quantum: u32) -> bool {
    if cur.0 == 0 || cur.1 == 0 || cur == target {
        return false;
    }
    let cur_area = cur.0 as u64 * cur.1 as u64;
    let target_area = target.0.max(1) as u64 * target.1.max(1) as u64;
    cur.0 > target.0.saturating_add(quantum)
        || cur.1 > target.1.saturating_add(quantum)
        || cur_area > target_area.saturating_mul(2)
}

pub(crate) fn uv_subregion_params(
    active: (u32, u32),
    cap: (u32, u32),
) -> ([f32; 2], [f32; 2], [f32; 2]) {
    let (cw, ch) = (cap.0.max(1) as f32, cap.1.max(1) as f32);
    let (aw, ah) = (
        active.0.max(1).min(cap.0.max(1)) as f32,
        active.1.max(1).min(cap.1.max(1)) as f32,
    );
    (
        [aw / cw, ah / ch],
        [0.5 / cw, 0.5 / ch],
        [(aw - 0.5).max(0.5) / cw, (ah - 0.5).max(0.5) / ch],
    )
}

pub(crate) fn rects_overlap_padded(a: [f32; 4], b: [f32; 4], pad: f32) -> bool {
    let ax0 = a[0] - pad;
    let ay0 = a[1] - pad;
    let ax1 = a[0] + a[2] + pad;
    let ay1 = a[1] + a[3] + pad;
    let bx0 = b[0];
    let by0 = b[1];
    let bx1 = b[0] + b[2];
    let by1 = b[1] + b[3];
    ax0 < bx1 && ax1 > bx0 && ay0 < by1 && ay1 > by0
}

pub(crate) fn union_u32_rect(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let x0 = a[0].min(b[0]);
    let y0 = a[1].min(b[1]);
    let x1 = a[0].saturating_add(a[2]).max(b[0].saturating_add(b[2]));
    let y1 = a[1].saturating_add(a[3]).max(b[1].saturating_add(b[3]));
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

pub(crate) fn clamp_atlas_used_height(used_height: Option<u16>, page_size: u16) -> u16 {
    if page_size == 0 {
        0
    } else {
        used_height.unwrap_or(page_size).clamp(1, page_size)
    }
}

pub(crate) fn clamp_u32_rect(r: [u32; 4], bounds: (u32, u32)) -> Option<[u32; 4]> {
    let (bw, bh) = (bounds.0.max(1), bounds.1.max(1));
    let x0 = r[0].min(bw);
    let y0 = r[1].min(bh);
    let x1 = r[0].saturating_add(r[2]).min(bw);
    let y1 = r[1].saturating_add(r[3]).min(bh);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

pub(crate) fn expand_u32_rect_for_f32(
    acc: [u32; 4],
    item: [f32; 4],
    pad: f32,
    bounds: (u32, u32),
) -> [u32; 4] {
    let (bw, bh) = (bounds.0.max(1), bounds.1.max(1));
    let ix0 = ((item[0] - pad).floor().max(0.0) as u32).min(bw);
    let iy0 = ((item[1] - pad).floor().max(0.0) as u32).min(bh);
    let ix1 = ((item[0] + item[2] + pad).ceil().max(0.0) as u32).min(bw);
    let iy1 = ((item[1] + item[3] + pad).ceil().max(0.0) as u32).min(bh);
    let expanded = [ix0, iy0, ix1.saturating_sub(ix0), iy1.saturating_sub(iy0)];
    union_u32_rect(acc, expanded)
}

pub(crate) fn rect_u32_overlaps_f32_padded(a: [u32; 4], b: [f32; 4], pad: f32) -> bool {
    rects_overlap_padded([a[0] as f32, a[1] as f32, a[2] as f32, a[3] as f32], b, pad)
}

pub(crate) fn rect_u32_covers(outer: [u32; 4], inner: [u32; 4]) -> bool {
    outer[0] <= inner[0]
        && outer[1] <= inner[1]
        && outer[0].saturating_add(outer[2]) >= inner[0].saturating_add(inner[2])
        && outer[1].saturating_add(outer[3]) >= inner[1].saturating_add(inner[3])
}

pub(crate) fn backdrop_pyramid_rects(
    bd_world: [f32; 4],
    blur_pad: f32,
    scissor_rect: Option<[u32; 4]>,
    a0: (u32, u32),
) -> Option<[u32; 4]> {
    if a0.0 == 0 || a0.1 == 0 || !bd_world.iter().all(|v| v.is_finite()) || !blur_pad.is_finite() {
        return None;
    }
    let (mut lim_x0, mut lim_y0, mut lim_x1, mut lim_y1) = (0u32, 0u32, a0.0, a0.1);
    if let Some([sx, sy, sw, sh]) = scissor_rect {
        lim_x0 = lim_x0.max(sx).min(a0.0);
        lim_y0 = lim_y0.max(sy).min(a0.1);
        lim_x1 = lim_x1.min(sx.saturating_add(sw)).max(lim_x0);
        lim_y1 = lim_y1.min(sy.saturating_add(sh)).max(lim_y0);
    }
    let rx0 = ((bd_world[0] - 2.0).floor().max(0.0) as u32).clamp(lim_x0, lim_x1);
    let ry0 = ((bd_world[1] - 2.0).floor().max(0.0) as u32).clamp(lim_y0, lim_y1);
    let rx1 = ((bd_world[0] + bd_world[2] + 2.0).ceil().max(0.0) as u32).clamp(lim_x0, lim_x1);
    let ry1 = ((bd_world[1] + bd_world[3] + 2.0).ceil().max(0.0) as u32).clamp(lim_y0, lim_y1);
    if rx1 <= rx0 || ry1 <= ry0 {
        return None;
    }
    let pad = blur_pad.max(0.0).ceil().min(a0.0.max(a0.1) as f32) as u32 + 8;
    let cx0 = rx0.saturating_sub(pad).max(lim_x0);
    let cy0 = ry0.saturating_sub(pad).max(lim_y0);
    let cx1 = rx1.saturating_add(pad).min(lim_x1);
    let cy1 = ry1.saturating_add(pad).min(lim_y1);
    Some([cx0, cy0, cx1 - cx0, cy1 - cy0])
}

pub(crate) fn subrect_uv_params(
    active: (u32, u32),
    cap: (u32, u32),
    sub: [u32; 4],
) -> ([f32; 2], [f32; 2], [f32; 2]) {
    let (uv_scale, _, _) = uv_subregion_params(active, cap);
    let cw = cap.0.max(1) as f32;
    let ch = cap.1.max(1) as f32;
    let x0 = sub[0] as f32 + 0.5;
    let y0 = sub[1] as f32 + 0.5;
    let x1 = (sub[0].saturating_add(sub[2]) as f32 - 0.5).max(x0);
    let y1 = (sub[1].saturating_add(sub[3]) as f32 - 0.5).max(y0);
    (uv_scale, [x0 / cw, y0 / ch], [x1 / cw, y1 / ch])
}

pub(crate) fn scale_scissor_down2(rect: [u32; 4], dst_active: (u32, u32)) -> [u32; 4] {
    let dw = dst_active.0.max(1);
    let dh = dst_active.1.max(1);
    let x0 = (rect[0] / 2).min(dw - 1);
    let y0 = (rect[1] / 2).min(dh - 1);
    let x1 = rect[0]
        .saturating_add(rect[2])
        .div_ceil(2)
        .clamp(x0 + 1, dw);
    let y1 = rect[1]
        .saturating_add(rect[3])
        .div_ceil(2)
        .clamp(y0 + 1, dh);
    [x0, y0, x1 - x0, y1 - y0]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CanvasUploadDelta {
    pub standalone_geom_dirty: bool,
    pub micro_geom_dirty: bool,
    pub meta_dirty: bool,
    pub glows_dirty: bool,
}

impl CanvasUploadDelta {
    pub(crate) const fn any(self) -> bool {
        self.standalone_geom_dirty || self.micro_geom_dirty || self.meta_dirty || self.glows_dirty
    }
}

#[derive(Default)]
pub(crate) struct CanvasUploadState {
    initialized: bool,
    standalone_tess: Vec<(u32, Weak<TessellatedCanvas>)>,
    micro_tess: Vec<(u32, Weak<TessellatedCanvas>)>,
    metas: Vec<(u32, u32)>,
    glows: Vec<GpuCanvasGlow>,
}

impl CanvasUploadState {
    pub(crate) fn check(
        &self,
        canvases: &[CanvasDrawItem],
        canvas_order: &[u32],
        canvas_glows: &[GpuCanvasGlow],
    ) -> CanvasUploadDelta {
        if !self.initialized {
            return CanvasUploadDelta {
                standalone_geom_dirty: true,
                micro_geom_dirty: true,
                meta_dirty: true,
                glows_dirty: true,
            };
        }
        let mut standalone_count = 0usize;
        let mut standalone_same = true;
        for (idx, ch) in canvases.iter().enumerate() {
            if ch.tess.is_micro_batchable() {
                continue;
            }
            if let Some(&(prev_idx, ref w)) = self.standalone_tess.get(standalone_count) {
                if prev_idx != idx as u32
                    || w.strong_count() == 0
                    || !std::ptr::eq(w.as_ptr(), Arc::as_ptr(&ch.tess))
                {
                    standalone_same = false;
                    break;
                }
            } else {
                standalone_same = false;
                break;
            }
            standalone_count += 1;
        }
        if standalone_count != self.standalone_tess.len() {
            standalone_same = false;
        }

        let micro_same =
            self.micro_tess.len() == canvas_order.len()
                && self.micro_tess.iter().zip(canvas_order).all(
                    |(&(prev_idx, ref w), &cur_idx)| {
                        prev_idx == cur_idx
                            && w.strong_count() > 0
                            && canvases
                                .get(cur_idx as usize)
                                .is_some_and(|ch| std::ptr::eq(w.as_ptr(), Arc::as_ptr(&ch.tess)))
                    },
                );

        let meta_same = self.metas.len() == canvases.len()
            && self
                .metas
                .iter()
                .zip(canvases)
                .all(|(&(cid, mid), ch)| cid == ch.clip_id && mid == ch.motion_id);
        let glows_same = bytemuck::cast_slice::<GpuCanvasGlow, u8>(&self.glows)
            == bytemuck::cast_slice::<GpuCanvasGlow, u8>(canvas_glows);
        CanvasUploadDelta {
            standalone_geom_dirty: !standalone_same,
            micro_geom_dirty: !micro_same,
            meta_dirty: !meta_same,
            glows_dirty: !glows_same,
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.initialized = false;
    }

    pub(crate) fn record(
        &mut self,
        canvases: &[CanvasDrawItem],
        canvas_order: &[u32],
        canvas_glows: &[GpuCanvasGlow],
    ) {
        self.standalone_tess.clear();
        for (idx, ch) in canvases.iter().enumerate() {
            if !ch.tess.is_micro_batchable() {
                self.standalone_tess
                    .push((idx as u32, Arc::downgrade(&ch.tess)));
            }
        }
        self.micro_tess.clear();
        for &idx in canvas_order {
            if let Some(ch) = canvases.get(idx as usize) {
                self.micro_tess.push((idx, Arc::downgrade(&ch.tess)));
            }
        }
        self.metas.clear();
        self.metas
            .extend(canvases.iter().map(|ch| (ch.clip_id, ch.motion_id)));
        self.glows.clear();
        self.glows.extend_from_slice(canvas_glows);
        self.initialized = true;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BufferDamage {
    Clean,
    Rect([u32; 4]),
    Full,
}

impl BufferDamage {
    pub(crate) fn union_with(&mut self, damage: RenderDamage) {
        *self = match (*self, damage) {
            (cur, RenderDamage::Empty) => cur,
            (_, RenderDamage::Full) | (Self::Full, _) => Self::Full,
            (cur, RenderDamage::Partial(r)) if r[2] == 0 || r[3] == 0 => cur,
            (Self::Clean, RenderDamage::Partial(r)) => Self::Rect(r),
            (Self::Rect(prev), RenderDamage::Partial(r)) => Self::Rect(union_u32_rect(prev, r)),
        };
    }

    pub(crate) fn into_render_damage(self, bounds: (u32, u32)) -> RenderDamage {
        match self {
            Self::Clean => RenderDamage::Empty,
            Self::Full => RenderDamage::Full,
            Self::Rect(r) => match clamp_u32_rect(r, bounds) {
                None => RenderDamage::Empty,
                Some(c) => {
                    let area = c[2] as u64 * c[3] as u64;
                    let total = bounds.0.max(1) as u64 * bounds.1.max(1) as u64;
                    if area.saturating_mul(4) < total.saturating_mul(3) {
                        RenderDamage::Partial(c)
                    } else {
                        RenderDamage::Full
                    }
                }
            },
        }
    }
}

pub(crate) struct DamageTracker {
    slots: [BufferDamage; 3],
    unpresented: BufferDamage,
    #[cfg(any(test, target_os = "windows"))]
    scene_dirty: BufferDamage,
    count: usize,
    full_presents_remaining: u32,
}

impl DamageTracker {
    pub(crate) fn new(buffer_count: usize) -> Self {
        let count = buffer_count.clamp(1, 3);
        Self {
            slots: [BufferDamage::Full; 3],
            unpresented: BufferDamage::Full,
            #[cfg(any(test, target_os = "windows"))]
            scene_dirty: BufferDamage::Full,
            count,
            full_presents_remaining: count as u32,
        }
    }

    pub(crate) fn invalidate_all(&mut self) {
        self.slots = [BufferDamage::Full; 3];
        self.unpresented = BufferDamage::Full;
        #[cfg(any(test, target_os = "windows"))]
        {
            self.scene_dirty = BufferDamage::Full;
        }
        self.full_presents_remaining = self.count as u32;
    }

    pub(crate) fn record_frame_damage(&mut self, damage: RenderDamage) {
        for slot in &mut self.slots[..self.count] {
            slot.union_with(damage);
        }
        self.unpresented.union_with(damage);
        #[cfg(any(test, target_os = "windows"))]
        self.scene_dirty.union_with(damage);
    }

    pub(crate) fn render_rect_for(
        &self,
        back_buffer_index: usize,
        bounds: (u32, u32),
    ) -> RenderDamage {
        self.slots[back_buffer_index % self.count].into_render_damage(bounds)
    }

    #[cfg(any(test, target_os = "windows"))]
    pub(crate) fn scene_rect_for(&self, bounds: (u32, u32)) -> RenderDamage {
        self.scene_dirty.into_render_damage(bounds)
    }

    #[cfg(any(test, target_os = "windows"))]
    pub(crate) fn present_rect_for(&self, bounds: (u32, u32)) -> RenderDamage {
        if self.full_presents_remaining > 0 {
            RenderDamage::Full
        } else {
            self.unpresented.into_render_damage(bounds)
        }
    }

    pub(crate) fn mark_rendered(&mut self, back_buffer_index: usize) {
        self.slots[back_buffer_index % self.count] = BufferDamage::Clean;
        #[cfg(any(test, target_os = "windows"))]
        {
            self.scene_dirty = BufferDamage::Clean;
        }
        self.full_presents_remaining = self.full_presents_remaining.saturating_sub(1);
    }

    pub(crate) fn mark_presented(&mut self) {
        self.unpresented = BufferDamage::Clean;
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn device_init_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::DeviceInit(e.to_string().into())
}

pub(crate) fn surface_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::Surface(e.to_string().into())
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn readback_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::Readback(e.to_string().into())
}
