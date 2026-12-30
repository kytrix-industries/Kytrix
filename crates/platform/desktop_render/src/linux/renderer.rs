use std::{
    collections::VecDeque, ffi::c_void, hash::Hasher, mem::size_of, ptr::NonNull, sync::Arc,
    time::Instant,
};

use ahash::AHashMap;
use ash::vk;
use bytemuck::{Pod, Zeroable};
use etagere::{AllocId, AtlasAllocator, size2};
use smallvec::SmallVec;

use crate::{
    capacity::{
        AUX_TARGET_QUANTUM, BackendMode, CanvasUploadState, DamageTracker, backdrop_pyramid_rects,
        clamp_atlas_used_height, clamp_u32_rect, expand_u32_rect_for_f32, quantize_aux_capacity,
        readback_err, rect_u32_covers, rect_u32_overlaps_f32_padded, rects_overlap_padded,
        scale_scissor_down2, should_trim_capacity, subrect_uv_params, union_u32_rect,
        uv_subregion_params,
    },
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    error::RenderError,
    linux::{
        bootstrap::take_prewarmed_parts,
        device::{
            SharedVulkanContext, acquire_shared_context, acquire_shared_context_for_wayland,
            default_headless_render_format, evict_shared_context,
        },
        memory::{
            DescriptorPoolChain, FRAME_RING_SLOTS, FrameRing, FrameSlot, GpuMemoryTracker,
            MAX_SURFACE_DIM, PendingBufferCopy, SceneGpuBuffers, TEXTURE_UPLOAD_ROW_ALIGNMENT,
            TrackedBuffer, TrackedImage, create_buffer, create_image_2d, fallback_rgba8_format,
            image_barrier2, layout_stage_access, transition_image,
        },
        pipeline::{
            LayoutKind, P_BD_COMP, P_BRAND_LOADER, P_CANVAS, P_CANVAS_GLOW, P_KAWASE_DOWN, P_LAYER,
            P_QUAD, P_TEX, PSO_COUNT, PsoBank, PushConstants,
        },
        presenter::{VulkanPresenter, VulkanSwapchainPresenter, acquire_with_recovery},
    },
    packet::{
        AtlasKind, AtlasSource, BackdropBlurItem, BatchPlan, EffectQuad, FramePacket,
        GpuBrandLoader, GpuCanvasGlow, GpuCanvasVertex, GpuClipEntry, GpuMotionSlot, GpuTelemetry,
        RenderBatch, RenderDamage, RenderStats, ResourceId, RgbaImage, TexQuad, TexSource,
    },
};

const IMAGE_CACHE_MAX_ENTRIES: usize = 512;
const SMALL_IMAGE_MAX_DIM: u32 = 128;
const IMAGE_ATLAS_PAGE_SIZE: u32 = 512;
const BD_BLUR_CACHE_MAX: usize = 8;

fn quantize_aux_capacity_clamped(active: (u32, u32), current_cap: (u32, u32)) -> (u32, u32) {
    let clamped_active = (
        active.0.clamp(1, MAX_SURFACE_DIM),
        active.1.clamp(1, MAX_SURFACE_DIM),
    );
    let (w, h) = quantize_aux_capacity(clamped_active, current_cap);
    (w.min(MAX_SURFACE_DIM), h.min(MAX_SURFACE_DIM))
}

#[inline]
fn backdrop_is_visible(bd: &BackdropBlurItem, packet: &FramePacket<'_>) -> bool {
    if bd.motion_id == 0 || packet.motion_slots.is_empty() {
        return true;
    }
    let op = packet.motion_slot(bd.motion_id).opacity();
    op.is_finite() && op > 0.0
}

#[inline]
fn has_visible_backdrops(packet: &FramePacket<'_>) -> bool {
    packet
        .backdrop_blurs
        .iter()
        .any(|bd| backdrop_is_visible(bd, packet))
}

pub(crate) fn backdrop_world_rect(bd: &BackdropBlurItem, packet: &FramePacket<'_>) -> [f32; 4] {
    if bd.motion_id == 0 || packet.motion_slots.is_empty() {
        return bd.rect;
    }
    let m = packet.motion_slot(bd.motion_id).affine_raw();
    if GpuMotionSlot::is_affine_identity_raw(m) {
        return bd.rect;
    }
    GpuMotionSlot::transform_rect_with_raw(bd.rect, m)
}

pub(crate) fn expand_rect_over_backdrops(
    mut r: [u32; 4],
    backdrops: &[BackdropBlurItem],
    packet: &FramePacket<'_>,
    bounds: (u32, u32),
) -> RenderDamage {
    let (bw, bh) = (bounds.0.max(1), bounds.1.max(1));
    loop {
        let prev = r;
        for bd in backdrops {
            if !backdrop_is_visible(bd, packet) {
                continue;
            }
            let world_rect = backdrop_world_rect(bd, packet);
            let pad = (bd.blur_px * 2.5).ceil().max(16.0);
            if rect_u32_overlaps_f32_padded(r, world_rect, pad) {
                r = expand_u32_rect_for_f32(r, world_rect, pad, (bw, bh));
            }
        }
        if r == prev {
            break;
        }
    }
    let area = r[2] as u64 * r[3] as u64;
    let total = bw as u64 * bh as u64;
    if area.saturating_mul(4) < total.saturating_mul(3) {
        RenderDamage::Partial(r)
    } else {
        RenderDamage::Full
    }
}

fn expand_damage_over_backdrops(
    damage: RenderDamage,
    backdrops: &[BackdropBlurItem],
    packet: &FramePacket<'_>,
    bounds: (u32, u32),
) -> RenderDamage {
    match damage {
        RenderDamage::Empty => RenderDamage::Empty,
        RenderDamage::Full => RenderDamage::Full,
        RenderDamage::Partial(r) => match clamp_u32_rect(r, bounds) {
            None => RenderDamage::Empty,
            Some(clamped) if backdrops.is_empty() => RenderDamage::Partial(clamped),
            Some(clamped) => expand_rect_over_backdrops(clamped, backdrops, packet, bounds),
        },
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BackdropUniform {
    rect: [f32; 4],
    radii: [f32; 4],
    texel_offset: [f32; 2],
    uv_scale: [f32; 2],
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    clip_id: u32,
    motion_id: u32,
    pad0: u32,
    pad1: u32,
}

struct OffscreenTarget {
    tex: TrackedImage,
    cap: (u32, u32),
    active: (u32, u32),
}

struct BackdropTargets {
    cap: (u32, u32),
    targets: [TrackedImage; 3],
}

struct BackdropSnapshotState {
    target_depth: usize,
    active_vp: (u32, u32),
    copy_rect: [u32; 4],
    blur_px: Option<f32>,
    composited_rects: SmallVec<[[f32; 4]; 8]>,
}

struct RootBackdropCache {
    tex: TrackedImage,
    cap: (u32, u32),
    root_vp: (u32, u32),
    clear_bits: [u32; 4],
    bd: BackdropBlurItem,
    clip_bytes: Vec<u8>,
    prefix_quad_bytes: Vec<u8>,
}

struct CachedBackdropTex {
    tex: TrackedImage,
    cap: (u32, u32),
    active: (u32, u32),
    sub: [u32; 4],
    key: u64,
}

fn compute_backdrop_region_hash(
    batches: &[RenderBatch],
    quads: &[EffectQuad],
    tex_quads: &[TexQuad],
    packet: &FramePacket<'_>,
    scan_start: usize,
    end_cur: usize,
    copy_rect: [u32; 4],
    root_vp: (u32, u32),
    clear_bits: [u32; 4],
    root_cache: Option<&RootBackdropCache>,
    blur_px: f32,
    aux_alloc_gen: u64,
    atlas_seq: u64,
    image_keys: &[Option<(ResourceId, u32, u32)>],
) -> Option<u64> {
    let mut h = ahash::AHasher::default();
    h.write(bytemuck::bytes_of(&[
        root_vp.0,
        root_vp.1,
        clear_bits[0],
        clear_bits[1],
        clear_bits[2],
        clear_bits[3],
        copy_rect[0],
        copy_rect[1],
        copy_rect[2],
        copy_rect[3],
        blur_px.to_bits(),
    ]));
    h.write_u64(aux_alloc_gen);
    if let Some(rc) = root_cache {
        h.write_u8(1);
        h.write(bytemuck::bytes_of(&rc.bd));
        h.write(&rc.clip_bytes);
        h.write(&rc.prefix_quad_bytes);
    } else {
        h.write_u8(0);
    }
    let motion_slots = packet.motion_slots;
    let cr = [
        copy_rect[0] as f32,
        copy_rect[1] as f32,
        (copy_rect[0] + copy_rect[2]) as f32,
        (copy_rect[1] + copy_rect[3]) as f32,
    ];
    for &b in &batches[scan_start..end_cur] {
        match b {
            RenderBatch::Quads { start, count } => {
                for q in &quads[start as usize..start as usize + count as usize] {
                    if quad_world_aabb(q, motion_slots).is_some_and(|a| aabb_overlaps_sr(a, cr)) {
                        h.write_u8(1);
                        h.write(bytemuck::bytes_of(q));
                        if q.meta[1] != 0 {
                            let cb = static_clip_chain_bytes(packet, q.meta[1])?;
                            h.write(&cb);
                        }
                        let m = motion_slots
                            .get(q.meta[2] as usize)
                            .copied()
                            .unwrap_or(GpuMotionSlot::IDENTITY);
                        h.write(bytemuck::bytes_of(&m));
                    }
                }
            }
            RenderBatch::TexQuads {
                start,
                count,
                source,
            } => {
                for q in &tex_quads[start as usize..start as usize + count as usize] {
                    if tex_quad_world_aabb(q, motion_slots).is_some_and(|a| aabb_overlaps_sr(a, cr))
                    {
                        h.write_u8(2);
                        h.write(bytemuck::bytes_of(q));
                        match source {
                            TexSource::Atlas(p) => {
                                h.write_u8(0);
                                h.write_u16(p);
                                h.write_u64(atlas_seq);
                            }
                            TexSource::Image(i) => {
                                h.write_u8(1);
                                if let Some(Some(k)) = image_keys.get(i as usize) {
                                    h.write_u32(k.0.0);
                                    h.write_u32(k.1);
                                    h.write_u32(k.2);
                                }
                            }
                        }
                        if q.meta[0] != 0 {
                            let cb = static_clip_chain_bytes(packet, q.meta[0])?;
                            h.write(&cb);
                        }
                        let m = motion_slots
                            .get(q.meta[1] as usize)
                            .copied()
                            .unwrap_or(GpuMotionSlot::IDENTITY);
                        h.write(bytemuck::bytes_of(&m));
                    }
                }
            }
            RenderBatch::BackdropBlur(prev_idx) => {
                let pw = backdrop_world_rect(&packet.backdrop_blurs[prev_idx as usize], packet);
                if aabb_overlaps_sr(
                    [
                        pw[0] - 2.0,
                        pw[1] - 2.0,
                        pw[0] + pw[2] + 2.0,
                        pw[1] + pw[3] + 2.0,
                    ],
                    cr,
                ) {
                    return None;
                }
            }
            RenderBatch::PushLayer { .. }
            | RenderBatch::PopLayer
            | RenderBatch::Canvas(_)
            | RenderBatch::CanvasBatch { .. }
            | RenderBatch::CanvasGlows { .. }
            | RenderBatch::BrandLoaders { .. } => return None,
        }
    }
    Some(h.finish())
}

fn static_clip_chain_bytes(packet: &FramePacket<'_>, start_clip: u32) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut cid = start_clip;
    let mut guard = 0u32;
    while cid != 0 && guard < 64 {
        let c = packet.clips.get(cid as usize)?;
        if c.motion_id != 0 {
            return None;
        }
        bytes.extend_from_slice(bytemuck::bytes_of(c));
        cid = c.parent.max(0) as u32;
        guard += 1;
    }
    Some(bytes)
}

fn find_static_root_backdrop(
    batches: &[RenderBatch],
    quads: &[EffectQuad],
    packet: &FramePacket<'_>,
) -> Option<(usize, BackdropBlurItem, std::ops::Range<usize>, Vec<u8>)> {
    let bd_with_clips = |idx: u32| {
        let bd = packet.backdrop_blurs[idx as usize];
        if bd.motion_id != 0 {
            return None;
        }
        let cb = static_clip_chain_bytes(packet, bd.clip_id)?;
        Some((bd, cb))
    };
    match (batches.first(), batches.get(1)) {
        (Some(RenderBatch::BackdropBlur(idx)), _) => {
            let (bd, cb) = bd_with_clips(*idx)?;
            Some((0, bd, 0..0, cb))
        }
        (Some(RenderBatch::Quads { start, count }), Some(RenderBatch::BackdropBlur(idx))) => {
            let s = *start as usize;
            let e = s + *count as usize;
            if quads[s..e].iter().any(|q| q.meta[1] != 0 || q.meta[2] != 0) {
                return None;
            }
            let (bd, cb) = bd_with_clips(*idx)?;
            Some((1, bd, s..e, cb))
        }
        _ => None,
    }
}

fn aabb_overlaps_sr(aabb: [f32; 4], sr: [f32; 4]) -> bool {
    aabb[0] < sr[2] && aabb[2] > sr[0] && aabb[1] < sr[3] && aabb[3] > sr[1]
}

fn world_aabb_of_rect(rect: [f32; 4], pad: f32, m: &GpuMotionSlot, motion_id: u32) -> [f32; 4] {
    let x0 = rect[0] - pad;
    let y0 = rect[1] - pad;
    let x1 = rect[0] + rect[2] + pad;
    let y1 = rect[1] + rect[3] + pad;
    if motion_id == 0 {
        return [x0, y0, x1, y1];
    }
    let r0 = m.affine_row0;
    let r1 = m.affine_row1;
    let pts = [
        [
            r0[0] * x0 + r0[1] * y0 + r0[2],
            r1[0] * x0 + r1[1] * y0 + r1[2],
        ],
        [
            r0[0] * x1 + r0[1] * y0 + r0[2],
            r1[0] * x1 + r1[1] * y0 + r1[2],
        ],
        [
            r0[0] * x0 + r0[1] * y1 + r0[2],
            r1[0] * x0 + r1[1] * y1 + r1[2],
        ],
        [
            r0[0] * x1 + r0[1] * y1 + r0[2],
            r1[0] * x1 + r1[1] * y1 + r1[2],
        ],
    ];
    let min_x = pts[0][0].min(pts[1][0]).min(pts[2][0]).min(pts[3][0]);
    let min_y = pts[0][1].min(pts[1][1]).min(pts[2][1]).min(pts[3][1]);
    let max_x = pts[0][0].max(pts[1][0]).max(pts[2][0]).max(pts[3][0]);
    let max_y = pts[0][1].max(pts[1][1]).max(pts[2][1]).max(pts[3][1]);
    [min_x, min_y, max_x, max_y]
}

fn resolve_motion_rect(base: [f32; 4], m: &GpuMotionSlot) -> [f32; 4] {
    if m.has_rect_override() {
        m.rect_override
    } else {
        base
    }
}

fn quad_world_aabb(q: &EffectQuad, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(q.meta[2] as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    let rect = resolve_motion_rect(q.rect, &m);
    if rect[2] <= 0.5 || rect[3] <= 0.5 || m.opacity() <= 0.0001 {
        return None;
    }
    let pad = if q.flags() == 0 {
        1.0
    } else {
        (q.metrics[1].max(0.0) * 2.5
            + q.metrics[2].abs()
            + q.metrics[4].abs().max(q.metrics[5].abs())
            + 2.0)
            .max(2.0)
    };
    Some(world_aabb_of_rect(rect, pad, &m, q.meta[2]))
}

fn tex_quad_world_aabb(q: &TexQuad, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(q.meta[1] as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    if q.rect[2] <= 0.0 || q.rect[3] <= 0.0 || m.opacity() <= 0.0001 {
        return None;
    }
    let pad = if q.meta[2] == 2 {
        1.0
    } else if q.meta[1] != 0 {
        0.5
    } else {
        0.0
    };
    Some(world_aabb_of_rect(q.rect, pad, &m, q.meta[1]))
}

fn glow_world_aabb(g: &GpuCanvasGlow, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(g.motion_id as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    let rect = [
        g.bounds[0],
        g.bounds[1],
        g.bounds[2] - g.bounds[0],
        g.bounds[3] - g.bounds[1],
    ];
    if rect[2] <= 0.0 || rect[3] <= 0.0 || g.color[3] <= 0.0001 || m.opacity() <= 0.0001 {
        return None;
    }
    Some(world_aabb_of_rect(rect, 0.0, &m, g.motion_id))
}

fn loader_world_aabb(loader: &GpuBrandLoader, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(loader.motion_id as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    let rect = resolve_motion_rect(loader.rect, &m);
    if rect[2] <= 0.5 || rect[3] <= 0.5 || loader.opacity <= 0.0001 || m.opacity() <= 0.0001 {
        return None;
    }
    Some(world_aabb_of_rect(rect, 1.0, &m, loader.motion_id))
}

fn union_aabb_opt(dst: &mut Option<[f32; 4]>, add: Option<[f32; 4]>) {
    if let Some(b) = add {
        *dst = Some(match *dst {
            Some(a) => [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ],
            None => b,
        });
    }
}

fn compute_layer_scissors(
    batches: &[RenderBatch],
    quads: &[EffectQuad],
    tex_quads: &[TexQuad],
    canvas_order: &[u32],
    packet: &FramePacket<'_>,
    motions: &[GpuMotionSlot],
    vp: (u32, u32),
    out: &mut Vec<Option<[u32; 4]>>,
) {
    out.clear();
    let mut stack: SmallVec<[(usize, Option<[f32; 4]>); 4]> = SmallVec::new();
    let total = (vp.0.max(1) as u64) * (vp.1.max(1) as u64);
    for &b in batches {
        match b {
            RenderBatch::PushLayer { .. } => {
                let idx = out.len();
                out.push(None);
                stack.push((idx, None));
            }
            RenderBatch::PopLayer => {
                if let Some((idx, aabb_opt)) = stack.pop()
                    && let Some(aabb) = aabb_opt
                {
                    if let Some((_, parent_aabb)) = stack.last_mut() {
                        union_aabb_opt(parent_aabb, Some(aabb));
                    }
                    let x0 = ((aabb[0] - 2.0).floor().max(0.0) as u32).min(vp.0);
                    let y0 = ((aabb[1] - 2.0).floor().max(0.0) as u32).min(vp.1);
                    let x1 = ((aabb[2] + 2.0).ceil().max(0.0) as u32).min(vp.0);
                    let y1 = ((aabb[3] + 2.0).ceil().max(0.0) as u32).min(vp.1);
                    let w = x1.saturating_sub(x0);
                    let h = y1.saturating_sub(y0);
                    if w > 0
                        && h > 0
                        && (w as u64 * h as u64).saturating_mul(4) < total.saturating_mul(3)
                    {
                        out[idx] = Some([x0, y0, w, h]);
                    }
                }
            }
            RenderBatch::BackdropBlur(idx) => {
                if let Some((_, top)) = stack.last_mut() {
                    let bd = &packet.backdrop_blurs[idx as usize];
                    let m = motions
                        .get(bd.motion_id as usize)
                        .copied()
                        .unwrap_or(GpuMotionSlot::IDENTITY);
                    union_aabb_opt(
                        top,
                        Some(world_aabb_of_rect(bd.rect, 2.0, &m, bd.motion_id)),
                    );
                }
            }
            RenderBatch::Quads { start, count } => {
                if let Some((_, top)) = stack.last_mut() {
                    for q in &quads[start as usize..start as usize + count as usize] {
                        union_aabb_opt(top, quad_world_aabb(q, motions));
                    }
                }
            }
            RenderBatch::TexQuads { start, count, .. } => {
                if let Some((_, top)) = stack.last_mut() {
                    for q in &tex_quads[start as usize..start as usize + count as usize] {
                        union_aabb_opt(top, tex_quad_world_aabb(q, motions));
                    }
                }
            }
            RenderBatch::Canvas(idx) => {
                if let Some((_, top)) = stack.last_mut()
                    && let Some(ch) = packet.canvases.get(idx as usize)
                {
                    let m = motions
                        .get(ch.motion_id as usize)
                        .copied()
                        .unwrap_or(GpuMotionSlot::IDENTITY);
                    union_aabb_opt(
                        top,
                        Some(world_aabb_of_rect(
                            ch.effective_bounds(),
                            0.0,
                            &m,
                            ch.motion_id,
                        )),
                    );
                }
            }
            RenderBatch::CanvasBatch {
                order_start,
                order_count,
            } => {
                if let Some((_, top)) = stack.last_mut() {
                    let s = order_start as usize;
                    let e = s
                        .saturating_add(order_count as usize)
                        .min(canvas_order.len());
                    for &idx in &canvas_order[s..e] {
                        if let Some(ch) = packet.canvases.get(idx as usize) {
                            let m = motions
                                .get(ch.motion_id as usize)
                                .copied()
                                .unwrap_or(GpuMotionSlot::IDENTITY);
                            union_aabb_opt(
                                top,
                                Some(world_aabb_of_rect(
                                    ch.effective_bounds(),
                                    0.0,
                                    &m,
                                    ch.motion_id,
                                )),
                            );
                        }
                    }
                }
            }
            RenderBatch::CanvasGlows { start, count } => {
                if let Some((_, top)) = stack.last_mut() {
                    for g in &packet.canvas_glows[start as usize..start as usize + count as usize] {
                        union_aabb_opt(top, glow_world_aabb(g, motions));
                    }
                }
            }
            RenderBatch::BrandLoaders { start, count } => {
                if let Some((_, top)) = stack.last_mut() {
                    for l in &packet.brand_loaders[start as usize..start as usize + count as usize]
                    {
                        union_aabb_opt(top, loader_world_aabb(l, motions));
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum CulledInstances {
    Direct(u32, u32),
    Sparse(u32),
}

fn cull_visible_instances<T: Pod>(
    items: &[T],
    start: u32,
    count: u32,
    scissor: Option<[f32; 4]>,
    scratch_bytes: &mut Vec<u8>,
    mut world_aabb: impl FnMut(&T) -> Option<[f32; 4]>,
) -> Option<CulledInstances> {
    let Some(sr_f) = scissor else {
        return Some(CulledInstances::Direct(start, count));
    };
    let base = start as usize;
    let end = base + count as usize;
    let mut vis_count = 0u32;
    let mut first = 0u32;
    let mut last = 0u32;
    for (idx, item) in items[base..end].iter().enumerate() {
        if world_aabb(item).is_some_and(|a| aabb_overlaps_sr(a, sr_f)) {
            let i = idx as u32;
            if vis_count == 0 {
                first = i;
            }
            last = i + 1;
            vis_count += 1;
        }
    }
    if vis_count == 0 {
        return None;
    }
    if vis_count * 2 >= last - first {
        return Some(CulledInstances::Direct(start + first, last - first));
    }
    scratch_bytes.clear();
    scratch_bytes.reserve(vis_count as usize * size_of::<T>());
    for item in &items[base + first as usize..base + last as usize] {
        if world_aabb(item).is_some_and(|a| aabb_overlaps_sr(a, sr_f)) {
            scratch_bytes.extend_from_slice(bytemuck::bytes_of(item));
        }
    }
    Some(CulledInstances::Sparse(vis_count))
}

fn vk_scissor_rect(
    scissor: Option<[u32; 4]>,
    vp: (u32, u32),
    tex_w: u32,
    tex_h: u32,
) -> vk::Rect2D {
    match scissor {
        Some([sx, sy, sw, sh]) => {
            let cx = sx.min(tex_w);
            let cy = sy.min(tex_h);
            let cw = sw.min(tex_w.saturating_sub(cx));
            let ch = sh.min(tex_h.saturating_sub(cy));
            vk::Rect2D {
                offset: vk::Offset2D {
                    x: cx as i32,
                    y: cy as i32,
                },
                extent: vk::Extent2D {
                    width: cw,
                    height: ch,
                },
            }
        }
        None => vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D {
                width: vp.0.max(1).min(tex_w),
                height: vp.1.max(1).min(tex_h),
            },
        },
    }
}

enum PreparedDraw {
    Instanced {
        pso_idx: usize,
        cull: CulledInstances,
        frag_set: Option<vk::DescriptorSet>,
    },
    Canvas {
        idx: u32,
        fi: u32,
        ic: u32,
        bv: i32,
    },
    CanvasBatch {
        fi: u32,
        ic: u32,
    },
}

struct AtlasPageGpu {
    tex: TrackedImage,
    set: (vk::DescriptorPool, vk::DescriptorSet),
    kind: AtlasKind,
    epoch: u64,
    rev: u64,
}

struct ImageAtlasPage {
    tex: TrackedImage,
    set: (vk::DescriptorPool, vk::DescriptorSet),
    allocator: AtlasAllocator,
}

enum ImageStorage {
    Atlas {
        page: usize,
        alloc_id: AllocId,
        uv_rect: [f32; 4],
    },
    Dedicated {
        tex: TrackedImage,
        set: (vk::DescriptorPool, vk::DescriptorSet),
    },
}

struct ImageGpuEntry {
    storage: ImageStorage,
    last_used_frame: u64,
}

struct PendingTexUpload {
    dst: vk::Image,
    dst_x: u32,
    dst_y: u32,
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
    src_buf: vk::Buffer,
    src_offset: u64,
    bytes_per_row: u32,
}

fn pad_srgb_rgba8_1px(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
    let (pw, ph) = (w as usize + 2, h as usize + 2);
    let (sr, dr) = (w as usize * 4, pw * 4);
    let mut padded = vec![0u8; pw * ph * 4];
    for row in 0..h as usize {
        let (so, doff) = (row * sr, (row + 1) * dr + 4);
        padded[doff..doff + sr].copy_from_slice(&pixels[so..so + sr]);
        padded[doff - 4..doff].copy_from_slice(&pixels[so..so + 4]);
        padded[doff + sr..doff + sr + 4].copy_from_slice(&pixels[so + sr - 4..so + sr]);
    }
    padded.copy_within(dr..dr * 2, 0);
    padded.copy_within(
        h as usize * dr..(h as usize + 1) * dr,
        (h as usize + 1) * dr,
    );
    padded
}

#[derive(Clone, Copy)]
enum NonTexBatch {
    Quads { start: u32, count: u32 },
    Canvas(u32),
    CanvasBatch { order_start: u32, order_count: u32 },
    CanvasGlows { start: u32, count: u32 },
    BrandLoaders { start: u32, count: u32 },
}

#[derive(Clone, Copy)]
enum DrawBatch {
    TexQuads {
        start: u32,
        count: u32,
        source: TexSource,
    },
    NonTex(NonTexBatch),
}

fn as_draw_batch(batch: RenderBatch) -> Option<DrawBatch> {
    match batch {
        RenderBatch::Quads { start, count } => {
            Some(DrawBatch::NonTex(NonTexBatch::Quads { start, count }))
        }
        RenderBatch::TexQuads {
            start,
            count,
            source,
        } => Some(DrawBatch::TexQuads {
            start,
            count,
            source,
        }),
        RenderBatch::Canvas(idx) => Some(DrawBatch::NonTex(NonTexBatch::Canvas(idx))),
        RenderBatch::CanvasBatch {
            order_start,
            order_count,
        } => Some(DrawBatch::NonTex(NonTexBatch::CanvasBatch {
            order_start,
            order_count,
        })),
        RenderBatch::CanvasGlows { start, count } => {
            Some(DrawBatch::NonTex(NonTexBatch::CanvasGlows { start, count }))
        }
        RenderBatch::BrandLoaders { start, count } => {
            Some(DrawBatch::NonTex(NonTexBatch::BrandLoaders {
                start,
                count,
            }))
        }
        RenderBatch::PushLayer { .. } | RenderBatch::PopLayer | RenderBatch::BackdropBlur(_) => {
            None
        }
    }
}

fn make_offscreen(
    device: &ash::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    tracker: &Arc<GpuMemoryTracker>,
    cap_w: u32,
    cap_h: u32,
    active_w: u32,
    active_h: u32,
    format: vk::Format,
) -> Result<OffscreenTarget, RenderError> {
    let cw = cap_w.clamp(1, MAX_SURFACE_DIM);
    let ch = cap_h.clamp(1, MAX_SURFACE_DIM);
    let tex = create_image_2d(
        device,
        mem_props,
        tracker,
        cw,
        ch,
        format,
        vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST,
    )?;
    Ok(OffscreenTarget {
        tex,
        cap: (cw, ch),
        active: (active_w.clamp(1, cw), active_h.clamp(1, ch)),
    })
}

fn alloc_persistent_tex_set(
    ctx: &SharedVulkanContext,
    pools: &DescriptorPoolChain,
    view: vk::ImageView,
) -> Result<(vk::DescriptorPool, vk::DescriptorSet), RenderError> {
    let (pool, set) = pools.allocate_set(ctx.layouts().bgl_tex)?;
    let img_info = [vk::DescriptorImageInfo::default()
        .sampler(ctx.sampler)
        .image_view(view)
        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
    let write = [vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
        .image_info(&img_info)];
    unsafe {
        ctx.device.update_descriptor_sets(&write, &[]);
    }
    Ok((pool, set))
}

fn alloc_transient_frame_set(
    ctx: &SharedVulkanContext,
    slot: &mut FrameSlot,
    clips_buf: vk::Buffer,
    clips_size: u64,
    motions_buf: vk::Buffer,
    motions_off: u64,
    motions_size: u64,
) -> Result<vk::DescriptorSet, RenderError> {
    let set = slot.transient_pools.allocate_set(ctx.layouts().bgl_frame)?;
    let clips_info = [vk::DescriptorBufferInfo::default()
        .buffer(clips_buf)
        .offset(0)
        .range(clips_size)];
    let motions_info = [vk::DescriptorBufferInfo::default()
        .buffer(motions_buf)
        .offset(motions_off)
        .range(motions_size)];
    let writes = [
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&clips_info),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&motions_info),
    ];
    unsafe {
        ctx.device.update_descriptor_sets(&writes, &[]);
    }
    Ok(set)
}

fn alloc_transient_data_set(
    ctx: &SharedVulkanContext,
    slot: &mut FrameSlot,
    cache: &mut Vec<((vk::Buffer, u64, u64), vk::DescriptorSet)>,
    buf: vk::Buffer,
    offset: u64,
    range: u64,
) -> Result<vk::DescriptorSet, RenderError> {
    let key = (buf, offset, range);
    if let Some((_, existing)) = cache.iter().find(|(k, _)| *k == key) {
        return Ok(*existing);
    }
    let set = slot.transient_pools.allocate_set(ctx.layouts().bgl_data)?;
    let info = [vk::DescriptorBufferInfo::default()
        .buffer(buf)
        .offset(offset)
        .range(range)];
    let write = [vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .buffer_info(&info)];
    unsafe {
        ctx.device.update_descriptor_sets(&write, &[]);
    }
    cache.push((key, set));
    Ok(set)
}

fn alloc_transient_layer_set(
    ctx: &SharedVulkanContext,
    slot: &mut FrameSlot,
    ubo_buf: vk::Buffer,
    ubo_base_off: u64,
    src_view: vk::ImageView,
) -> Result<vk::DescriptorSet, RenderError> {
    let set = slot.transient_pools.allocate_set(ctx.layouts().bgl_layer)?;
    let buf_info = [vk::DescriptorBufferInfo::default()
        .buffer(ubo_buf)
        .offset(ubo_base_off)
        .range(size_of::<BackdropUniform>() as u64)];
    let img_info = [vk::DescriptorImageInfo::default()
        .sampler(ctx.sampler)
        .image_view(src_view)
        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
    let writes = [
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC)
            .buffer_info(&buf_info),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&img_info),
    ];
    unsafe {
        ctx.device.update_descriptor_sets(&writes, &[]);
    }
    Ok(set)
}

fn cmd_copy_image_region(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    src_image: vk::Image,
    src_layout: &mut vk::ImageLayout,
    dst_image: vk::Image,
    dst_layout: &mut vk::ImageLayout,
    src_x: i32,
    src_y: i32,
    dst_x: i32,
    dst_y: i32,
    width: u32,
    height: u32,
) {
    transition_image(
        device,
        cmd,
        src_image,
        src_layout,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
    );
    transition_image(
        device,
        cmd,
        dst_image,
        dst_layout,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
    );
    let subresource = vk::ImageSubresourceLayers {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        mip_level: 0,
        base_array_layer: 0,
        layer_count: 1,
    };
    let regions = [vk::ImageCopy::default()
        .src_subresource(subresource)
        .src_offset(vk::Offset3D {
            x: src_x,
            y: src_y,
            z: 0,
        })
        .dst_subresource(subresource)
        .dst_offset(vk::Offset3D {
            x: dst_x,
            y: dst_y,
            z: 0,
        })
        .extent(vk::Extent3D {
            width: width.max(1),
            height: height.max(1),
            depth: 1,
        })];
    unsafe {
        device.cmd_copy_image(
            cmd,
            src_image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            dst_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &regions,
        );
    }
}

fn begin_dynamic_pass(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    target_view: vk::ImageView,
    vp: (u32, u32),
    scissor: Option<[u32; 4]>,
    tex_w: u32,
    tex_h: u32,
    load_op: vk::AttachmentLoadOp,
    clear_color: [f32; 4],
) {
    let color_attachments = [vk::RenderingAttachmentInfo::default()
        .image_view(target_view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(load_op)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue {
                float32: clear_color,
            },
        })];
    let scissor_rect = vk_scissor_rect(scissor, vp, tex_w, tex_h);
    let render_area =
        if scissor.is_some() && scissor_rect.extent.width > 0 && scissor_rect.extent.height > 0 {
            scissor_rect
        } else {
            vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent: vk::Extent2D {
                    width: tex_w.max(1),
                    height: tex_h.max(1),
                },
            }
        };
    let rendering_info = vk::RenderingInfo::default()
        .render_area(render_area)
        .layer_count(1)
        .color_attachments(&color_attachments);
    let viewports = [vk::Viewport {
        x: 0.0,
        y: 0.0,
        width: vp.0.max(1) as f32,
        height: vp.1.max(1) as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    }];
    let scissors = [scissor_rect];
    unsafe {
        device.cmd_begin_rendering(cmd, &rendering_info);
        device.cmd_set_viewport(cmd, 0, &viewports);
        device.cmd_set_scissor(cmd, 0, &scissors);
    }
}

pub struct VulkanRenderer {
    tracker: Arc<GpuMemoryTracker>,
    ring: FrameRing,
    scene_bufs: SceneGpuBuffers,
    presenter: Option<Box<dyn VulkanPresenter>>,
    offscreen: Option<OffscreenTarget>,
    render_format: vk::Format,
    psos: Arc<PsoBank>,
    damage_tracker: DamageTracker,
    pending_damage: RenderDamage,
    atlas_pages: Vec<AtlasPageGpu>,
    atlas_seq: u64,
    fallback_tex: TrackedImage,
    fallback_set: (vk::DescriptorPool, vk::DescriptorSet),
    fallback_initialized: bool,
    image_cache: AHashMap<(ResourceId, u32, u32), ImageGpuEntry>,
    image_atlas_pages: Vec<ImageAtlasPage>,
    retired_image_allocs: VecDeque<(u64, usize, AllocId)>,
    image_keys: Vec<Option<(ResourceId, u32, u32)>>,
    frame_seq: u64,
    backdrop: Option<BackdropTargets>,
    root_bd_cache: Option<RootBackdropCache>,
    bd_blur_cache: Vec<CachedBackdropTex>,
    layers: (u32, u32, Vec<TrackedImage>),
    plan: BatchPlan,
    plan_dl_gen: u64,
    uploaded_gen: u64,
    batch_rebuilds: u64,
    standalone_canvas_ranges: Vec<(u32, u32, i32)>,
    micro_order_ranges: Vec<(u32, u32)>,
    standalone_canvas_tris: usize,
    micro_canvas_tris: usize,
    standalone_canvas_scratch: (Vec<GpuCanvasVertex>, Vec<u32>),
    micro_canvas_scratch: (Vec<GpuCanvasVertex>, Vec<u32>),
    canvas_upload: CanvasUploadState,
    canvas_geom_uploads: u64,
    canvas_meta_uploads: u64,
    canvas_glow_uploads: u64,
    canvas_batches_coalesced: u64,
    scratch_pending_uploads: Vec<PendingTexUpload>,
    scratch_pending_copies: Vec<PendingBufferCopy>,
    scratch_lstack: Vec<(usize, f32, Option<[u32; 4]>)>,
    scratch_layer_cleared: Vec<bool>,
    scratch_layer_dirty: Vec<bool>,
    scratch_layer_scissors: Vec<Option<[u32; 4]>>,
    scratch_vis_bytes: Vec<u8>,
    scratch_canvas_metas: Vec<[u32; 4]>,
    scratch_atlas_full_pages: Vec<bool>,
    scratch_data_sets: Vec<((vk::Buffer, u64, u64), vk::DescriptorSet)>,
    fence: u64,
    aux_alloc_gen: u64,
    backdrop_copy_count: u64,
    kawase_pass_count: u64,
    partial_scissor_frames: u64,
    full_render_frames: u64,
    readback_buf: Option<(TrackedBuffer, u64)>,
    persistent_pools: DescriptorPoolChain,
    ctx: Arc<SharedVulkanContext>,
}

impl VulkanRenderer {
    fn from_parts(
        ctx: Arc<SharedVulkanContext>,
        tracker: Arc<GpuMemoryTracker>,
        persistent_pools: DescriptorPoolChain,
        ring: FrameRing,
        scene_bufs: SceneGpuBuffers,
        fallback_tex: TrackedImage,
        fallback_set: (vk::DescriptorPool, vk::DescriptorSet),
        presenter: Option<Box<dyn VulkanPresenter>>,
        offscreen: Option<OffscreenTarget>,
        render_format: vk::Format,
    ) -> Result<Self, RenderError> {
        let psos = ctx.psos_for_format(render_format)?;
        let buffer_count = presenter.as_ref().map_or(1, |p| p.image_count());
        Ok(Self {
            tracker,
            ring,
            scene_bufs,
            presenter,
            offscreen,
            render_format,
            psos,
            damage_tracker: DamageTracker::new(buffer_count),
            pending_damage: RenderDamage::Full,
            atlas_pages: Vec::with_capacity(4),
            atlas_seq: 0,
            fallback_tex,
            fallback_set,
            fallback_initialized: false,
            image_cache: AHashMap::new(),
            image_atlas_pages: Vec::new(),
            retired_image_allocs: VecDeque::new(),
            image_keys: Vec::new(),
            frame_seq: 0,
            backdrop: None,
            root_bd_cache: None,
            bd_blur_cache: Vec::new(),
            layers: (0, 0, Vec::new()),
            plan: BatchPlan::default(),
            plan_dl_gen: 0,
            uploaded_gen: 0,
            batch_rebuilds: 0,
            standalone_canvas_ranges: Vec::new(),
            micro_order_ranges: Vec::new(),
            standalone_canvas_tris: 0,
            micro_canvas_tris: 0,
            standalone_canvas_scratch: (Vec::new(), Vec::new()),
            micro_canvas_scratch: (Vec::new(), Vec::new()),
            canvas_upload: CanvasUploadState::default(),
            canvas_geom_uploads: 0,
            canvas_meta_uploads: 0,
            canvas_glow_uploads: 0,
            canvas_batches_coalesced: 0,
            scratch_pending_uploads: Vec::new(),
            scratch_pending_copies: Vec::new(),
            scratch_lstack: Vec::new(),
            scratch_layer_cleared: Vec::new(),
            scratch_layer_dirty: Vec::new(),
            scratch_layer_scissors: Vec::new(),
            scratch_vis_bytes: Vec::new(),
            scratch_canvas_metas: Vec::new(),
            scratch_atlas_full_pages: Vec::new(),
            scratch_data_sets: Vec::new(),
            fence: 0,
            aux_alloc_gen: 0,
            backdrop_copy_count: 0,
            kawase_pass_count: 0,
            partial_scissor_frames: 0,
            full_render_frames: 0,
            readback_buf: None,
            persistent_pools,
            ctx,
        })
    }

    fn build_with_context(
        ctx: Arc<SharedVulkanContext>,
        presenter: Option<Box<dyn VulkanPresenter>>,
        offscreen_spec: Option<(u32, u32, u32, u32)>,
        render_format: vk::Format,
    ) -> Result<Self, RenderError> {
        if let Some(parts) = take_prewarmed_parts(&ctx) {
            let offscreen = match offscreen_spec {
                Some((cw, ch, aw, ah)) => Some(make_offscreen(
                    &parts.ctx.device,
                    &parts.ctx.mem_props,
                    &parts.tracker,
                    cw,
                    ch,
                    aw,
                    ah,
                    render_format,
                )?),
                None => None,
            };
            return Self::from_parts(
                parts.ctx,
                parts.tracker,
                parts.persistent_pools,
                parts.ring,
                parts.scene_bufs,
                parts.fallback_tex,
                parts.fallback_set,
                presenter,
                offscreen,
                render_format,
            );
        }
        let tracker = Arc::new(GpuMemoryTracker::default());
        let persistent_pools = DescriptorPoolChain::new(ctx.device.clone());
        let ring = FrameRing::new(&ctx, &tracker)?;
        let fallback_tex = create_image_2d(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            1,
            1,
            fallback_rgba8_format(),
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let fallback_set = alloc_persistent_tex_set(&ctx, &persistent_pools, fallback_tex.view)?;
        let scene_bufs = SceneGpuBuffers::new(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            ctx.has_unified_memory,
        )?;
        let offscreen = match offscreen_spec {
            Some((cw, ch, aw, ah)) => Some(make_offscreen(
                &ctx.device,
                &ctx.mem_props,
                &tracker,
                cw,
                ch,
                aw,
                ah,
                render_format,
            )?),
            None => None,
        };
        Self::from_parts(
            ctx,
            tracker,
            persistent_pools,
            ring,
            scene_bufs,
            fallback_tex,
            fallback_set,
            presenter,
            offscreen,
            render_format,
        )
    }

    pub fn new_headless(width: u32, height: u32, mode: BackendMode) -> Result<Self, RenderError> {
        let (w, h) = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let ctx = acquire_shared_context(mode)?;
        Self::build_with_context(
            ctx,
            None,
            Some((w, h, w, h)),
            default_headless_render_format(),
        )
    }

    #[cfg(test)]
    pub(crate) fn new_headless_with_capacity(
        active_w: u32,
        active_h: u32,
        cap_w: u32,
        cap_h: u32,
        mode: BackendMode,
    ) -> Result<Self, RenderError> {
        let aw = active_w.clamp(1, MAX_SURFACE_DIM);
        let ah = active_h.clamp(1, MAX_SURFACE_DIM);
        let cw = cap_w.clamp(aw, MAX_SURFACE_DIM);
        let ch = cap_h.clamp(ah, MAX_SURFACE_DIM);
        let ctx = acquire_shared_context(mode)?;
        Self::build_with_context(
            ctx,
            None,
            Some((cw, ch, aw, ah)),
            default_headless_render_format(),
        )
    }

    pub fn new_for_wayland_handles(
        display_ptr: NonNull<c_void>,
        surface_ptr: NonNull<c_void>,
        width_px: u32,
        height_px: u32,
        mode: BackendMode,
        frosted_backdrop: bool,
    ) -> Result<Self, RenderError> {
        let (ctx, surface) = acquire_shared_context_for_wayland(mode, display_ptr, surface_ptr)?;
        let pres = match VulkanSwapchainPresenter::new(
            Arc::clone(&ctx),
            surface,
            width_px,
            height_px,
            false,
            frosted_backdrop,
        ) {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    ctx.surface_fn.destroy_surface(surface, None);
                }
                return Err(e);
            }
        };
        let fmt = pres.format();
        Self::build_with_context(ctx, Some(Box::new(pres)), None, fmt)
    }

    pub fn supports_translucent_surface(&self) -> bool {
        self.ctx.supports_dual_src_blend
            && self.presenter.as_ref().is_some_and(|p| p.is_translucent())
    }

    #[cfg(test)]
    pub(crate) fn new_with_presenter(
        mode: BackendMode,
        make_presenter: &mut dyn FnMut(
            &Arc<SharedVulkanContext>,
        ) -> Result<Box<dyn VulkanPresenter>, RenderError>,
    ) -> Result<Self, RenderError> {
        let ctx = acquire_shared_context(mode)?;
        let pres = make_presenter(&ctx)?;
        let fmt = pres.format();
        Self::build_with_context(ctx, Some(pres), None, fmt)
    }

    pub fn backend_name(&self) -> &'static str {
        self.ctx.backend_label
    }

    pub fn completed_fence(&self) -> u64 {
        self.fence
    }

    pub fn render_frame(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(packet, atlas, false)
    }

    pub fn render_first_frame(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError> {
        let stats = self.render_impl(packet, atlas, false)?;
        if !stats.skipped && self.presenter.is_some() {
            self.ring.drain(Some(&self.persistent_pools));
        }
        Ok(stats)
    }

    pub fn render_motion_only(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
    ) -> Result<RenderStats, RenderError> {
        self.render_impl(packet, atlas, true)
    }

    pub fn set_frame_damage(&mut self, damage: RenderDamage) {
        self.pending_damage = damage;
    }

    pub fn set_in_modal_loop(&mut self, in_modal: bool) {
        if let Some(pres) = self.presenter.as_mut() {
            pres.set_in_modal_loop(in_modal);
        }
    }

    pub fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|p| p.will_reconfigure_on_resize(width, height))
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        let (w, h) = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        if self
            .presenter
            .as_ref()
            .is_some_and(|p| p.will_reconfigure_on_resize(w, h))
        {
            self.ring.drain(Some(&self.persistent_pools));
            self.scene_bufs.clear_all_bound();
        }
        if let Some(pres) = self.presenter.as_mut()
            && pres.resize(w, h)?
        {
            self.damage_tracker.invalidate_all();
        }
        Ok(())
    }

    pub fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        self.ring.drain(Some(&self.persistent_pools));
        self.scene_bufs.clear_all_bound();
        let active = self.presenter.as_ref().map_or_else(
            || self.offscreen.as_ref().map_or((1, 1), |o| o.active),
            |p| p.active_dimensions(),
        );
        if let Some(off) = self.offscreen.as_ref()
            && should_trim_capacity(off.cap, off.active, AUX_TARGET_QUANTUM)
        {
            let (aw, ah) = off.active;
            self.offscreen = None;
            self.offscreen = Some(make_offscreen(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                aw,
                ah,
                aw,
                ah,
                self.render_format,
            )?);
            self.damage_tracker.invalidate_all();
        }
        let target = quantize_aux_capacity_clamped(active, (0, 0));
        if let Some(bd) = self.backdrop.as_ref()
            && should_trim_capacity(bd.cap, target, AUX_TARGET_QUANTUM)
        {
            self.backdrop = None;
        }
        self.root_bd_cache = None;
        self.bd_blur_cache.clear();
        self.readback_buf = None;
        if !self.layers.2.is_empty()
            && should_trim_capacity((self.layers.0, self.layers.1), target, AUX_TARGET_QUANTUM)
        {
            self.layers = (0, 0, Vec::new());
        }
        Ok(())
    }

    pub fn last_gpu_time_us(&self) -> f64 {
        self.ring.last_gpu_time_us()
    }

    pub fn last_gpu_time_us_opt(&self) -> Option<f64> {
        self.ring.last_gpu_time_us_opt()
    }

    pub fn flush_gpu_and_read_time_us(&mut self) -> Option<f64> {
        self.ring.drain(Some(&self.persistent_pools));
        self.scene_bufs.clear_all_bound();
        self.ring.last_gpu_time_us_opt()
    }

    pub fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        if self.presenter.is_some() {
            return Err(RenderError::Readback(
                "surface backend does not support readback".into(),
            ));
        }
        let off = self
            .offscreen
            .as_ref()
            .ok_or_else(|| RenderError::Readback("missing headless offscreen target".into()))?;
        let (img_handle, fmt, aw, ah) = (
            off.tex.image,
            off.tex.format,
            off.active.0.min(off.cap.0),
            off.active.1.min(off.cap.1),
        );
        self.readback_image_region(img_handle, fmt, aw, ah)
    }

    #[cfg(test)]
    pub(crate) fn readback_full_target(&mut self) -> Result<RgbaImage, RenderError> {
        let off = self
            .offscreen
            .as_ref()
            .ok_or_else(|| RenderError::Readback("no offscreen target".into()))?;
        let (img_handle, fmt, cw, ch) = (off.tex.image, off.tex.format, off.cap.0, off.cap.1);
        self.readback_image_region(img_handle, fmt, cw, ch)
    }

    pub fn batch_rebuilds(&self) -> u64 {
        self.batch_rebuilds
    }

    pub fn kawase_pass_count(&self) -> u64 {
        self.kawase_pass_count
    }

    pub fn gpu_telemetry(&self) -> GpuTelemetry {
        GpuTelemetry {
            command_allocators: self.command_allocator_count(),
            max_in_flight: self.max_observed_in_flight(),
            committed_gpu_bytes: self.committed_gpu_bytes(),
            gpu_alloc_count: self.gpu_resource_alloc_count(),
            partial_scissor_frames: self.partial_scissor_frames(),
            full_render_frames: self.full_render_frames(),
            swapchain_recreate_count: self.swapchain_recreate_count(),
            resize_buffers_count: self.resize_buffers_count(),
            dirty_present_count: self.dirty_present_count(),
            current_max_latency: self.current_max_latency(),
            last_gpu_time_us: self.last_gpu_time_us(),
            upload_arena_reallocs: self.upload_arena_realloc_count(),
            canvas_geom_uploads: self.canvas_geom_uploads,
            canvas_meta_uploads: self.canvas_meta_uploads,
            canvas_glow_uploads: self.canvas_glow_uploads,
            canvas_batches_coalesced: self.canvas_batches_coalesced,
        }
    }

    pub fn upload_arena_realloc_count(&self) -> u64 {
        self.ring.upload_arena_realloc_count()
    }

    pub fn committed_gpu_bytes(&self) -> u64 {
        self.tracker.committed_bytes()
    }

    pub fn gpu_resource_alloc_count(&self) -> u64 {
        self.tracker.alloc_count()
    }

    pub fn command_allocator_count(&self) -> usize {
        self.ring.allocator_count()
    }

    pub fn max_observed_in_flight(&self) -> usize {
        self.ring.max_observed_in_flight()
    }

    pub fn partial_scissor_frames(&self) -> u64 {
        self.partial_scissor_frames
    }

    pub fn full_render_frames(&self) -> u64 {
        self.full_render_frames
    }

    pub fn swapchain_recreate_count(&self) -> u64 {
        self.presenter
            .as_ref()
            .map_or(0, |p| p.swapchain_recreate_count())
    }

    pub fn resize_buffers_count(&self) -> u64 {
        self.presenter
            .as_ref()
            .map_or(0, |p| p.resize_buffers_count())
    }

    pub fn dirty_present_count(&self) -> u64 {
        0
    }

    pub fn current_max_latency(&self) -> u32 {
        self.presenter
            .as_ref()
            .map_or(1, |p| p.current_max_latency())
    }

    #[cfg(test)]
    pub(crate) fn aux_alloc_generation(&self) -> u64 {
        self.aux_alloc_gen
    }

    #[cfg(test)]
    pub(crate) fn backdrop_copy_count(&self) -> u64 {
        self.backdrop_copy_count
    }

    #[cfg(test)]
    pub(crate) fn backdrop_capacity(&self) -> Option<(u32, u32)> {
        self.backdrop.as_ref().map(|b| b.cap)
    }

    #[cfg(test)]
    pub(crate) fn image_atlas_page_count(&self) -> usize {
        self.image_atlas_pages.len()
    }

    #[cfg(test)]
    pub(crate) fn image_cache_len(&self) -> usize {
        self.image_cache.len()
    }

    #[cfg(test)]
    pub(crate) fn has_cached_image(&self, id: ResourceId) -> bool {
        self.image_cache.keys().any(|k| k.0 == id)
    }

    #[cfg(test)]
    pub(crate) fn tracker_ref(&self) -> &Arc<GpuMemoryTracker> {
        &self.tracker
    }

    #[cfg(test)]
    pub(crate) fn ring_mut(&mut self) -> &mut FrameRing {
        &mut self.ring
    }

    #[cfg(test)]
    pub(crate) fn has_unified_memory(&self) -> bool {
        self.ctx.has_unified_memory
    }

    #[cfg(test)]
    pub(crate) fn context(&self) -> &Arc<SharedVulkanContext> {
        &self.ctx
    }

    #[cfg(test)]
    pub(crate) fn surface_capacity_dimensions(&self) -> Option<(u32, u32)> {
        self.presenter.as_ref().map(|p| p.active_dimensions())
    }

    fn touch_cached_image(&mut self, key: (ResourceId, u32, u32)) {
        if let Some(entry) = self.image_cache.get_mut(&key) {
            entry.last_used_frame = self.frame_seq;
        }
    }

    fn readback_image_region(
        &mut self,
        image: vk::Image,
        format: vk::Format,
        width: u32,
        height: u32,
    ) -> Result<RgbaImage, RenderError> {
        let w = width.clamp(1, MAX_SURFACE_DIM);
        let h = height.clamp(1, MAX_SURFACE_DIM);
        let unpadded = u64::from(w) * 4;
        let align = self
            .ctx
            .optimal_buffer_copy_row_pitch_alignment
            .max(TEXTURE_UPLOAD_ROW_ALIGNMENT);
        let row_pitch = (unpadded.div_ceil(align) * align) as u32;
        let total = u64::from(row_pitch) * u64::from(h);
        if self
            .readback_buf
            .as_ref()
            .is_none_or(|(_, cap)| *cap < total)
        {
            self.readback_buf = None;
            let buf = create_buffer(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                total,
                vk::BufferUsageFlags::TRANSFER_DST,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .map_err(|e| readback_err(e.to_string()))?;
            self.readback_buf = Some((buf, total));
        }
        let rb_handle = self.readback_buf.as_ref().expect("readback buf").0.buffer;

        let (slot_idx, _) = self
            .ring
            .wait_current_slot(Some(&self.persistent_pools))
            .map_err(|e| readback_err(e.to_string()))?;
        self.scene_bufs.clear_slot_bound(slot_idx);
        let cmd = self
            .ring
            .begin_slot_commands(slot_idx)
            .map_err(|e| readback_err(e.to_string()))?;
        let off_layout = self
            .offscreen
            .as_mut()
            .map_or(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, |o| o.tex.layout);
        let mut cur_layout = off_layout;
        transition_image(
            &self.ctx.device,
            cmd,
            image,
            &mut cur_layout,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        );
        if let Some(off) = self.offscreen.as_mut() {
            off.tex.layout = cur_layout;
        }
        let region = [vk::BufferImageCopy::default()
            .buffer_offset(0)
            .buffer_row_length(row_pitch / 4)
            .buffer_image_height(h)
            .image_subresource(vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .image_offset(vk::Offset3D { x: 0, y: 0, z: 0 })
            .image_extent(vk::Extent3D {
                width: w,
                height: h,
                depth: 1,
            })];
        unsafe {
            self.ctx.device.cmd_copy_image_to_buffer(
                cmd,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                rb_handle,
                &region,
            );
        }
        let mem_barrier = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)];
        let dep = vk::DependencyInfo::default().memory_barriers(&mem_barrier);
        unsafe {
            self.ctx.device.cmd_pipeline_barrier2(cmd, &dep);
        }
        self.ring
            .submit_slot(slot_idx, None, None)
            .map_err(|e| readback_err(e.to_string()))?;
        self.ring.drain(Some(&self.persistent_pools));
        self.scene_bufs.clear_all_bound();

        let ptr = self
            .readback_buf
            .as_ref()
            .expect("readback buf")
            .0
            .mapped
            .ok_or_else(|| readback_err("readback buffer not mapped"))?
            .as_ptr();
        let mapped = unsafe { std::slice::from_raw_parts(ptr.cast_const(), total as usize) };
        let (u, p) = (unpadded as usize, row_pitch as usize);
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for r in 0..h as usize {
            pixels[r * u..(r + 1) * u].copy_from_slice(&mapped[r * p..r * p + u]);
        }
        let is_bgra = format == vk::Format::B8G8R8A8_SRGB;
        for px in pixels.as_chunks_mut::<4>().0 {
            if is_bgra {
                px.swap(0, 2);
            }
            if px[3] != 0 && px[3] != 255 {
                let inv = 255.0 / px[3] as f32;
                px[..3].iter_mut().for_each(|ch| {
                    *ch = linear_to_srgb_u8(srgb_u8_to_linear(*ch) * inv);
                });
            }
        }
        Ok(RgbaImage {
            width: w,
            height: h,
            pixels,
        })
    }

    fn sync_atlas(
        &mut self,
        slot: usize,
        atlas: &dyn AtlasSource,
        uploads: &mut Vec<PendingTexUpload>,
    ) -> Result<u64, RenderError> {
        if self.atlas_seq == atlas.current_seq() && self.atlas_pages.len() == atlas.page_count() {
            return Ok(0);
        }
        let (mut uploaded, sz) = (0u64, (atlas.page_size() as u32).clamp(1, MAX_SURFACE_DIM));
        let page_count = atlas.page_count();
        let mut full_pages = std::mem::take(&mut self.scratch_atlas_full_pages);
        full_pages.clear();
        full_pages.resize(page_count, false);
        let offset_align = self.ctx.optimal_buffer_copy_offset_alignment;
        let row_pitch_align = self
            .ctx
            .optimal_buffer_copy_row_pitch_alignment
            .max(TEXTURE_UPLOAD_ROW_ALIGNMENT);
        let res = (|| -> Result<u64, RenderError> {
            let mut dirty_count = 0usize;
            let inc_ok = atlas
                .for_each_dirty_rect_since(self.atlas_seq, &mut |_| dirty_count += 1)
                .is_some();
            for (idx, full) in full_pages.iter_mut().enumerate() {
                let page_info = atlas.page_ref(idx as u16).expect("valid atlas page");
                let (kind, s, ep, rev, px) = (
                    page_info.kind,
                    page_info.size,
                    page_info.epoch,
                    page_info.revision,
                    page_info.pixels,
                );
                let fmt = match kind {
                    AtlasKind::Mask => vk::Format::R8_UNORM,
                    AtlasKind::Color => vk::Format::R8G8B8A8_SRGB,
                };
                let need_new = idx >= self.atlas_pages.len() || self.atlas_pages[idx].kind != kind;
                if need_new {
                    let tex = create_image_2d(
                        &self.ctx.device,
                        &self.ctx.mem_props,
                        &self.tracker,
                        sz,
                        sz,
                        fmt,
                        vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                    )?;
                    let set =
                        alloc_persistent_tex_set(&self.ctx, &self.persistent_pools, tex.view)?;
                    if idx < self.atlas_pages.len() {
                        let old_page = std::mem::replace(
                            &mut self.atlas_pages[idx],
                            AtlasPageGpu {
                                tex,
                                set,
                                kind,
                                epoch: 0,
                                rev: 0,
                            },
                        );
                        self.ring.slots[slot].retired_images.push(old_page.tex);
                        self.ring.slots[slot]
                            .retired_persistent_sets
                            .push(old_page.set);
                    } else {
                        self.atlas_pages.push(AtlasPageGpu {
                            tex,
                            set,
                            kind,
                            epoch: 0,
                            rev: 0,
                        });
                    }
                }
                let p = &mut self.atlas_pages[idx];
                if need_new || p.epoch != ep || (!inc_ok && p.rev != rev) {
                    let used_h = clamp_atlas_used_height(atlas.page_used_height(idx as u16), s);
                    if used_h > 0 {
                        let bpp = kind.bytes_per_pixel();
                        let slice_len = used_h as usize * s as usize * bpp;
                        let frame_slot = &mut self.ring.slots[slot];
                        let (src_buf, src_offset, bytes_per_row, _) =
                            frame_slot.upload.alloc_tex_upload(
                                &self.ctx.device,
                                &self.ctx.mem_props,
                                &self.tracker,
                                &mut frame_slot.retired_buffers,
                                s as u32,
                                used_h as u32,
                                bpp,
                                &px[..slice_len],
                                offset_align,
                                row_pitch_align,
                            )?;
                        uploads.push(PendingTexUpload {
                            dst: p.tex.image,
                            dst_x: 0,
                            dst_y: 0,
                            width: s as u32,
                            height: used_h as u32,
                            bytes_per_pixel: bpp,
                            src_buf,
                            src_offset,
                            bytes_per_row,
                        });
                        uploaded += slice_len as u64;
                    }
                    p.epoch = ep;
                    *full = true;
                }
                p.rev = rev;
            }
            if inc_ok && dirty_count > 0 {
                let mut upload_err: Option<RenderError> = None;
                let _ = atlas.for_each_dirty_rect_since(self.atlas_seq, &mut |r| {
                    if upload_err.is_some() {
                        return;
                    }
                    let i = r.page as usize;
                    if !full_pages[i]
                        && let Some(p) = self.atlas_pages.get(i)
                        && p.epoch == r.epoch
                        && r.width > 0
                        && r.height > 0
                    {
                        let bpp = p.kind.bytes_per_pixel();
                        let frame_slot = &mut self.ring.slots[slot];
                        match frame_slot.upload.alloc_tex_upload(
                            &self.ctx.device,
                            &self.ctx.mem_props,
                            &self.tracker,
                            &mut frame_slot.retired_buffers,
                            r.width as u32,
                            r.height as u32,
                            bpp,
                            r.pixels,
                            offset_align,
                            row_pitch_align,
                        ) {
                            Ok((src_buf, src_offset, bytes_per_row, _)) => {
                                uploads.push(PendingTexUpload {
                                    dst: p.tex.image,
                                    dst_x: r.x as u32,
                                    dst_y: r.y as u32,
                                    width: r.width as u32,
                                    height: r.height as u32,
                                    bytes_per_pixel: bpp,
                                    src_buf,
                                    src_offset,
                                    bytes_per_row,
                                });
                                uploaded += r.pixels.len() as u64;
                            }
                            Err(e) => upload_err = Some(e),
                        }
                    }
                });
                if let Some(e) = upload_err {
                    return Err(e);
                }
            }
            self.atlas_seq = atlas.current_seq();
            Ok(uploaded)
        })();
        self.scratch_atlas_full_pages = full_pages;
        res
    }

    fn upload_canvases(
        &mut self,
        slot: usize,
        slot_fences: &[vk::Fence; FRAME_RING_SLOTS],
        packet: &FramePacket<'_>,
        pending_copies: &mut Vec<PendingBufferCopy>,
    ) -> Result<(), RenderError> {
        let delta = self.canvas_upload.check(
            packet.canvases,
            &self.plan.canvas_order,
            packet.canvas_glows,
        );
        if !delta.any() {
            return Ok(());
        }
        self.canvas_upload.invalidate();
        let frame_slot = &mut self.ring.slots[slot];
        if delta.standalone_geom_dirty {
            self.standalone_canvas_ranges.clear();
            self.standalone_canvas_tris = 0;
            self.standalone_canvas_scratch.0.clear();
            self.standalone_canvas_scratch.1.clear();
            for ch in packet.canvases {
                if ch.tess.is_micro_batchable() {
                    self.standalone_canvas_ranges.push((0, 0, 0));
                    continue;
                }
                let (bv, fi, ic) = (
                    self.standalone_canvas_scratch.0.len() as i32,
                    self.standalone_canvas_scratch.1.len() as u32,
                    ch.tess.indices.len() as u32,
                );
                self.standalone_canvas_tris += ch.tess.indices.len() / 3;
                self.standalone_canvas_scratch
                    .0
                    .extend_from_slice(&ch.tess.vertices);
                self.standalone_canvas_scratch
                    .1
                    .extend_from_slice(&ch.tess.indices);
                self.standalone_canvas_ranges.push((fi, ic, bv));
            }
            let vb_bytes: &[u8] = bytemuck::cast_slice(&self.standalone_canvas_scratch.0);
            let ib_bytes: &[u8] = bytemuck::cast_slice(&self.standalone_canvas_scratch.1);
            for (buf, bytes) in [
                (&mut self.scene_bufs.standalone_canvas_vb, vb_bytes),
                (&mut self.scene_bufs.standalone_canvas_ib, ib_bytes),
            ] {
                buf.upload_bytes_sync(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    slot,
                    Some(slot_fences),
                    &mut frame_slot.upload,
                    &mut frame_slot.retired_buffers,
                    pending_copies,
                    bytes,
                )?;
            }
            self.canvas_geom_uploads += 1;
        }
        if delta.micro_geom_dirty {
            self.micro_order_ranges.clear();
            self.micro_canvas_tris = 0;
            self.micro_canvas_scratch.0.clear();
            self.micro_canvas_scratch.1.clear();
            let mut total_verts = 0usize;
            let mut total_inds = 0usize;
            for &canvas_idx in &self.plan.canvas_order {
                if let Some(ch) = packet.canvases.get(canvas_idx as usize) {
                    total_verts += ch.tess.vertices.len();
                    total_inds += ch.tess.indices.len();
                }
            }
            self.micro_canvas_scratch.0.reserve(total_verts);
            self.micro_canvas_scratch.1.reserve(total_inds);
            self.micro_order_ranges
                .reserve(self.plan.canvas_order.len());
            for &canvas_idx in &self.plan.canvas_order {
                let Some(ch) = packet.canvases.get(canvas_idx as usize) else {
                    self.micro_order_ranges.push((0, 0));
                    continue;
                };
                let v_base_usize = self.micro_canvas_scratch.0.len();
                let v_base = v_base_usize as u32;
                let fi = self.micro_canvas_scratch.1.len() as u32;
                let ic = ch.tess.indices.len() as u32;
                self.micro_canvas_tris += ch.tess.indices.len() / 3;
                self.micro_canvas_scratch
                    .0
                    .extend_from_slice(&ch.tess.vertices);
                for v in &mut self.micro_canvas_scratch.0[v_base_usize..] {
                    v.meta_idx = canvas_idx;
                }
                if v_base == 0 {
                    self.micro_canvas_scratch
                        .1
                        .extend_from_slice(&ch.tess.indices);
                } else {
                    self.micro_canvas_scratch
                        .1
                        .extend(ch.tess.indices.iter().map(|&i| i.wrapping_add(v_base)));
                }
                self.micro_order_ranges.push((fi, ic));
            }
            let vb_bytes: &[u8] = bytemuck::cast_slice(&self.micro_canvas_scratch.0);
            let ib_bytes: &[u8] = bytemuck::cast_slice(&self.micro_canvas_scratch.1);
            for (buf, bytes) in [
                (&mut self.scene_bufs.micro_canvas_vb, vb_bytes),
                (&mut self.scene_bufs.micro_canvas_ib, ib_bytes),
            ] {
                buf.upload_bytes_sync(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    slot,
                    Some(slot_fences),
                    &mut frame_slot.upload,
                    &mut frame_slot.retired_buffers,
                    pending_copies,
                    bytes,
                )?;
            }
            self.canvas_geom_uploads += 1;
        }
        if delta.meta_dirty {
            self.scratch_canvas_metas.clear();
            for ch in packet.canvases {
                self.scratch_canvas_metas
                    .push([ch.clip_id, ch.motion_id, 0u32, 0u32]);
            }
            let meta_fb = [[0u32; 4]];
            let meta_bytes: &[u8] = bytemuck::cast_slice(if self.scratch_canvas_metas.is_empty() {
                &meta_fb[..]
            } else {
                &self.scratch_canvas_metas[..]
            });
            self.scene_bufs.canvas_metas.upload_bytes_sync(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                slot,
                Some(slot_fences),
                &mut frame_slot.upload,
                &mut frame_slot.retired_buffers,
                pending_copies,
                meta_bytes,
            )?;
            self.canvas_meta_uploads += 1;
        }
        if delta.glows_dirty {
            let glow_fb = [GpuCanvasGlow::default()];
            let glow_bytes: &[u8] = bytemuck::cast_slice(if packet.canvas_glows.is_empty() {
                &glow_fb[..]
            } else {
                packet.canvas_glows
            });
            self.scene_bufs.canvas_glows.upload_bytes_sync(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                slot,
                Some(slot_fences),
                &mut frame_slot.upload,
                &mut frame_slot.retired_buffers,
                pending_copies,
                glow_bytes,
            )?;
            self.canvas_glow_uploads += 1;
        }
        self.canvas_upload.record(
            packet.canvases,
            &self.plan.canvas_order,
            packet.canvas_glows,
        );
        Ok(())
    }

    fn recycle_retired_image_allocs(&mut self, completed_fence: u64) {
        while let Some(&(fence, _, _)) = self.retired_image_allocs.front() {
            if fence > completed_fence {
                break;
            }
            let (_, page_idx, alloc_id) = self
                .retired_image_allocs
                .pop_front()
                .expect("retired image alloc");
            self.image_atlas_pages[page_idx]
                .allocator
                .deallocate(alloc_id);
        }
    }

    fn allocate_in_image_atlas(
        &mut self,
        w: u32,
        h: u32,
        completed_fence: u64,
    ) -> Result<(usize, AllocId, u32, u32), RenderError> {
        self.recycle_retired_image_allocs(completed_fence);
        let req = size2((w + 2) as i32, (h + 2) as i32);
        for (page_idx, page) in self.image_atlas_pages.iter_mut().enumerate() {
            if let Some(alloc) = page.allocator.allocate(req) {
                return Ok((
                    page_idx,
                    alloc.id,
                    alloc.rectangle.min.x as u32,
                    alloc.rectangle.min.y as u32,
                ));
            }
        }
        let tex = create_image_2d(
            &self.ctx.device,
            &self.ctx.mem_props,
            &self.tracker,
            IMAGE_ATLAS_PAGE_SIZE,
            IMAGE_ATLAS_PAGE_SIZE,
            vk::Format::R8G8B8A8_SRGB,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let set = alloc_persistent_tex_set(&self.ctx, &self.persistent_pools, tex.view)?;
        let mut allocator = AtlasAllocator::new(size2(
            IMAGE_ATLAS_PAGE_SIZE as i32,
            IMAGE_ATLAS_PAGE_SIZE as i32,
        ));
        let alloc = allocator
            .allocate(req)
            .expect("small image fits in fresh atlas page");
        let page_idx = self.image_atlas_pages.len();
        self.image_atlas_pages.push(ImageAtlasPage {
            tex,
            set,
            allocator,
        });
        Ok((
            page_idx,
            alloc.id,
            alloc.rectangle.min.x as u32,
            alloc.rectangle.min.y as u32,
        ))
    }

    fn resolve_tex_set(&self, source: TexSource) -> Option<vk::DescriptorSet> {
        match source {
            TexSource::Atlas(p) => Some(
                self.atlas_pages
                    .get(p as usize)
                    .map_or(self.fallback_set.1, |x| x.set.1),
            ),
            TexSource::Image(i) => self.image_keys.get(i as usize).and_then(|k| {
                k.and_then(|k| {
                    self.image_cache.get(&k).map(|entry| match &entry.storage {
                        ImageStorage::Atlas { page, .. } => self.image_atlas_pages[*page].set.1,
                        ImageStorage::Dedicated { set, .. } => set.1,
                    })
                })
            }),
        }
    }

    fn remap_plan_image_atlas_uvs(&mut self) {
        for batch in &self.plan.batches {
            if let RenderBatch::TexQuads {
                start,
                count,
                source: TexSource::Image(img_idx),
            } = *batch
                && let Some(Some(key)) = self.image_keys.get(img_idx as usize)
                && let Some(entry) = self.image_cache.get(key)
                && let ImageStorage::Atlas { uv_rect, .. } = entry.storage
            {
                let du = uv_rect[2] - uv_rect[0];
                let dv = uv_rect[3] - uv_rect[1];
                let s = start as usize;
                let e = s + count as usize;
                for q in &mut self.plan.tex_quads[s..e] {
                    q.uv = [
                        uv_rect[0] + q.uv[0] * du,
                        uv_rect[1] + q.uv[1] * dv,
                        uv_rect[0] + q.uv[2] * du,
                        uv_rect[1] + q.uv[3] * dv,
                    ];
                }
            }
        }
    }

    fn upload_images(
        &mut self,
        slot: usize,
        packet: &FramePacket<'_>,
        uploads: &mut Vec<PendingTexUpload>,
    ) -> Result<(), RenderError> {
        let pending_fence = self.ring.slots[slot].fence_value.max(self.fence + 1);
        let completed_fence = self.ring.completed_fence();
        let frame_seq = self.frame_seq;
        self.recycle_retired_image_allocs(completed_fence);
        self.image_keys.clear();
        let offset_align = self.ctx.optimal_buffer_copy_offset_alignment;
        let row_pitch_align = self
            .ctx
            .optimal_buffer_copy_row_pitch_alignment
            .max(TEXTURE_UPLOAD_ROW_ALIGNMENT);
        for (rid, img) in packet.images {
            if img.width == 0 || img.height == 0 {
                self.image_keys.push(None);
                continue;
            }
            let (w, h) = (
                img.width.min(MAX_SURFACE_DIM),
                img.height.min(MAX_SURFACE_DIM),
            );
            let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if img.pixels.len() < need {
                self.image_keys.push(None);
                continue;
            }
            let key = (*rid, w, h);
            if let Some(entry) = self.image_cache.get_mut(&key) {
                entry.last_used_frame = frame_seq;
            } else if w <= SMALL_IMAGE_MAX_DIM && h <= SMALL_IMAGE_MAX_DIM {
                let (page_idx, alloc_id, dst_x, dst_y) =
                    self.allocate_in_image_atlas(w, h, completed_fence)?;
                let padded = pad_srgb_rgba8_1px(w, h, &img.pixels[..need]);
                let frame_slot = &mut self.ring.slots[slot];
                let (src_buf, src_offset, bytes_per_row, _) = frame_slot.upload.alloc_tex_upload(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    &mut frame_slot.retired_buffers,
                    w + 2,
                    h + 2,
                    4,
                    &padded,
                    offset_align,
                    row_pitch_align,
                )?;
                let page = &self.image_atlas_pages[page_idx];
                uploads.push(PendingTexUpload {
                    dst: page.tex.image,
                    dst_x,
                    dst_y,
                    width: w + 2,
                    height: h + 2,
                    bytes_per_pixel: 4,
                    src_buf,
                    src_offset,
                    bytes_per_row,
                });
                let inv = 1.0 / IMAGE_ATLAS_PAGE_SIZE as f32;
                let uv_rect = [
                    (dst_x + 1) as f32 * inv,
                    (dst_y + 1) as f32 * inv,
                    (dst_x + 1 + w) as f32 * inv,
                    (dst_y + 1 + h) as f32 * inv,
                ];
                self.image_cache.insert(
                    key,
                    ImageGpuEntry {
                        storage: ImageStorage::Atlas {
                            page: page_idx,
                            alloc_id,
                            uv_rect,
                        },
                        last_used_frame: frame_seq,
                    },
                );
            } else {
                let tex = create_image_2d(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    w,
                    h,
                    vk::Format::R8G8B8A8_SRGB,
                    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                )?;
                let set = alloc_persistent_tex_set(&self.ctx, &self.persistent_pools, tex.view)?;
                let frame_slot = &mut self.ring.slots[slot];
                let (src_buf, src_offset, bytes_per_row, _) = frame_slot.upload.alloc_tex_upload(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    &mut frame_slot.retired_buffers,
                    w,
                    h,
                    4,
                    &img.pixels[..need],
                    offset_align,
                    row_pitch_align,
                )?;
                uploads.push(PendingTexUpload {
                    dst: tex.image,
                    dst_x: 0,
                    dst_y: 0,
                    width: w,
                    height: h,
                    bytes_per_pixel: 4,
                    src_buf,
                    src_offset,
                    bytes_per_row,
                });
                self.image_cache.insert(
                    key,
                    ImageGpuEntry {
                        storage: ImageStorage::Dedicated { tex, set },
                        last_used_frame: frame_seq,
                    },
                );
            }
            self.image_keys.push(Some(key));
        }
        if self.image_cache.len() > IMAGE_CACHE_MAX_ENTRIES {
            let excess = self.image_cache.len() - IMAGE_CACHE_MAX_ENTRIES;
            let mut candidates: Vec<(u64, (ResourceId, u32, u32))> = self
                .image_cache
                .iter()
                .filter(|(_, entry)| entry.last_used_frame < frame_seq)
                .map(|(&key, entry)| (entry.last_used_frame, key))
                .collect();
            candidates.sort_unstable_by_key(|&(used, key)| (used, key.0.0, key.1, key.2));
            for (_, key) in candidates.into_iter().take(excess) {
                let entry = self.image_cache.remove(&key).expect("cached image");
                match entry.storage {
                    ImageStorage::Atlas { page, alloc_id, .. } => {
                        self.retired_image_allocs
                            .push_back((pending_fence, page, alloc_id));
                    }
                    ImageStorage::Dedicated { tex, set } => {
                        self.ring.slots[slot].retired_images.push(tex);
                        self.ring.slots[slot].retired_persistent_sets.push(set);
                    }
                }
            }
        }
        Ok(())
    }

    fn create_aux_image(&self, w: u32, h: u32) -> Result<TrackedImage, RenderError> {
        create_image_2d(
            &self.ctx.device,
            &self.ctx.mem_props,
            &self.tracker,
            w,
            h,
            self.render_format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
        )
    }

    fn reuse_or_create_aux_tex(
        &mut self,
        slot: usize,
        prev: Option<(TrackedImage, (u32, u32))>,
        cap: (u32, u32),
    ) -> Result<TrackedImage, RenderError> {
        if let Some((tex, prev_cap)) = prev {
            if prev_cap == cap {
                return Ok(tex);
            }
            self.ring.slots[slot].retired_images.push(tex);
        }
        self.create_aux_image(cap.0, cap.1)
    }

    fn ensure_aux_targets(
        &mut self,
        slot: usize,
        tw: u32,
        th: u32,
        has_bd: bool,
        max_layer_depth: usize,
    ) -> Result<(), RenderError> {
        let (tw, th) = (tw.clamp(1, MAX_SURFACE_DIM), th.clamp(1, MAX_SURFACE_DIM));
        if has_bd {
            let cur_cap = self.backdrop.as_ref().map_or((0, 0), |t| t.cap);
            let (cw, ch) = quantize_aux_capacity_clamped((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                if let Some(old) = self.backdrop.take() {
                    for t in old.targets {
                        self.ring.slots[slot].retired_images.push(t);
                    }
                }
                let targets = [
                    self.create_aux_image(cw, ch)?,
                    self.create_aux_image((cw / 2).max(1), (ch / 2).max(1))?,
                    self.create_aux_image((cw / 4).max(1), (ch / 4).max(1))?,
                ];
                self.backdrop = Some(BackdropTargets {
                    cap: (cw, ch),
                    targets,
                });
                self.aux_alloc_gen += 1;
            }
        }
        if max_layer_depth > 0 {
            let cur_cap = (self.layers.0, self.layers.1);
            let (cw, ch) = quantize_aux_capacity_clamped((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                let (_, _, old_layers) = std::mem::replace(&mut self.layers, (cw, ch, Vec::new()));
                for l in old_layers {
                    self.ring.slots[slot].retired_images.push(l);
                }
            }
            while self.layers.2.len() < max_layer_depth {
                let aux = self.create_aux_image(cw, ch)?;
                self.layers.2.push(aux);
                self.aux_alloc_gen += 1;
            }
        }
        Ok(())
    }

    fn ensure_frame_psos(
        psos_bank: &PsoBank,
        batches: &[RenderBatch],
        packet: &FramePacket<'_>,
        need_zero_clear: bool,
        need_layer_blit: bool,
    ) -> Result<[Option<vk::Pipeline>; PSO_COUNT], RenderError> {
        let mut mask = (1u16 << P_QUAD) | (1u16 << P_TEX);
        let has_layers = batches
            .iter()
            .any(|b| matches!(b, RenderBatch::PushLayer { .. } | RenderBatch::PopLayer));
        let has_bd = has_visible_backdrops(packet);
        if has_bd || need_zero_clear {
            mask |= 1u16 << P_KAWASE_DOWN;
        }
        if has_bd {
            mask |= 1u16 << P_BD_COMP;
        }
        if !packet.canvases.is_empty() {
            mask |= 1u16 << P_CANVAS;
        }
        if !packet.canvas_glows.is_empty() {
            mask |= 1u16 << P_CANVAS_GLOW;
        }
        if !packet.brand_loaders.is_empty() {
            mask |= 1u16 << P_BRAND_LOADER;
        }
        if has_layers || need_layer_blit {
            mask |= 1u16 << P_LAYER;
        }
        let mut psos: [Option<vk::Pipeline>; PSO_COUNT] = [None; PSO_COUNT];
        for (idx, slot) in psos.iter_mut().enumerate() {
            if (mask & (1u16 << idx)) != 0 {
                *slot = Some(psos_bank.try_get(idx)?);
            }
        }
        Ok(psos)
    }

    fn flush_pending_uploads_and_copies(
        &mut self,
        cmd: vk::CommandBuffer,
        pending_buf_copies: &[PendingBufferCopy],
        pending_tex_uploads: &[PendingTexUpload],
    ) {
        if !pending_buf_copies.is_empty() {
            for copy in pending_buf_copies.iter() {
                let regions = [vk::BufferCopy::default()
                    .src_offset(copy.src_offset)
                    .dst_offset(0)
                    .size(copy.size)];
                unsafe {
                    self.ctx
                        .device
                        .cmd_copy_buffer(cmd, copy.src, copy.dst, &regions);
                }
            }
            let mem_barrier = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(
                    vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT
                        | vk::PipelineStageFlags2::INDEX_INPUT
                        | vk::PipelineStageFlags2::VERTEX_SHADER
                        | vk::PipelineStageFlags2::FRAGMENT_SHADER,
                )
                .dst_access_mask(
                    vk::AccessFlags2::VERTEX_ATTRIBUTE_READ
                        | vk::AccessFlags2::INDEX_READ
                        | vk::AccessFlags2::SHADER_STORAGE_READ,
                )];
            let dep = vk::DependencyInfo::default().memory_barriers(&mem_barrier);
            unsafe {
                self.ctx.device.cmd_pipeline_barrier2(cmd, &dep);
            }
        }
        if !pending_tex_uploads.is_empty() {
            let mut pre_barriers: Vec<vk::ImageMemoryBarrier2<'static>> =
                Vec::with_capacity(pending_tex_uploads.len());
            let mut seen_imgs: Vec<vk::Image> = Vec::with_capacity(pending_tex_uploads.len());
            for up in pending_tex_uploads.iter() {
                if !seen_imgs.contains(&up.dst) {
                    seen_imgs.push(up.dst);
                    let cur = self.lookup_tracked_image_layout(up.dst);
                    let (src_stage, src_access) = layout_stage_access(cur);
                    pre_barriers.push(image_barrier2(
                        up.dst,
                        cur,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        src_stage,
                        src_access,
                        vk::PipelineStageFlags2::TRANSFER,
                        vk::AccessFlags2::TRANSFER_WRITE,
                    ));
                }
            }
            let pre_dep = vk::DependencyInfo::default().image_memory_barriers(&pre_barriers);
            unsafe {
                self.ctx.device.cmd_pipeline_barrier2(cmd, &pre_dep);
            }
            for up in pending_tex_uploads.iter() {
                let row_len = up.bytes_per_row / (up.bytes_per_pixel.max(1) as u32);
                let regions = [vk::BufferImageCopy::default()
                    .buffer_offset(up.src_offset)
                    .buffer_row_length(row_len)
                    .buffer_image_height(up.height)
                    .image_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    })
                    .image_offset(vk::Offset3D {
                        x: up.dst_x as i32,
                        y: up.dst_y as i32,
                        z: 0,
                    })
                    .image_extent(vk::Extent3D {
                        width: up.width,
                        height: up.height,
                        depth: 1,
                    })];
                unsafe {
                    self.ctx.device.cmd_copy_buffer_to_image(
                        cmd,
                        up.src_buf,
                        up.dst,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &regions,
                    );
                }
            }
            let post_barriers: Vec<vk::ImageMemoryBarrier2<'static>> = seen_imgs
                .iter()
                .map(|&img| {
                    self.set_tracked_image_layout(img, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
                    image_barrier2(
                        img,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        vk::PipelineStageFlags2::TRANSFER,
                        vk::AccessFlags2::TRANSFER_WRITE,
                        vk::PipelineStageFlags2::FRAGMENT_SHADER,
                        vk::AccessFlags2::SHADER_SAMPLED_READ,
                    )
                })
                .collect();
            let post_dep = vk::DependencyInfo::default().image_memory_barriers(&post_barriers);
            unsafe {
                self.ctx.device.cmd_pipeline_barrier2(cmd, &post_dep);
            }
        }
    }

    fn lookup_tracked_image_layout(&self, img: vk::Image) -> vk::ImageLayout {
        if self.fallback_tex.image == img {
            return self.fallback_tex.layout;
        }
        for p in &self.atlas_pages {
            if p.tex.image == img {
                return p.tex.layout;
            }
        }
        for p in &self.image_atlas_pages {
            if p.tex.image == img {
                return p.tex.layout;
            }
        }
        for entry in self.image_cache.values() {
            if let ImageStorage::Dedicated { tex, .. } = &entry.storage
                && tex.image == img
            {
                return tex.layout;
            }
        }
        vk::ImageLayout::UNDEFINED
    }

    fn set_tracked_image_layout(&mut self, img: vk::Image, layout: vk::ImageLayout) {
        if self.fallback_tex.image == img {
            self.fallback_tex.layout = layout;
            return;
        }
        for p in &mut self.atlas_pages {
            if p.tex.image == img {
                p.tex.layout = layout;
                return;
            }
        }
        for p in &mut self.image_atlas_pages {
            if p.tex.image == img {
                p.tex.layout = layout;
                return;
            }
        }
        for entry in self.image_cache.values_mut() {
            if let ImageStorage::Dedicated { tex, .. } = &mut entry.storage
                && tex.image == img
            {
                tex.layout = layout;
                return;
            }
        }
    }

    fn render_impl(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
        motion_only: bool,
    ) -> Result<RenderStats, RenderError> {
        let t0 = Instant::now();
        let req_damage = std::mem::replace(&mut self.pending_damage, RenderDamage::Full);

        let (acquired_slot, swap_frame, is_swapchain, use_inter, active_vp) =
            if let Some(pres) = self.presenter.as_mut() {
                let (slot, image_available) =
                    self.ring.wait_current_slot(Some(&self.persistent_pools))?;
                self.scene_bufs.clear_slot_bound(slot);
                let Some(frame) = acquire_with_recovery(
                    pres.as_mut(),
                    &mut self.ring,
                    &self.persistent_pools,
                    image_available,
                )?
                else {
                    return Ok(RenderStats {
                        backend_name: self.ctx.backend_label,
                        skipped: true,
                        ..Default::default()
                    });
                };
                let active = (frame.extent.width.max(1), frame.extent.height.max(1));
                let lacks_src = !frame.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC);
                let inter = lacks_src && has_visible_backdrops(packet);
                (Some(slot), Some(frame), true, inter, active)
            } else {
                let (w, h) = (
                    packet.viewport_px[0].clamp(1, MAX_SURFACE_DIM),
                    packet.viewport_px[1].clamp(1, MAX_SURFACE_DIM),
                );
                (None, None, false, true, (w, h))
            };

        let has_swap_frame = swap_frame.is_some();
        let res = self.render_after_acquire(
            packet,
            atlas,
            motion_only,
            t0,
            req_damage,
            acquired_slot,
            swap_frame,
            is_swapchain,
            use_inter,
            active_vp,
        );
        if res.is_err()
            && has_swap_frame
            && let Some(slot_idx) = acquired_slot
        {
            self.ring.reset_slot_acquire_semaphore(slot_idx);
        }
        res
    }

    fn render_after_acquire(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
        motion_only: bool,
        t0: Instant,
        req_damage: RenderDamage,
        acquired_slot: Option<usize>,
        swap_frame: Option<crate::linux::presenter::VulkanSwapFrame>,
        is_swapchain: bool,
        use_inter: bool,
        active_vp: (u32, u32),
    ) -> Result<RenderStats, RenderError> {
        let can_reuse =
            motion_only && self.plan_dl_gen == packet.generation && packet.generation != 0;
        if !can_reuse {
            self.plan.rebuild(packet);
            self.batch_rebuilds += 1;
        }
        let clear_premul = packet.clear_color_linear;
        let need_zero_clear = clear_premul[3] < 0.999;

        if use_inter {
            let (w, h) = (
                active_vp.0.clamp(1, MAX_SURFACE_DIM),
                active_vp.1.clamp(1, MAX_SURFACE_DIM),
            );
            if let Some(off) = self.offscreen.as_ref()
                && (w > off.cap.0 || h > off.cap.1)
            {
                let next_cap = if is_swapchain {
                    quantize_aux_capacity_clamped((w, h), off.cap)
                } else {
                    (w, h)
                };
                self.ring.drain(Some(&self.persistent_pools));
                self.scene_bufs.clear_all_bound();
                self.offscreen = None;
                self.offscreen = Some(make_offscreen(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    next_cap.0,
                    next_cap.1,
                    w,
                    h,
                    self.render_format,
                )?);
                self.damage_tracker.invalidate_all();
            } else if let Some(off) = self.offscreen.as_mut()
                && off.active != (w, h)
            {
                off.active = (w, h);
                self.damage_tracker.invalidate_all();
            } else if self.offscreen.is_none() {
                let next_cap = if is_swapchain {
                    quantize_aux_capacity_clamped((w, h), (0, 0))
                } else {
                    (w, h)
                };
                self.offscreen = Some(make_offscreen(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    next_cap.0,
                    next_cap.1,
                    w,
                    h,
                    self.render_format,
                )?);
            }
        }

        let (target_cap, root_vp) = if use_inter {
            let off = self.offscreen.as_ref().expect("offscreen target");
            (
                off.cap,
                (
                    packet.viewport_px[0]
                        .clamp(1, MAX_SURFACE_DIM)
                        .min(active_vp.0)
                        .min(off.cap.0),
                    packet.viewport_px[1]
                        .clamp(1, MAX_SURFACE_DIM)
                        .min(active_vp.1)
                        .min(off.cap.1),
                ),
            )
        } else {
            let sf = swap_frame.as_ref().expect("swapchain frame");
            let cap = (sf.extent.width.max(1), sf.extent.height.max(1));
            (
                cap,
                (
                    packet.viewport_px[0].clamp(1, MAX_SURFACE_DIM).min(cap.0),
                    packet.viewport_px[1].clamp(1, MAX_SURFACE_DIM).min(cap.1),
                ),
            )
        };

        let clear_bits = clear_premul.map(f32::to_bits);
        let root_bd_prefix =
            find_static_root_backdrop(&self.plan.batches, &self.plan.quads, packet);
        let root_bd_hit =
            root_bd_prefix
                .as_ref()
                .and_then(|(bd_cur_idx, bd_item, range, clip_bytes)| {
                    let pq: &[u8] = bytemuck::cast_slice(&self.plan.quads[range.clone()]);
                    self.root_bd_cache
                        .as_ref()
                        .is_some_and(|c| {
                            c.root_vp == root_vp
                                && c.clear_bits == clear_bits
                                && c.bd == *bd_item
                                && c.clip_bytes == *clip_bytes
                                && c.prefix_quad_bytes.as_slice() == pq
                        })
                        .then_some(*bd_cur_idx)
                });
        let damage_bds = if root_bd_hit.is_some() && !packet.backdrop_blurs.is_empty() {
            &packet.backdrop_blurs[1..]
        } else {
            packet.backdrop_blurs
        };
        let expanded_req = expand_damage_over_backdrops(req_damage, damage_bds, packet, root_vp);
        self.damage_tracker.record_frame_damage(expanded_req);
        let render_dmg = self.damage_tracker.render_rect_for(0, root_vp);
        let scissor_rect = if is_swapchain {
            None
        } else {
            match render_dmg {
                RenderDamage::Empty => {
                    return Ok(RenderStats {
                        backend_name: self.ctx.backend_label,
                        ..Default::default()
                    });
                }
                RenderDamage::Full => None,
                RenderDamage::Partial(rx) => Some(rx),
            }
        };

        let slot = match acquired_slot {
            Some(s) => s,
            None => {
                let s = self.ring.wait_current_slot(Some(&self.persistent_pools))?.0;
                self.scene_bufs.clear_slot_bound(s);
                s
            }
        };

        let swap_lacks_dst = swap_frame
            .as_ref()
            .is_some_and(|sf| !sf.usage.contains(vk::ImageUsageFlags::TRANSFER_DST));
        let need_layer_blit = (use_inter && is_swapchain && swap_lacks_dst)
            || (!use_inter && swap_lacks_dst && root_bd_hit.is_some());
        let frame_psos = Self::ensure_frame_psos(
            &self.psos,
            &self.plan.batches,
            packet,
            need_zero_clear,
            need_layer_blit,
        )?;

        self.frame_seq += 1;
        let cmd = self.ring.begin_slot_commands(slot)?;

        let mut pending_tex_uploads = std::mem::take(&mut self.scratch_pending_uploads);
        pending_tex_uploads.clear();
        let mut pending_buf_copies = std::mem::take(&mut self.scratch_pending_copies);
        pending_buf_copies.clear();

        if !self.fallback_initialized {
            let frame_slot = &mut self.ring.slots[slot];
            let (src_buf, src_offset, bytes_per_row, _) = frame_slot.upload.alloc_tex_upload(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                &mut frame_slot.retired_buffers,
                1,
                1,
                4,
                &[0u8; 4],
                self.ctx.optimal_buffer_copy_offset_alignment,
                self.ctx
                    .optimal_buffer_copy_row_pitch_alignment
                    .max(TEXTURE_UPLOAD_ROW_ALIGNMENT),
            )?;
            pending_tex_uploads.push(PendingTexUpload {
                dst: self.fallback_tex.image,
                dst_x: 0,
                dst_y: 0,
                width: 1,
                height: 1,
                bytes_per_pixel: 4,
                src_buf,
                src_offset,
                bytes_per_row,
            });
            self.fallback_initialized = true;
        }

        let upload_bytes = if motion_only {
            0
        } else {
            self.sync_atlas(slot, atlas, &mut pending_tex_uploads)?
        };

        let motion_fallback = [GpuMotionSlot::IDENTITY];
        let motion_slots = if packet.motion_slots.is_empty() {
            &motion_fallback[..]
        } else {
            packet.motion_slots
        };
        let (motions_buf, motions_off, motions_len) = {
            let frame_slot = &mut self.ring.slots[slot];
            frame_slot.upload.write_bytes(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                &mut frame_slot.retired_buffers,
                self.ctx.min_ssbo_offset_alignment,
                bytemuck::cast_slice(motion_slots),
            )?
        };

        let slot_fences = self.ring.slot_fences();
        if !(can_reuse && self.uploaded_gen == packet.generation && packet.generation != 0) {
            self.upload_images(slot, packet, &mut pending_tex_uploads)?;
            self.remap_plan_image_atlas_uvs();
            {
                let frame_slot = &mut self.ring.slots[slot];
                let clip_fb = [GpuClipEntry::default()];
                let clip_bytes: &[u8] = bytemuck::cast_slice(if packet.clips.is_empty() {
                    &clip_fb[..]
                } else {
                    packet.clips
                });
                let quad_fb = [EffectQuad::default()];
                let quad_bytes: &[u8] = bytemuck::cast_slice(if self.plan.quads.is_empty() {
                    &quad_fb[..]
                } else {
                    &self.plan.quads[..]
                });
                let tq_fb = [TexQuad::default()];
                let tq_bytes: &[u8] = bytemuck::cast_slice(if self.plan.tex_quads.is_empty() {
                    &tq_fb[..]
                } else {
                    &self.plan.tex_quads[..]
                });
                for (buf, bytes) in [
                    (&mut self.scene_bufs.clips, clip_bytes),
                    (&mut self.scene_bufs.quads, quad_bytes),
                    (&mut self.scene_bufs.tex_quads, tq_bytes),
                    (
                        &mut self.scene_bufs.brand_loaders,
                        bytemuck::cast_slice(packet.brand_loaders),
                    ),
                ] {
                    buf.upload_bytes_sync(
                        &self.ctx.device,
                        &self.ctx.mem_props,
                        &self.tracker,
                        slot,
                        Some(&slot_fences),
                        &mut frame_slot.upload,
                        &mut frame_slot.retired_buffers,
                        &mut pending_buf_copies,
                        bytes,
                    )?;
                }
            }
            self.upload_canvases(slot, &slot_fences, packet, &mut pending_buf_copies)?;
            self.plan_dl_gen = packet.generation;
            self.uploaded_gen = packet.generation;
        } else {
            for idx in 0..self.image_keys.len() {
                if let Some(key) = self.image_keys[idx] {
                    self.touch_cached_image(key);
                }
            }
        }

        self.flush_pending_uploads_and_copies(cmd, &pending_buf_copies, &pending_tex_uploads);
        pending_tex_uploads.clear();
        pending_buf_copies.clear();
        self.scratch_pending_uploads = pending_tex_uploads;
        self.scratch_pending_copies = pending_buf_copies;

        self.scene_bufs.clips.mark_bound(slot);
        let frame_set = alloc_transient_frame_set(
            &self.ctx,
            &mut self.ring.slots[slot],
            self.scene_bufs.clips.active_buffer(),
            self.scene_bufs.clips.active_size(),
            motions_buf,
            motions_off,
            motions_len,
        )?;

        self.scratch_data_sets.clear();
        let data_sets = &mut self.scratch_data_sets;
        let quads_set = (!self.plan.quads.is_empty())
            .then(|| {
                self.scene_bufs.quads.mark_bound(slot);
                alloc_transient_data_set(
                    &self.ctx,
                    &mut self.ring.slots[slot],
                    data_sets,
                    self.scene_bufs.quads.active_buffer(),
                    0,
                    self.scene_bufs.quads.active_size(),
                )
            })
            .transpose()?;
        let tex_quads_set = (!self.plan.tex_quads.is_empty())
            .then(|| {
                self.scene_bufs.tex_quads.mark_bound(slot);
                alloc_transient_data_set(
                    &self.ctx,
                    &mut self.ring.slots[slot],
                    data_sets,
                    self.scene_bufs.tex_quads.active_buffer(),
                    0,
                    self.scene_bufs.tex_quads.active_size(),
                )
            })
            .transpose()?;
        let canvas_metas_set = (!self.scratch_canvas_metas.is_empty())
            .then(|| {
                self.scene_bufs.standalone_canvas_vb.mark_bound(slot);
                self.scene_bufs.standalone_canvas_ib.mark_bound(slot);
                self.scene_bufs.micro_canvas_vb.mark_bound(slot);
                self.scene_bufs.micro_canvas_ib.mark_bound(slot);
                self.scene_bufs.canvas_metas.mark_bound(slot);
                alloc_transient_data_set(
                    &self.ctx,
                    &mut self.ring.slots[slot],
                    data_sets,
                    self.scene_bufs.canvas_metas.active_buffer(),
                    0,
                    self.scene_bufs.canvas_metas.active_size(),
                )
            })
            .transpose()?;
        let canvas_glows_set = (!packet.canvas_glows.is_empty())
            .then(|| {
                self.scene_bufs.canvas_glows.mark_bound(slot);
                alloc_transient_data_set(
                    &self.ctx,
                    &mut self.ring.slots[slot],
                    data_sets,
                    self.scene_bufs.canvas_glows.active_buffer(),
                    0,
                    self.scene_bufs.canvas_glows.active_size(),
                )
            })
            .transpose()?;
        let brand_loaders_set = (!packet.brand_loaders.is_empty())
            .then(|| {
                self.scene_bufs.brand_loaders.mark_bound(slot);
                alloc_transient_data_set(
                    &self.ctx,
                    &mut self.ring.slots[slot],
                    data_sets,
                    self.scene_bufs.brand_loaders.active_buffer(),
                    0,
                    self.scene_bufs.brand_loaders.active_size(),
                )
            })
            .transpose()?;

        let root_bd_blit =
            root_bd_hit.map(|_| scissor_rect.unwrap_or([0, 0, root_vp.0, root_vp.1]));

        let (mut max_bd_slots, mut max_layer_depth, mut cur_depth) = (0usize, 0usize, 0usize);
        for b in &self.plan.batches {
            match b {
                RenderBatch::PushLayer { .. } => {
                    max_bd_slots += 1;
                    cur_depth += 1;
                    max_layer_depth = max_layer_depth.max(cur_depth);
                }
                RenderBatch::PopLayer => {
                    cur_depth = cur_depth.saturating_sub(1);
                }
                RenderBatch::BackdropBlur(_) => max_bd_slots += 3,
                _ => {}
            }
        }
        if need_layer_blit {
            max_bd_slots += 2;
        }
        let (bd_buf, bd_off, bd_ptr, bd_stride) = if max_bd_slots > 0 {
            let frame_slot = &mut self.ring.slots[slot];
            let (res, off, ptr, stride) = frame_slot.upload.reserve_strided::<BackdropUniform>(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                &mut frame_slot.retired_buffers,
                self.ctx.min_ubo_offset_alignment,
                max_bd_slots,
            )?;
            (Some(res), off, ptr, stride)
        } else {
            (None, 0, std::ptr::null_mut(), 0)
        };
        let mut bd_cursor = 0u32;

        self.ensure_aux_targets(
            slot,
            root_vp.0,
            root_vp.1,
            has_visible_backdrops(packet),
            max_layer_depth,
        )?;

        let (root_image, root_view, mut root_layout, root_can_copy_dst) = if use_inter {
            let off = self.offscreen.as_ref().expect("offscreen");
            (off.tex.image, off.tex.view, off.tex.layout, true)
        } else {
            let sf = swap_frame.as_ref().expect("swapchain");
            (
                sf.image,
                sf.view,
                vk::ImageLayout::UNDEFINED,
                sf.usage.contains(vk::ImageUsageFlags::TRANSFER_DST),
            )
        };

        let mut blit_root_bd_shader: Option<(vk::ImageView, (u32, u32), (u32, u32))> = None;
        if let Some(rb_rect) = root_bd_blit {
            if root_can_copy_dst {
                let rc = self.root_bd_cache.as_mut().expect("root bd cache");
                cmd_copy_image_region(
                    &self.ctx.device,
                    cmd,
                    rc.tex.image,
                    &mut rc.tex.layout,
                    root_image,
                    &mut root_layout,
                    rb_rect[0] as i32,
                    rb_rect[1] as i32,
                    rb_rect[0] as i32,
                    rb_rect[1] as i32,
                    rb_rect[2],
                    rb_rect[3],
                );
            } else {
                let rc = self.root_bd_cache.as_mut().expect("root bd cache");
                transition_image(
                    &self.ctx.device,
                    cmd,
                    rc.tex.image,
                    &mut rc.tex.layout,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                );
                blit_root_bd_shader = Some((rc.tex.view, rc.root_vp, rc.cap));
            }
        }

        let clear_quad_off = if scissor_rect.is_some() && root_bd_blit.is_none() {
            if let Some([dx, dy, dw, dh]) = scissor_rect
                && clear_premul != [0.0; 4]
            {
                let q = EffectQuad::solid(
                    [dx as f32, dy as f32, dw as f32, dh as f32],
                    [0.0; 4],
                    clear_premul,
                    0,
                    0,
                );
                let frame_slot = &mut self.ring.slots[slot];
                let (buf, off, len) = frame_slot.upload.write_bytes(
                    &self.ctx.device,
                    &self.ctx.mem_props,
                    &self.tracker,
                    &mut frame_slot.retired_buffers,
                    self.ctx.min_ssbo_offset_alignment,
                    bytemuck::bytes_of(&q),
                )?;
                let set = alloc_transient_data_set(
                    &self.ctx,
                    frame_slot,
                    &mut self.scratch_data_sets,
                    buf,
                    off,
                    len,
                )?;
                Some(set)
            } else {
                None
            }
        } else {
            None
        };

        let clear_zero_bd = if scissor_rect.is_some()
            && root_bd_blit.is_none()
            && clear_premul[3] < 0.999
        {
            let zero_u = BackdropUniform {
                rect: [0.0; 4],
                radii: [0.0; 4],
                texel_offset: [0.0; 2],
                uv_scale: [1.0, 1.0],
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                clip_id: 0,
                motion_id: 0,
                pad0: 0,
                pad1: 0,
            };
            let frame_slot = &mut self.ring.slots[slot];
            let (buf, off, _) = frame_slot.upload.write_bytes(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                &mut frame_slot.retired_buffers,
                self.ctx.min_ubo_offset_alignment,
                bytemuck::bytes_of(&zero_u),
            )?;
            let set =
                alloc_transient_layer_set(&self.ctx, frame_slot, buf, off, self.fallback_tex.view)?;
            Some(set)
        } else {
            None
        };

        let mut layer_scissors = std::mem::take(&mut self.scratch_layer_scissors);
        if scissor_rect.is_none() && max_layer_depth > 0 {
            compute_layer_scissors(
                &self.plan.batches,
                &self.plan.quads,
                &self.plan.tex_quads,
                &self.plan.canvas_order,
                packet,
                motion_slots,
                root_vp,
                &mut layer_scissors,
            );
        } else {
            layer_scissors.clear();
        }

        let layer_vp = (
            root_vp.0.min(self.layers.0.max(1)),
            root_vp.1.min(self.layers.1.max(1)),
        );
        let sr_f = scissor_rect.map(|sr| {
            [
                sr[0] as f32,
                sr[1] as f32,
                (sr[0] + sr[2]) as f32,
                (sr[1] + sr[3]) as f32,
            ]
        });
        let mut lstack = std::mem::take(&mut self.scratch_lstack);
        lstack.clear();
        let mut layer_cleared = std::mem::take(&mut self.scratch_layer_cleared);
        layer_cleared.clear();
        layer_cleared.resize(self.layers.2.len(), false);
        let mut layer_dirty = std::mem::take(&mut self.scratch_layer_dirty);
        layer_dirty.clear();
        layer_dirty.resize(self.layers.2.len(), false);
        let mut vis_bytes = std::mem::take(&mut self.scratch_vis_bytes);
        let (mut cleared, mut cur, mut merged_tex_draws) = (
            root_bd_blit.is_some() && root_can_copy_dst,
            root_bd_hit.map_or(0, |idx| idx + 1),
            0usize,
        );
        let mut bd_cache: Option<BackdropSnapshotState> = None;

        if scissor_rect.is_some() {
            self.partial_scissor_frames += 1;
        } else {
            self.full_render_frames += 1;
        }

        const TARGET_ROOT: usize = usize::MAX;
        #[derive(Clone, Copy)]
        struct ActivePass {
            target_id: usize,
            active_pso: Option<usize>,
            active_set1: Option<vk::DescriptorSet>,
            active_set2: Option<vk::DescriptorSet>,
        }
        let mut active_pass: Option<ActivePass> = None;

        let end_active = |device: &ash::Device, ap: &mut Option<ActivePass>| {
            if ap.take().is_some() {
                unsafe {
                    device.cmd_end_rendering(cmd);
                }
            }
        };

        let ensure_root = |s: &mut Self,
                           ap: &mut Option<ActivePass>,
                           r_layout: &mut vk::ImageLayout,
                           cl: &mut bool,
                           bd_cur: &mut u32|
         -> Result<(), RenderError> {
            if ap.as_ref().is_some_and(|p| p.target_id == TARGET_ROOT) {
                return Ok(());
            }
            end_active(&s.ctx.device, ap);
            transition_image(
                &s.ctx.device,
                cmd,
                root_image,
                r_layout,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );
            let load_op = if *cl || scissor_rect.is_some() {
                vk::AttachmentLoadOp::LOAD
            } else if blit_root_bd_shader.is_some() {
                vk::AttachmentLoadOp::DONT_CARE
            } else {
                vk::AttachmentLoadOp::CLEAR
            };
            begin_dynamic_pass(
                &s.ctx.device,
                cmd,
                root_view,
                root_vp,
                scissor_rect,
                target_cap.0,
                target_cap.1,
                load_op,
                clear_premul,
            );
            let mut active_pso = None;
            let mut active_set1 = None;
            if !*cl {
                *cl = true;
                if let Some((src_view, src_act, src_cap)) = blit_root_bd_shader {
                    let (uv_scale, uv_min, uv_max) = uv_subregion_params(src_act, src_cap);
                    let u = BackdropUniform {
                        rect: [0.0; 4],
                        radii: [0.0; 4],
                        texel_offset: [1.0, 0.0],
                        uv_scale,
                        uv_min,
                        uv_max,
                        clip_id: 0,
                        motion_id: 0,
                        pad0: 0,
                        pad1: 0,
                    };
                    let u_idx = *bd_cur;
                    *bd_cur += 1;
                    unsafe {
                        let dst_ptr = bd_ptr.cast::<u8>().add(u_idx as usize * bd_stride as usize);
                        std::ptr::copy_nonoverlapping(
                            bytemuck::bytes_of(&u).as_ptr(),
                            dst_ptr,
                            size_of::<BackdropUniform>(),
                        );
                    }
                    let lset = alloc_transient_layer_set(
                        &s.ctx,
                        &mut s.ring.slots[slot],
                        bd_buf.expect("bd buf"),
                        bd_off,
                        src_view,
                    )?;
                    let pso = frame_psos[P_LAYER].expect("layer pso");
                    let pl = s.ctx.layouts().for_kind(LayoutKind::Layer);
                    let pc = PushConstants {
                        viewport: [root_vp.0 as f32, root_vp.1 as f32],
                        inv_viewport: [1.0 / root_vp.0 as f32, 1.0 / root_vp.1 as f32],
                        base_instance: 0,
                        extra_idx: 0,
                        pad0: 0,
                        pad1: 0,
                    };
                    unsafe {
                        s.ctx
                            .device
                            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pso);
                        s.ctx.device.cmd_bind_descriptor_sets(
                            cmd,
                            vk::PipelineBindPoint::GRAPHICS,
                            pl,
                            0,
                            &[frame_set, lset],
                            &[u_idx * bd_stride as u32],
                        );
                        s.ctx.device.cmd_push_constants(
                            cmd,
                            pl,
                            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                            0,
                            bytemuck::bytes_of(&pc),
                        );
                        s.ctx.device.cmd_draw(cmd, 3, 1, 0, 0);
                    }
                    active_pso = Some(P_LAYER);
                } else if scissor_rect.is_some() {
                    if let Some(zset) = clear_zero_bd {
                        let pso = frame_psos[P_KAWASE_DOWN].expect("kawase pso");
                        let pl = s.ctx.layouts().for_kind(LayoutKind::Layer);
                        let pc = PushConstants {
                            viewport: [root_vp.0 as f32, root_vp.1 as f32],
                            inv_viewport: [1.0 / root_vp.0 as f32, 1.0 / root_vp.1 as f32],
                            base_instance: 0,
                            extra_idx: 0,
                            pad0: 0,
                            pad1: 0,
                        };
                        unsafe {
                            s.ctx.device.cmd_bind_pipeline(
                                cmd,
                                vk::PipelineBindPoint::GRAPHICS,
                                pso,
                            );
                            s.ctx.device.cmd_bind_descriptor_sets(
                                cmd,
                                vk::PipelineBindPoint::GRAPHICS,
                                pl,
                                0,
                                &[frame_set, zset],
                                &[0],
                            );
                            s.ctx.device.cmd_push_constants(
                                cmd,
                                pl,
                                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                                0,
                                bytemuck::bytes_of(&pc),
                            );
                            s.ctx.device.cmd_draw(cmd, 3, 1, 0, 0);
                        }
                        active_pso = Some(P_KAWASE_DOWN);
                    }
                    if let Some(qset) = clear_quad_off {
                        let pso = frame_psos[P_QUAD].expect("quad pso");
                        let pl = s.ctx.layouts().for_kind(LayoutKind::Data);
                        let pc = PushConstants {
                            viewport: [root_vp.0 as f32, root_vp.1 as f32],
                            inv_viewport: [1.0 / root_vp.0 as f32, 1.0 / root_vp.1 as f32],
                            base_instance: 0,
                            extra_idx: 0,
                            pad0: 0,
                            pad1: 0,
                        };
                        unsafe {
                            s.ctx.device.cmd_bind_pipeline(
                                cmd,
                                vk::PipelineBindPoint::GRAPHICS,
                                pso,
                            );
                            s.ctx.device.cmd_bind_descriptor_sets(
                                cmd,
                                vk::PipelineBindPoint::GRAPHICS,
                                pl,
                                0,
                                &[frame_set, qset],
                                &[],
                            );
                            s.ctx.device.cmd_push_constants(
                                cmd,
                                pl,
                                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                                0,
                                bytemuck::bytes_of(&pc),
                            );
                            s.ctx.device.cmd_draw(cmd, 6, 1, 0, 0);
                        }
                        active_pso = Some(P_QUAD);
                        active_set1 = Some(qset);
                    }
                }
            }
            *ap = Some(ActivePass {
                target_id: TARGET_ROOT,
                active_pso,
                active_set1,
                active_set2: None,
            });
            Ok(())
        };

        let ensure_layer = |s: &mut Self,
                            ap: &mut Option<ActivePass>,
                            lslot: usize,
                            l_cleared: &mut [bool],
                            l_scissor: Option<[u32; 4]>|
         -> Result<(), RenderError> {
            if ap.as_ref().is_some_and(|p| p.target_id == lslot) {
                return Ok(());
            }
            end_active(&s.ctx.device, ap);
            let layer_img = s.layers.2[lslot].image;
            let layer_view = s.layers.2[lslot].view;
            let mut layer_layout = s.layers.2[lslot].layout;
            transition_image(
                &s.ctx.device,
                cmd,
                layer_img,
                &mut layer_layout,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );
            s.layers.2[lslot].layout = layer_layout;
            let load_op = if l_cleared[lslot] {
                vk::AttachmentLoadOp::LOAD
            } else {
                l_cleared[lslot] = true;
                vk::AttachmentLoadOp::CLEAR
            };
            begin_dynamic_pass(
                &s.ctx.device,
                cmd,
                layer_view,
                layer_vp,
                l_scissor,
                s.layers.0,
                s.layers.1,
                load_op,
                [0.0; 4],
            );
            *ap = Some(ActivePass {
                target_id: lslot,
                active_pso: None,
                active_set1: None,
                active_set2: None,
            });
            Ok(())
        };

        let pop_layer_pass = |s: &mut Self,
                              ap: &mut Option<ActivePass>,
                              r_layout: &mut vk::ImageLayout,
                              l_cleared: &mut [bool],
                              cl: &mut bool,
                              bd_cur: &mut u32,
                              lslot: usize,
                              op: f32,
                              l_scissor: Option<[u32; 4]>,
                              parent: Option<(usize, Option<[u32; 4]>)>|
         -> Result<(), RenderError> {
            end_active(&s.ctx.device, ap);
            let layer_img = s.layers.2[lslot].image;
            let layer_view = s.layers.2[lslot].view;
            let mut layer_layout = s.layers.2[lslot].layout;
            transition_image(
                &s.ctx.device,
                cmd,
                layer_img,
                &mut layer_layout,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            s.layers.2[lslot].layout = layer_layout;
            let (uv_scale, uv_min, uv_max) =
                uv_subregion_params(layer_vp, (s.layers.0, s.layers.1));
            let u = BackdropUniform {
                rect: [0.0; 4],
                radii: [0.0; 4],
                texel_offset: [op, 0.0],
                uv_scale,
                uv_min,
                uv_max,
                clip_id: 0,
                motion_id: 0,
                pad0: 0,
                pad1: 0,
            };
            let u_idx = *bd_cur;
            *bd_cur += 1;
            unsafe {
                let dst_ptr = bd_ptr.cast::<u8>().add(u_idx as usize * bd_stride as usize);
                std::ptr::copy_nonoverlapping(
                    bytemuck::bytes_of(&u).as_ptr(),
                    dst_ptr,
                    size_of::<BackdropUniform>(),
                );
            }
            let parent_scissor = match parent {
                Some((ps, p_sc)) => {
                    ensure_layer(s, ap, ps, l_cleared, p_sc)?;
                    p_sc
                }
                None => {
                    ensure_root(s, ap, r_layout, cl, bd_cur)?;
                    scissor_rect
                }
            };
            let (dst_vp, dst_tex_w, dst_tex_h) = match parent {
                None => (root_vp, target_cap.0, target_cap.1),
                Some(_) => (layer_vp, s.layers.0, s.layers.1),
            };
            let pso = frame_psos[P_LAYER].expect("layer pso");
            let lset = alloc_transient_layer_set(
                &s.ctx,
                &mut s.ring.slots[slot],
                bd_buf.expect("backdrop uniform buffer"),
                bd_off,
                layer_view,
            )?;
            let pl = s.ctx.layouts().for_kind(LayoutKind::Layer);
            let pc = PushConstants {
                viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                inv_viewport: [1.0 / dst_vp.0 as f32, 1.0 / dst_vp.1 as f32],
                base_instance: 0,
                extra_idx: 0,
                pad0: 0,
                pad1: 0,
            };
            let restore_scissor = l_scissor != parent_scissor;
            unsafe {
                if restore_scissor {
                    s.ctx.device.cmd_set_scissor(
                        cmd,
                        0,
                        &[vk_scissor_rect(l_scissor, dst_vp, dst_tex_w, dst_tex_h)],
                    );
                }
                s.ctx
                    .device
                    .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pso);
                s.ctx.device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    pl,
                    0,
                    &[frame_set, lset],
                    &[u_idx * bd_stride as u32],
                );
                s.ctx.device.cmd_push_constants(
                    cmd,
                    pl,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    bytemuck::bytes_of(&pc),
                );
                s.ctx.device.cmd_draw(cmd, 3, 1, 0, 0);
                if restore_scissor {
                    s.ctx.device.cmd_set_scissor(
                        cmd,
                        0,
                        &[vk_scissor_rect(
                            parent_scissor,
                            dst_vp,
                            dst_tex_w,
                            dst_tex_h,
                        )],
                    );
                }
            }
            if let Some(p) = ap.as_mut() {
                p.active_pso = Some(P_LAYER);
                p.active_set1 = None;
                p.active_set2 = None;
            }
            Ok(())
        };

        let ensure_dst = |s: &mut Self,
                          ap: &mut Option<ActivePass>,
                          r_layout: &mut vk::ImageLayout,
                          l_cleared: &mut [bool],
                          l_dirty: &mut [bool],
                          cl: &mut bool,
                          bd_cur: &mut u32,
                          tslot: Option<(usize, Option<[u32; 4]>)>|
         -> Result<(), RenderError> {
            if let Some((lslot, l_scissor)) = tslot {
                ensure_layer(s, ap, lslot, l_cleared, l_scissor)?;
                l_dirty[lslot] = true;
                Ok(())
            } else {
                ensure_root(s, ap, r_layout, cl, bd_cur)
            }
        };

        let finish_layer = |s: &mut Self,
                            ap: &mut Option<ActivePass>,
                            r_layout: &mut vk::ImageLayout,
                            l_cleared: &mut [bool],
                            l_dirty: &mut [bool],
                            cl: &mut bool,
                            bd_cur: &mut u32,
                            ls: &mut Vec<(usize, f32, Option<[u32; 4]>)>|
         -> Result<(), RenderError> {
            if let Some((lslot, op, l_scissor)) = ls.pop()
                && l_dirty[lslot]
            {
                let parent = ls.last().map(|&(ps, _, p_sc)| (ps, p_sc));
                pop_layer_pass(
                    s, ap, r_layout, l_cleared, cl, bd_cur, lslot, op, l_scissor, parent,
                )?;
                if let Some((ps, _)) = parent {
                    l_dirty[ps] = true;
                }
            }
            Ok(())
        };

        let plan_batches = std::mem::take(&mut self.plan.batches);
        let mut push_cursor = 0usize;
        let scan_start = root_bd_hit.map_or(0, |i| i + 1);
        let encode_res = (|| -> Result<(), RenderError> {
            while cur < plan_batches.len() {
                match plan_batches[cur] {
                    RenderBatch::PushLayer {
                        opacity, motion_id, ..
                    } => {
                        bd_cache = None;
                        let push_idx = push_cursor;
                        push_cursor += 1;
                        let op = if motion_id != 0 {
                            (opacity * packet.motion_slot(motion_id).opacity()).clamp(0.0, 1.0)
                        } else {
                            opacity
                        };
                        if op <= 0.0001 {
                            let mut depth = 1usize;
                            cur += 1;
                            while cur < plan_batches.len() && depth > 0 {
                                match plan_batches[cur] {
                                    RenderBatch::PushLayer { .. } => {
                                        depth += 1;
                                        push_cursor += 1;
                                    }
                                    RenderBatch::PopLayer => depth -= 1,
                                    _ => {}
                                }
                                cur += 1;
                            }
                            continue;
                        }
                        let lslot = lstack.len();
                        layer_cleared[lslot] = false;
                        layer_dirty[lslot] = false;
                        let l_sc = layer_scissors
                            .get(push_idx)
                            .copied()
                            .flatten()
                            .or(scissor_rect);
                        lstack.push((lslot, op, l_sc));
                        cur += 1;
                    }
                    RenderBatch::PopLayer => {
                        bd_cache = None;
                        finish_layer(
                            self,
                            &mut active_pass,
                            &mut root_layout,
                            &mut layer_cleared,
                            &mut layer_dirty,
                            &mut cleared,
                            &mut bd_cursor,
                            &mut lstack,
                        )?;
                        cur += 1;
                    }
                    RenderBatch::BackdropBlur(idx) => {
                        let bd = packet.backdrop_blurs[idx as usize];
                        if !backdrop_is_visible(&bd, packet) {
                            cur += 1;
                            continue;
                        }
                        let blur_pad = (bd.blur_px * 2.5).ceil().max(16.0);
                        let (c0, at_w, at_h) = {
                            let b = self.backdrop.as_ref().expect("backdrop target");
                            ((b.cap.0.max(1), b.cap.1.max(1)), target_cap.0, target_cap.1)
                        };
                        let c1 = ((c0.0 / 2).max(1), (c0.1 / 2).max(1));
                        let c2 = ((c0.0 / 4).max(1), (c0.1 / 4).max(1));
                        let a0 = (
                            root_vp.0.min(at_w).min(c0.0).max(1),
                            root_vp.1.min(at_h).min(c0.1).max(1),
                        );
                        let a1 = ((a0.0 / 2).max(1).min(c1.0), (a0.1 / 2).max(1).min(c1.1));
                        let a2 = ((a0.0 / 4).max(1).min(c2.0), (a0.1 / 4).max(1).min(c2.1));
                        let bd_world = backdrop_world_rect(&bd, packet);
                        let bd_comp = if let Some(mut copy_rect) =
                            backdrop_pyramid_rects(bd_world, blur_pad, scissor_rect, a0)
                        {
                            let use_quarter = bd.blur_px > 5.0;
                            let k1_scissor = scale_scissor_down2(copy_rect, a1);
                            let k2_scissor = scale_scissor_down2(k1_scissor, a2);
                            let (final_idx, f_active, f_cap, f_sub) = if use_quarter {
                                (2usize, a2, c2, k2_scissor)
                            } else {
                                (1usize, a1, c1, k1_scissor)
                            };
                            let is_root_prefix = scissor_rect.is_none()
                                && lstack.is_empty()
                                && root_bd_prefix
                                    .as_ref()
                                    .is_some_and(|(i, _, _, _)| *i == cur);
                            let bd_hash = if scissor_rect.is_none()
                                && lstack.is_empty()
                                && bd.motion_id == 0
                                && !is_root_prefix
                            {
                                compute_backdrop_region_hash(
                                    &plan_batches,
                                    &self.plan.quads,
                                    &self.plan.tex_quads,
                                    packet,
                                    scan_start,
                                    cur,
                                    copy_rect,
                                    root_vp,
                                    clear_bits,
                                    self.root_bd_cache.as_ref(),
                                    bd.blur_px,
                                    self.aux_alloc_gen,
                                    self.atlas_seq,
                                    &self.image_keys,
                                )
                            } else {
                                None
                            };
                            let hit_slot = bd_hash.and_then(|key| {
                                self.bd_blur_cache.iter().position(|c| {
                                    c.key == key
                                        && c.cap == f_cap
                                        && c.active == f_active
                                        && c.sub == f_sub
                                })
                            });
                            let (uv_scale, uv_min, uv_max) =
                                subrect_uv_params(f_active, f_cap, f_sub);
                            if let Some(hslot) = hit_slot {
                                bd_cache = None;
                                Some((uv_scale, uv_min, uv_max, Err(hslot)))
                            } else {
                                if !cleared {
                                    ensure_root(
                                        self,
                                        &mut active_pass,
                                        &mut root_layout,
                                        &mut cleared,
                                        &mut bd_cursor,
                                    )?;
                                }
                                end_active(&self.ctx.device, &mut active_pass);
                                let target_depth = lstack.len();
                                let can_reuse_blur = bd.motion_id == 0
                                    && bd_cache.as_ref().is_some_and(|st| {
                                        st.target_depth == target_depth
                                            && st.active_vp == a0
                                            && rect_u32_covers(st.copy_rect, copy_rect)
                                            && st.blur_px.is_some_and(|prev_blur| {
                                                (prev_blur - bd.blur_px).abs() <= 1e-3
                                                    && (prev_blur > 5.0) == (bd.blur_px > 5.0)
                                            })
                                            && !st.composited_rects.iter().any(|&prev| {
                                                rects_overlap_padded(prev, bd.rect, blur_pad)
                                            })
                                    });
                                if !can_reuse_blur {
                                    if bd.motion_id == 0 && bd_hash.is_none() {
                                        let mut seen: SmallVec<[[f32; 4]; 8]> = SmallVec::new();
                                        seen.push(bd.rect);
                                        for next_b in &plan_batches[cur + 1..] {
                                            let RenderBatch::BackdropBlur(nidx) = *next_b else {
                                                break;
                                            };
                                            let nbd = packet.backdrop_blurs[nidx as usize];
                                            let nblur_pad = (nbd.blur_px * 2.5).ceil().max(16.0);
                                            if nbd.motion_id != 0
                                                || (bd.blur_px - nbd.blur_px).abs() > 1e-3
                                                || (bd.blur_px > 5.0) != (nbd.blur_px > 5.0)
                                                || seen.iter().any(|&prev| {
                                                    rects_overlap_padded(prev, nbd.rect, nblur_pad)
                                                })
                                            {
                                                break;
                                            }
                                            if let Some(ncopy) = backdrop_pyramid_rects(
                                                nbd.rect,
                                                nblur_pad,
                                                scissor_rect,
                                                a0,
                                            ) {
                                                copy_rect = union_u32_rect(copy_rect, ncopy);
                                                seen.push(nbd.rect);
                                            }
                                        }
                                    }
                                    let snap_img =
                                        self.backdrop.as_ref().expect("backdrop").targets[0].image;
                                    let mut snap_layout =
                                        self.backdrop.as_ref().expect("backdrop").targets[0].layout;
                                    if let Some(&(lslot, _, _)) = lstack.last() {
                                        let src_img = self.layers.2[lslot].image;
                                        let mut src_layout = self.layers.2[lslot].layout;
                                        cmd_copy_image_region(
                                            &self.ctx.device,
                                            cmd,
                                            src_img,
                                            &mut src_layout,
                                            snap_img,
                                            &mut snap_layout,
                                            copy_rect[0] as i32,
                                            copy_rect[1] as i32,
                                            copy_rect[0] as i32,
                                            copy_rect[1] as i32,
                                            copy_rect[2],
                                            copy_rect[3],
                                        );
                                        self.layers.2[lslot].layout = src_layout;
                                    } else {
                                        cmd_copy_image_region(
                                            &self.ctx.device,
                                            cmd,
                                            root_image,
                                            &mut root_layout,
                                            snap_img,
                                            &mut snap_layout,
                                            copy_rect[0] as i32,
                                            copy_rect[1] as i32,
                                            copy_rect[0] as i32,
                                            copy_rect[1] as i32,
                                            copy_rect[2],
                                            copy_rect[3],
                                        );
                                    }
                                    transition_image(
                                        &self.ctx.device,
                                        cmd,
                                        snap_img,
                                        &mut snap_layout,
                                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                                    );
                                    self.backdrop.as_mut().expect("backdrop").targets[0].layout =
                                        snap_layout;
                                    self.backdrop_copy_count += 1;
                                }
                                let off = (bd.blur_px * 0.28).clamp(0.6, 3.5);
                                let bdb = bd_buf.expect("backdrop uniform buffer");
                                let k1_scissor = scale_scissor_down2(copy_rect, a1);
                                let k2_scissor = scale_scissor_down2(k1_scissor, a2);
                                let f_sub = if use_quarter { k2_scissor } else { k1_scissor };
                                if !can_reuse_blur {
                                    let pso_k = frame_psos[P_KAWASE_DOWN].expect("kawase pso");
                                    let pl_layer = self.ctx.layouts().for_kind(LayoutKind::Layer);
                                    let mut run_k = |s: &mut Self,
                                                     src_idx: usize,
                                                     dst_idx: usize,
                                                     src_active: (u32, u32),
                                                     src_cap: (u32, u32),
                                                     dst_active: (u32, u32),
                                                     dst_cap: (u32, u32),
                                                     src_sub: [u32; 4],
                                                     k_scissor: [u32; 4]|
                                     -> Result<(), RenderError> {
                                        let (uv_scale, uv_min, uv_max) =
                                            subrect_uv_params(src_active, src_cap, src_sub);
                                        let u = BackdropUniform {
                                            rect: [0.0; 4],
                                            radii: [0.0; 4],
                                            texel_offset: [
                                                off / src_cap.0 as f32,
                                                off / src_cap.1 as f32,
                                            ],
                                            uv_scale,
                                            uv_min,
                                            uv_max,
                                            clip_id: 0,
                                            motion_id: 0,
                                            pad0: 0,
                                            pad1: 0,
                                        };
                                        let u_idx = bd_cursor;
                                        bd_cursor += 1;
                                        unsafe {
                                            let dst_ptr = bd_ptr
                                                .cast::<u8>()
                                                .add(u_idx as usize * bd_stride as usize);
                                            std::ptr::copy_nonoverlapping(
                                                bytemuck::bytes_of(&u).as_ptr(),
                                                dst_ptr,
                                                size_of::<BackdropUniform>(),
                                            );
                                        }
                                        let src_view = s.backdrop.as_ref().expect("backdrop").targets
                                            [src_idx]
                                            .view;
                                        let dst_img = s.backdrop.as_ref().expect("backdrop").targets
                                            [dst_idx]
                                            .image;
                                        let dst_view = s.backdrop.as_ref().expect("backdrop").targets
                                            [dst_idx]
                                            .view;
                                        let mut dst_layout = s
                                            .backdrop
                                            .as_ref()
                                            .expect("backdrop")
                                            .targets[dst_idx]
                                            .layout;
                                        transition_image(
                                            &s.ctx.device,
                                            cmd,
                                            dst_img,
                                            &mut dst_layout,
                                            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                                        );
                                        let lset = alloc_transient_layer_set(
                                            &s.ctx,
                                            &mut s.ring.slots[slot],
                                            bdb,
                                            bd_off,
                                            src_view,
                                        )?;
                                        begin_dynamic_pass(
                                            &s.ctx.device,
                                            cmd,
                                            dst_view,
                                            dst_active,
                                            Some(k_scissor),
                                            dst_cap.0,
                                            dst_cap.1,
                                            vk::AttachmentLoadOp::DONT_CARE,
                                            [0.0; 4],
                                        );
                                        let pc = PushConstants {
                                            viewport: [dst_active.0 as f32, dst_active.1 as f32],
                                            inv_viewport: [
                                                1.0 / dst_active.0 as f32,
                                                1.0 / dst_active.1 as f32,
                                            ],
                                            base_instance: 0,
                                            extra_idx: 0,
                                            pad0: 0,
                                            pad1: 0,
                                        };
                                        unsafe {
                                            s.ctx.device.cmd_bind_pipeline(
                                                cmd,
                                                vk::PipelineBindPoint::GRAPHICS,
                                                pso_k,
                                            );
                                            s.ctx.device.cmd_bind_descriptor_sets(
                                                cmd,
                                                vk::PipelineBindPoint::GRAPHICS,
                                                pl_layer,
                                                0,
                                                &[frame_set, lset],
                                                &[u_idx * bd_stride as u32],
                                            );
                                            s.ctx.device.cmd_push_constants(
                                                cmd,
                                                pl_layer,
                                                vk::ShaderStageFlags::VERTEX
                                                    | vk::ShaderStageFlags::FRAGMENT,
                                                0,
                                                bytemuck::bytes_of(&pc),
                                            );
                                            s.ctx.device.cmd_draw(cmd, 3, 1, 0, 0);
                                            s.ctx.device.cmd_end_rendering(cmd);
                                        }
                                        transition_image(
                                            &s.ctx.device,
                                            cmd,
                                            dst_img,
                                            &mut dst_layout,
                                            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                                        );
                                        s.backdrop.as_mut().expect("backdrop").targets[dst_idx]
                                            .layout = dst_layout;
                                        s.kawase_pass_count += 1;
                                        Ok(())
                                    };
                                    run_k(self, 0, 1, a0, c0, a1, c1, copy_rect, k1_scissor)?;
                                    if use_quarter {
                                        run_k(self, 1, 2, a1, c1, a2, c2, k1_scissor, k2_scissor)?;
                                    }
                                }
                                if let Some(key) = bd_hash {
                                    let prev = if self.bd_blur_cache.len() >= BD_BLUR_CACHE_MAX {
                                        let old = self.bd_blur_cache.remove(0);
                                        Some((old.tex, old.cap))
                                    } else {
                                        None
                                    };
                                    let mut tex =
                                        self.reuse_or_create_aux_tex(slot, prev, f_cap)?;
                                    let src_img = self.backdrop.as_ref().expect("backdrop").targets
                                        [final_idx]
                                        .image;
                                    let mut src_layout =
                                        self.backdrop.as_ref().expect("backdrop").targets
                                            [final_idx]
                                            .layout;
                                    cmd_copy_image_region(
                                        &self.ctx.device,
                                        cmd,
                                        src_img,
                                        &mut src_layout,
                                        tex.image,
                                        &mut tex.layout,
                                        f_sub[0] as i32,
                                        f_sub[1] as i32,
                                        f_sub[0] as i32,
                                        f_sub[1] as i32,
                                        f_sub[2],
                                        f_sub[3],
                                    );
                                    transition_image(
                                        &self.ctx.device,
                                        cmd,
                                        src_img,
                                        &mut src_layout,
                                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                                    );
                                    transition_image(
                                        &self.ctx.device,
                                        cmd,
                                        tex.image,
                                        &mut tex.layout,
                                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                                    );
                                    self.backdrop.as_mut().expect("backdrop").targets[final_idx]
                                        .layout = src_layout;
                                    self.bd_blur_cache.push(CachedBackdropTex {
                                        tex,
                                        cap: f_cap,
                                        active: f_active,
                                        sub: f_sub,
                                        key,
                                    });
                                }
                                let (uv_scale, uv_min, uv_max) =
                                    subrect_uv_params(f_active, f_cap, f_sub);
                                if bd.motion_id != 0 {
                                    bd_cache = None;
                                } else if can_reuse_blur {
                                    let st = bd_cache.as_mut().expect("cached backdrop snapshot");
                                    st.composited_rects.push(bd.rect);
                                } else {
                                    let mut rects = SmallVec::new();
                                    rects.push(bd.rect);
                                    bd_cache = Some(BackdropSnapshotState {
                                        target_depth,
                                        active_vp: a0,
                                        copy_rect,
                                        blur_px: Some(bd.blur_px),
                                        composited_rects: rects,
                                    });
                                }
                                Some((uv_scale, uv_min, uv_max, Ok(final_idx)))
                            }
                        } else {
                            None
                        };
                        if let Some((uv_scale, uv_min, uv_max, src_sel)) = bd_comp {
                            let target_slot = lstack.last().map(|&(i, _, s)| (i, s));
                            let dst_vp = if target_slot.is_some() {
                                layer_vp
                            } else {
                                root_vp
                            };
                            let u = BackdropUniform {
                                rect: bd.rect,
                                radii: bd.radii,
                                texel_offset: [0.0; 2],
                                uv_scale,
                                uv_min,
                                uv_max,
                                clip_id: bd.clip_id,
                                motion_id: bd.motion_id,
                                pad0: 0,
                                pad1: 0,
                            };
                            let u_idx = bd_cursor;
                            bd_cursor += 1;
                            unsafe {
                                let dst_ptr =
                                    bd_ptr.cast::<u8>().add(u_idx as usize * bd_stride as usize);
                                std::ptr::copy_nonoverlapping(
                                    bytemuck::bytes_of(&u).as_ptr(),
                                    dst_ptr,
                                    size_of::<BackdropUniform>(),
                                );
                            }
                            let src_view = match src_sel {
                                Ok(final_idx) => {
                                    self.backdrop.as_ref().expect("backdrop").targets[final_idx]
                                        .view
                                }
                                Err(cslot) => self.bd_blur_cache[cslot].tex.view,
                            };
                            let lset = alloc_transient_layer_set(
                                &self.ctx,
                                &mut self.ring.slots[slot],
                                bd_buf.expect("backdrop uniform buffer"),
                                bd_off,
                                src_view,
                            )?;
                            ensure_dst(
                                self,
                                &mut active_pass,
                                &mut root_layout,
                                &mut layer_cleared,
                                &mut layer_dirty,
                                &mut cleared,
                                &mut bd_cursor,
                                target_slot,
                            )?;
                            let pso_c = frame_psos[P_BD_COMP].expect("bd_comp pso");
                            let pl_layer = self.ctx.layouts().for_kind(LayoutKind::Layer);
                            let pc = PushConstants {
                                viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                                inv_viewport: [1.0 / dst_vp.0 as f32, 1.0 / dst_vp.1 as f32],
                                base_instance: 0,
                                extra_idx: 0,
                                pad0: 0,
                                pad1: 0,
                            };
                            unsafe {
                                self.ctx.device.cmd_bind_pipeline(
                                    cmd,
                                    vk::PipelineBindPoint::GRAPHICS,
                                    pso_c,
                                );
                                self.ctx.device.cmd_bind_descriptor_sets(
                                    cmd,
                                    vk::PipelineBindPoint::GRAPHICS,
                                    pl_layer,
                                    0,
                                    &[frame_set, lset],
                                    &[u_idx * bd_stride as u32],
                                );
                                self.ctx.device.cmd_push_constants(
                                    cmd,
                                    pl_layer,
                                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                                    0,
                                    bytemuck::bytes_of(&pc),
                                );
                                self.ctx.device.cmd_draw(cmd, 6, 1, 0, 0);
                            }
                            if let Some(ap) = active_pass.as_mut() {
                                ap.active_pso = Some(P_BD_COMP);
                                ap.active_set1 = None;
                                ap.active_set2 = None;
                            }
                            if scissor_rect.is_none()
                                && lstack.is_empty()
                                && let Some((bd_cur_idx, bd_item, ref range, ref clip_bytes)) =
                                    root_bd_prefix
                                && cur == bd_cur_idx
                            {
                                end_active(&self.ctx.device, &mut active_pass);
                                let pq: Vec<u8> =
                                    bytemuck::cast_slice(&self.plan.quads[range.clone()]).to_vec();
                                let prev_cap =
                                    self.root_bd_cache.as_ref().map_or((0, 0), |c| c.cap);
                                let (rc_w, rc_h) = quantize_aux_capacity_clamped(root_vp, prev_cap);
                                let prev = self.root_bd_cache.take().map(|p| (p.tex, p.cap));
                                let mut tex =
                                    self.reuse_or_create_aux_tex(slot, prev, (rc_w, rc_h))?;
                                cmd_copy_image_region(
                                    &self.ctx.device,
                                    cmd,
                                    root_image,
                                    &mut root_layout,
                                    tex.image,
                                    &mut tex.layout,
                                    0,
                                    0,
                                    0,
                                    0,
                                    root_vp.0,
                                    root_vp.1,
                                );
                                self.root_bd_cache = Some(RootBackdropCache {
                                    tex,
                                    cap: (rc_w, rc_h),
                                    root_vp,
                                    clear_bits,
                                    bd: bd_item,
                                    clip_bytes: clip_bytes.clone(),
                                    prefix_quad_bytes: pq,
                                });
                            }
                        }
                        cur += 1;
                    }
                    first => {
                        bd_cache = None;
                        let target_slot = lstack.last().map(|&(lslot, _, s)| (lslot, s));
                        let dst_vp = if target_slot.is_some() {
                            layer_vp
                        } else {
                            root_vp
                        };
                        let mut next = Some(first);
                        while let Some(draw) = next.and_then(as_draw_batch) {
                            let match_draw = match draw {
                                DrawBatch::TexQuads {
                                    start,
                                    mut count,
                                    source,
                                } => {
                                    let tex_set = self.resolve_tex_set(source);
                                    cur += 1;
                                    while let Some(DrawBatch::TexQuads {
                                        start: nstart,
                                        count: ncount,
                                        source: nsrc,
                                    }) =
                                        plan_batches.get(cur).copied().and_then(as_draw_batch)
                                    {
                                        if nstart == start + count
                                            && let (Some(a), Some(b)) =
                                                (tex_set, self.resolve_tex_set(nsrc))
                                            && a == b
                                        {
                                            count += ncount;
                                            merged_tex_draws += 1;
                                            cur += 1;
                                        } else {
                                            break;
                                        }
                                    }
                                    if let Some(tset) = tex_set {
                                        cull_visible_instances(
                                            &self.plan.tex_quads,
                                            start,
                                            count,
                                            sr_f,
                                            &mut vis_bytes,
                                            |q| tex_quad_world_aabb(q, motion_slots),
                                        )
                                        .map(|cull| {
                                            PreparedDraw::Instanced {
                                                pso_idx: P_TEX,
                                                cull,
                                                frag_set: Some(tset),
                                            }
                                        })
                                    } else {
                                        None
                                    }
                                }
                                DrawBatch::NonTex(non_tex) => {
                                    cur += 1;
                                    match non_tex {
                                        NonTexBatch::Quads { start, count } => {
                                            cull_visible_instances(
                                                &self.plan.quads,
                                                start,
                                                count,
                                                sr_f,
                                                &mut vis_bytes,
                                                |q| quad_world_aabb(q, motion_slots),
                                            )
                                            .map(
                                                |cull| PreparedDraw::Instanced {
                                                    pso_idx: P_QUAD,
                                                    cull,
                                                    frag_set: None,
                                                },
                                            )
                                        }
                                        NonTexBatch::Canvas(idx) => {
                                            let (fi, ic, bv) =
                                                self.standalone_canvas_ranges[idx as usize];
                                            let vis = ic > 0
                                                && sr_f.is_none_or(|sr| {
                                                    let ch = &packet.canvases[idx as usize];
                                                    let m = motion_slots
                                                        .get(ch.motion_id as usize)
                                                        .copied()
                                                        .unwrap_or(GpuMotionSlot::IDENTITY);
                                                    m.opacity() > 0.0001
                                                        && aabb_overlaps_sr(
                                                            world_aabb_of_rect(
                                                                ch.effective_bounds(),
                                                                0.0,
                                                                &m,
                                                                ch.motion_id,
                                                            ),
                                                            sr,
                                                        )
                                                });
                                            vis.then_some(PreparedDraw::Canvas { idx, fi, ic, bv })
                                        }
                                        NonTexBatch::CanvasBatch {
                                            order_start,
                                            order_count,
                                        } => {
                                            let start = order_start as usize;
                                            let end = start.saturating_add(order_count as usize);
                                            if order_count == 0 {
                                                None
                                            } else if let (
                                                Some(&(fi, _)),
                                                Some(&(last_fi, last_ic)),
                                            ) = (
                                                self.micro_order_ranges.get(start),
                                                self.micro_order_ranges.get(end - 1),
                                            ) {
                                                let ic = last_fi
                                                    .saturating_add(last_ic)
                                                    .saturating_sub(fi);
                                                let vis = ic > 0
                                                    && sr_f.is_none_or(|sr| {
                                                        self.plan.canvas_order[start..end]
                                                            .iter()
                                                            .any(|&cidx| {
                                                                packet
                                                                    .canvases
                                                                    .get(cidx as usize)
                                                                    .is_some_and(|ch| {
                                                                        let m = motion_slots
                                                                            .get(
                                                                                ch.motion_id
                                                                                    as usize,
                                                                            )
                                                                            .copied()
                                                                            .unwrap_or(
                                                                                GpuMotionSlot::IDENTITY,
                                                                            );
                                                                        m.opacity() > 0.0001
                                                                            && aabb_overlaps_sr(
                                                                                world_aabb_of_rect(
                                                                                    ch.effective_bounds(),
                                                                                    0.0,
                                                                                    &m,
                                                                                    ch.motion_id,
                                                                                ),
                                                                                sr,
                                                                            )
                                                                    })
                                                            })
                                                    });
                                                vis.then_some(PreparedDraw::CanvasBatch { fi, ic })
                                            } else {
                                                None
                                            }
                                        }
                                        NonTexBatch::CanvasGlows { start, count } => {
                                            cull_visible_instances(
                                                packet.canvas_glows,
                                                start,
                                                count,
                                                sr_f,
                                                &mut vis_bytes,
                                                |g| glow_world_aabb(g, motion_slots),
                                            )
                                            .map(
                                                |cull| PreparedDraw::Instanced {
                                                    pso_idx: P_CANVAS_GLOW,
                                                    cull,
                                                    frag_set: None,
                                                },
                                            )
                                        }
                                        NonTexBatch::BrandLoaders { start, count } => {
                                            cull_visible_instances(
                                                packet.brand_loaders,
                                                start,
                                                count,
                                                sr_f,
                                                &mut vis_bytes,
                                                |loader| loader_world_aabb(loader, motion_slots),
                                            )
                                            .map(
                                                |cull| PreparedDraw::Instanced {
                                                    pso_idx: P_BRAND_LOADER,
                                                    cull,
                                                    frag_set: None,
                                                },
                                            )
                                        }
                                    }
                                }
                            };
                            if let Some(prepared_draw) = match_draw {
                                let sparse_set = match &prepared_draw {
                                    PreparedDraw::Instanced {
                                        cull: CulledInstances::Sparse(_),
                                        ..
                                    } => {
                                        let frame_slot = &mut self.ring.slots[slot];
                                        let (sb, soff, slen) = frame_slot.upload.write_bytes(
                                            &self.ctx.device,
                                            &self.ctx.mem_props,
                                            &self.tracker,
                                            &mut frame_slot.retired_buffers,
                                            self.ctx.min_ssbo_offset_alignment,
                                            &vis_bytes,
                                        )?;
                                        Some(alloc_transient_data_set(
                                            &self.ctx,
                                            frame_slot,
                                            &mut self.scratch_data_sets,
                                            sb,
                                            soff,
                                            slen,
                                        )?)
                                    }
                                    _ => None,
                                };
                                ensure_dst(
                                    self,
                                    &mut active_pass,
                                    &mut root_layout,
                                    &mut layer_cleared,
                                    &mut layer_dirty,
                                    &mut cleared,
                                    &mut bd_cursor,
                                    target_slot,
                                )?;
                                let ap = active_pass.as_mut().expect("active pass");
                                match prepared_draw {
                                    PreparedDraw::Instanced {
                                        pso_idx,
                                        cull,
                                        frag_set,
                                    } => {
                                        let pso = frame_psos[pso_idx].expect("instanced pso");
                                        let layout_kind = if pso_idx == P_TEX {
                                            LayoutKind::Tex
                                        } else {
                                            LayoutKind::Data
                                        };
                                        let pl = self.ctx.layouts().for_kind(layout_kind);
                                        let (base_inst, inst_count, set1) = match cull {
                                            CulledInstances::Direct(bi, ic) => {
                                                let s1 = match pso_idx {
                                                    P_TEX => tex_quads_set.expect("tex quads set"),
                                                    P_QUAD => quads_set.expect("quads set"),
                                                    P_CANVAS_GLOW => {
                                                        canvas_glows_set.expect("chart glows set")
                                                    }
                                                    _ => brand_loaders_set
                                                        .expect("brand loaders set"),
                                                };
                                                (bi, ic, s1)
                                            }
                                            CulledInstances::Sparse(ic) => {
                                                (0, ic, sparse_set.expect("sparse set"))
                                            }
                                        };
                                        if ap.active_pso != Some(pso_idx) {
                                            unsafe {
                                                self.ctx.device.cmd_bind_pipeline(
                                                    cmd,
                                                    vk::PipelineBindPoint::GRAPHICS,
                                                    pso,
                                                );
                                            }
                                            ap.active_pso = Some(pso_idx);
                                        }
                                        if ap.active_set1 != Some(set1) {
                                            unsafe {
                                                self.ctx.device.cmd_bind_descriptor_sets(
                                                    cmd,
                                                    vk::PipelineBindPoint::GRAPHICS,
                                                    pl,
                                                    0,
                                                    &[frame_set, set1],
                                                    &[],
                                                );
                                            }
                                            ap.active_set1 = Some(set1);
                                        }
                                        if let Some(tset) = frag_set
                                            && ap.active_set2 != Some(tset)
                                        {
                                            unsafe {
                                                self.ctx.device.cmd_bind_descriptor_sets(
                                                    cmd,
                                                    vk::PipelineBindPoint::GRAPHICS,
                                                    pl,
                                                    2,
                                                    &[tset],
                                                    &[],
                                                );
                                            }
                                            ap.active_set2 = Some(tset);
                                        }
                                        let pc = PushConstants {
                                            viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                                            inv_viewport: [
                                                1.0 / dst_vp.0 as f32,
                                                1.0 / dst_vp.1 as f32,
                                            ],
                                            base_instance: base_inst,
                                            extra_idx: 0,
                                            pad0: 0,
                                            pad1: 0,
                                        };
                                        unsafe {
                                            self.ctx.device.cmd_push_constants(
                                                cmd,
                                                pl,
                                                vk::ShaderStageFlags::VERTEX
                                                    | vk::ShaderStageFlags::FRAGMENT,
                                                0,
                                                bytemuck::bytes_of(&pc),
                                            );
                                            self.ctx.device.cmd_draw(cmd, 6, inst_count, 0, 0);
                                        }
                                    }
                                    PreparedDraw::Canvas { idx, fi, ic, bv } => {
                                        let pso = frame_psos[P_CANVAS].expect("canvas pso");
                                        let pl = self.ctx.layouts().for_kind(LayoutKind::Data);
                                        if ap.active_pso != Some(P_CANVAS) {
                                            unsafe {
                                                self.ctx.device.cmd_bind_pipeline(
                                                    cmd,
                                                    vk::PipelineBindPoint::GRAPHICS,
                                                    pso,
                                                );
                                            }
                                            ap.active_pso = Some(P_CANVAS);
                                        }
                                        unsafe {
                                            self.ctx.device.cmd_bind_vertex_buffers(
                                                cmd,
                                                0,
                                                &[self
                                                    .scene_bufs
                                                    .standalone_canvas_vb
                                                    .active_buffer()],
                                                &[0],
                                            );
                                            self.ctx.device.cmd_bind_index_buffer(
                                                cmd,
                                                self.scene_bufs
                                                    .standalone_canvas_ib
                                                    .active_buffer(),
                                                0,
                                                vk::IndexType::UINT32,
                                            );
                                        }
                                        let canvas_metas_set =
                                            canvas_metas_set.expect("canvas metas set");
                                        if ap.active_set1 != Some(canvas_metas_set) {
                                            unsafe {
                                                self.ctx.device.cmd_bind_descriptor_sets(
                                                    cmd,
                                                    vk::PipelineBindPoint::GRAPHICS,
                                                    pl,
                                                    0,
                                                    &[frame_set, canvas_metas_set],
                                                    &[],
                                                );
                                            }
                                            ap.active_set1 = Some(canvas_metas_set);
                                        }
                                        let pc = PushConstants {
                                            viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                                            inv_viewport: [
                                                1.0 / dst_vp.0 as f32,
                                                1.0 / dst_vp.1 as f32,
                                            ],
                                            base_instance: idx,
                                            extra_idx: 0,
                                            pad0: 0,
                                            pad1: 0,
                                        };
                                        unsafe {
                                            self.ctx.device.cmd_push_constants(
                                                cmd,
                                                pl,
                                                vk::ShaderStageFlags::VERTEX
                                                    | vk::ShaderStageFlags::FRAGMENT,
                                                0,
                                                bytemuck::bytes_of(&pc),
                                            );
                                            self.ctx.device.cmd_draw_indexed(cmd, ic, 1, fi, bv, 0);
                                        }
                                    }
                                    PreparedDraw::CanvasBatch { fi, ic } => {
                                        let pso = frame_psos[P_CANVAS].expect("canvas pso");
                                        let pl = self.ctx.layouts().for_kind(LayoutKind::Data);
                                        if ap.active_pso != Some(P_CANVAS) {
                                            unsafe {
                                                self.ctx.device.cmd_bind_pipeline(
                                                    cmd,
                                                    vk::PipelineBindPoint::GRAPHICS,
                                                    pso,
                                                );
                                            }
                                            ap.active_pso = Some(P_CANVAS);
                                        }
                                        unsafe {
                                            self.ctx.device.cmd_bind_vertex_buffers(
                                                cmd,
                                                0,
                                                &[self.scene_bufs.micro_canvas_vb.active_buffer()],
                                                &[0],
                                            );
                                            self.ctx.device.cmd_bind_index_buffer(
                                                cmd,
                                                self.scene_bufs.micro_canvas_ib.active_buffer(),
                                                0,
                                                vk::IndexType::UINT32,
                                            );
                                        }
                                        let canvas_metas_set =
                                            canvas_metas_set.expect("canvas metas set");
                                        if ap.active_set1 != Some(canvas_metas_set) {
                                            unsafe {
                                                self.ctx.device.cmd_bind_descriptor_sets(
                                                    cmd,
                                                    vk::PipelineBindPoint::GRAPHICS,
                                                    pl,
                                                    0,
                                                    &[frame_set, canvas_metas_set],
                                                    &[],
                                                );
                                            }
                                            ap.active_set1 = Some(canvas_metas_set);
                                        }
                                        let pc = PushConstants {
                                            viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                                            inv_viewport: [
                                                1.0 / dst_vp.0 as f32,
                                                1.0 / dst_vp.1 as f32,
                                            ],
                                            base_instance: 0,
                                            extra_idx: 0,
                                            pad0: 0,
                                            pad1: 0,
                                        };
                                        unsafe {
                                            self.ctx.device.cmd_push_constants(
                                                cmd,
                                                pl,
                                                vk::ShaderStageFlags::VERTEX
                                                    | vk::ShaderStageFlags::FRAGMENT,
                                                0,
                                                bytemuck::bytes_of(&pc),
                                            );
                                            self.ctx.device.cmd_draw_indexed(cmd, ic, 1, fi, 0, 0);
                                        }
                                    }
                                }
                            }
                            next = plan_batches.get(cur).copied();
                        }
                    }
                }
            }

            while !lstack.is_empty() {
                finish_layer(
                    self,
                    &mut active_pass,
                    &mut root_layout,
                    &mut layer_cleared,
                    &mut layer_dirty,
                    &mut cleared,
                    &mut bd_cursor,
                    &mut lstack,
                )?;
            }

            if !cleared {
                ensure_root(
                    self,
                    &mut active_pass,
                    &mut root_layout,
                    &mut cleared,
                    &mut bd_cursor,
                )?;
            }
            Ok(())
        })();
        end_active(&self.ctx.device, &mut active_pass);

        self.plan.batches = plan_batches;
        lstack.clear();
        self.scratch_lstack = lstack;
        layer_cleared.clear();
        self.scratch_layer_cleared = layer_cleared;
        layer_dirty.clear();
        self.scratch_layer_dirty = layer_dirty;
        layer_scissors.clear();
        self.scratch_layer_scissors = layer_scissors;
        vis_bytes.clear();
        self.scratch_vis_bytes = vis_bytes;
        encode_res?;

        if use_inter {
            if let Some(off) = self.offscreen.as_mut() {
                off.tex.layout = root_layout;
            }
            if let Some(sf) = swap_frame.as_ref() {
                let mut sf_layout = vk::ImageLayout::UNDEFINED;
                if sf.usage.contains(vk::ImageUsageFlags::TRANSFER_DST) {
                    let off = self.offscreen.as_mut().expect("offscreen");
                    let cw = sf.extent.width.min(off.cap.0).max(1);
                    let ch = sf.extent.height.min(off.cap.1).max(1);
                    cmd_copy_image_region(
                        &self.ctx.device,
                        cmd,
                        off.tex.image,
                        &mut off.tex.layout,
                        sf.image,
                        &mut sf_layout,
                        0,
                        0,
                        0,
                        0,
                        cw,
                        ch,
                    );
                } else {
                    let (off_view, off_act, off_cap) = {
                        let off = self.offscreen.as_mut().expect("offscreen");
                        transition_image(
                            &self.ctx.device,
                            cmd,
                            off.tex.image,
                            &mut off.tex.layout,
                            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        );
                        (off.tex.view, off.active, off.cap)
                    };
                    transition_image(
                        &self.ctx.device,
                        cmd,
                        sf.image,
                        &mut sf_layout,
                        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    );
                    let (uv_scale, uv_min, uv_max) = uv_subregion_params(off_act, off_cap);
                    let u = BackdropUniform {
                        rect: [0.0; 4],
                        radii: [0.0; 4],
                        texel_offset: [1.0, 0.0],
                        uv_scale,
                        uv_min,
                        uv_max,
                        clip_id: 0,
                        motion_id: 0,
                        pad0: 0,
                        pad1: 0,
                    };
                    let u_idx = bd_cursor;
                    unsafe {
                        let dst_ptr = bd_ptr.cast::<u8>().add(u_idx as usize * bd_stride as usize);
                        std::ptr::copy_nonoverlapping(
                            bytemuck::bytes_of(&u).as_ptr(),
                            dst_ptr,
                            size_of::<BackdropUniform>(),
                        );
                    }
                    let lset = alloc_transient_layer_set(
                        &self.ctx,
                        &mut self.ring.slots[slot],
                        bd_buf.expect("bd buf"),
                        bd_off,
                        off_view,
                    )?;
                    let dst_vp = (sf.extent.width.max(1), sf.extent.height.max(1));
                    begin_dynamic_pass(
                        &self.ctx.device,
                        cmd,
                        sf.view,
                        dst_vp,
                        None,
                        dst_vp.0,
                        dst_vp.1,
                        vk::AttachmentLoadOp::CLEAR,
                        [0.0; 4],
                    );
                    let pso = frame_psos[P_LAYER].expect("layer pso");
                    let pl = self.ctx.layouts().for_kind(LayoutKind::Layer);
                    let pc = PushConstants {
                        viewport: [dst_vp.0 as f32, dst_vp.1 as f32],
                        inv_viewport: [1.0 / dst_vp.0 as f32, 1.0 / dst_vp.1 as f32],
                        base_instance: 0,
                        extra_idx: 0,
                        pad0: 0,
                        pad1: 0,
                    };
                    unsafe {
                        self.ctx.device.cmd_bind_pipeline(
                            cmd,
                            vk::PipelineBindPoint::GRAPHICS,
                            pso,
                        );
                        self.ctx.device.cmd_bind_descriptor_sets(
                            cmd,
                            vk::PipelineBindPoint::GRAPHICS,
                            pl,
                            0,
                            &[frame_set, lset],
                            &[u_idx * bd_stride as u32],
                        );
                        self.ctx.device.cmd_push_constants(
                            cmd,
                            pl,
                            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                            0,
                            bytemuck::bytes_of(&pc),
                        );
                        self.ctx.device.cmd_draw(cmd, 3, 1, 0, 0);
                        self.ctx.device.cmd_end_rendering(cmd);
                    }
                }
                transition_image(
                    &self.ctx.device,
                    cmd,
                    sf.image,
                    &mut sf_layout,
                    vk::ImageLayout::PRESENT_SRC_KHR,
                );
            }
        } else if let Some(sf) = swap_frame.as_ref() {
            transition_image(
                &self.ctx.device,
                cmd,
                sf.image,
                &mut root_layout,
                vk::ImageLayout::PRESENT_SRC_KHR,
            );
        }

        let wait_sem = swap_frame.as_ref().map(|sf| {
            (
                sf.image_available,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            )
        });
        let signal_sem = swap_frame
            .as_ref()
            .map(|sf| (sf.render_finished, vk::PipelineStageFlags2::ALL_COMMANDS));
        if let Err(err) = self.ring.submit_slot(slot, wait_sem, signal_sem) {
            if err.to_string().contains("DEVICE_LOST") {
                evict_shared_context(&self.ctx);
            }
            return Err(err);
        }

        if let (Some(pres), Some(sf)) = (self.presenter.as_mut(), swap_frame) {
            let needs_recreate = pres.present(sf.image_index, sf.render_finished, sf.suboptimal)?;
            if needs_recreate {
                self.ring.drain(Some(&self.persistent_pools));
                self.scene_bufs.clear_all_bound();
                pres.recreate()?;
                self.damage_tracker.invalidate_all();
            }
        }

        self.damage_tracker.mark_rendered(0);
        self.damage_tracker.mark_presented();
        self.fence += 1;
        self.canvas_batches_coalesced += self.plan.canvas_batches_coalesced;
        let total_us = t0.elapsed().as_micros() as u64;
        let mut stats = self.plan.stats(
            self.standalone_canvas_tris + self.micro_canvas_tris,
            upload_bytes,
            total_us,
            self.ctx.backend_label,
        );
        stats.draw_calls = stats.draw_calls.saturating_sub(merged_tex_draws);
        Ok(stats)
    }
}

impl Drop for VulkanRenderer {
    fn drop(&mut self) {
        self.ring.drain(Some(&self.persistent_pools));
    }
}
