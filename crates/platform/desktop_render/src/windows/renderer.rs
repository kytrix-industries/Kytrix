use std::{
    collections::VecDeque, ffi::c_void, hash::Hasher, mem::size_of, ptr::NonNull, sync::Arc,
    time::Instant,
};

use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};
use etagere::{AllocId, AtlasAllocator, size2};
use smallvec::SmallVec;
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        Direct3D12::{
            D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_HEAP_TYPE_READBACK, D3D12_INDEX_BUFFER_VIEW,
            D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATES, D3D12_SUBRESOURCE_FOOTPRINT, D3D12_TEXTURE_DATA_PITCH_ALIGNMENT,
            D3D12_VERTEX_BUFFER_VIEW, D3D12_VIEWPORT, ID3D12GraphicsCommandList, ID3D12Resource,
        },
        Dxgi::Common::{
            DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R32_UINT,
        },
    },
};

use crate::{
    capacity::{
        AUX_TARGET_QUANTUM, BackendMode, CanvasUploadState, DamageTracker,
        SURFACE_CAPACITY_QUANTUM, backdrop_pyramid_rects, clamp_atlas_used_height, clamp_u32_rect,
        expand_u32_rect_for_f32, quantize_aux_capacity, quantize_surface_capacity, rect_u32_covers,
        rect_u32_overlaps_f32_padded, rects_overlap_padded, scale_scissor_down2,
        should_trim_capacity, subrect_uv_params, surface_err, union_u32_rect, uv_subregion_params,
    },
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    error::RenderError,
    packet::{
        AtlasKind, AtlasSource, BackdropBlurItem, BatchPlan, EffectQuad, FramePacket,
        GpuCanvasGlow, GpuCanvasVertex, GpuClipEntry, GpuMotionSlot, GpuTelemetry, RenderBatch,
        RenderDamage, RenderStats, ResourceId, RgbaImage, TexQuad, TexSource,
    },
    windows::{
        bootstrap::take_prewarmed_parts,
        device::{SharedD3d12Context, acquire_shared_context, evict_shared_context},
        memory::{
            DescriptorTable, FrameRing, GpuMemoryTracker, MAX_SURFACE_DIM, SceneGpuBuffers,
            SceneUploadSlices, TrackedResource, copy_texture_region, copy_texture_to_readback,
            copy_upload_to_texture, create_committed_buffer, create_committed_texture2d,
            fallback_rgba8_format, map_write_only_with, transition_resource, transition_resources,
        },
        pipeline::{
            P_BD_COMP, P_BRAND_LOADER, P_CANVAS, P_CANVAS_GLOW, P_KAWASE_DOWN, P_LAYER, P_QUAD,
            P_SRGB_PREMUL_RESOLVE, P_TEX, PSO_COUNT, ROOT_CONSTANT_DWORDS,
        },
        swapchain::{D3d12Presenter, DCompSwapChainPresenter, PresentAcquire},
    },
};

pub type Win32BindSwapChainFn =
    Arc<dyn Fn(Option<NonNull<c_void>>) -> Result<(), String> + Send + Sync>;

const IMAGE_CACHE_MAX_ENTRIES: usize = 512;
const SMALL_IMAGE_MAX_DIM: u32 = 128;
const IMAGE_ATLAS_PAGE_SIZE: u32 = 512;
const BD_BLUR_CACHE_MAX: usize = 8;

pub(crate) fn d3d_readback_err(e: windows::core::Error) -> RenderError {
    RenderError::Readback(e.to_string().into())
}

pub(crate) fn evict_on_removed(ctx: &Arc<SharedD3d12Context>, removed: bool) {
    if removed {
        evict_shared_context(ctx);
    }
}

fn quantize_aux_capacity_clamped(active: (u32, u32), current_cap: (u32, u32)) -> (u32, u32) {
    let clamped_active = (
        active.0.clamp(1, MAX_SURFACE_DIM),
        active.1.clamp(1, MAX_SURFACE_DIM),
    );
    let (w, h) = quantize_aux_capacity(clamped_active, current_cap);
    (w.min(MAX_SURFACE_DIM), h.min(MAX_SURFACE_DIM))
}

fn noop_first_reveal() {}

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
struct RootConstants {
    viewport: [f32; 2],
    inv_viewport: [f32; 2],
    clips_idx: u32,
    motions_idx: u32,
    data_idx: u32,
    tex_idx: u32,
    extra_idx: u32,
    base_instance: u32,
    pad0: u32,
    pad1: u32,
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
    tex: TrackedResource,
    rtv_slot: u32,
    cap: (u32, u32),
    active: (u32, u32),
}

struct AuxTexture {
    tex: TrackedResource,
    rtv_slot: u32,
    srv_slot: u32,
}

struct SceneTarget {
    cap: (u32, u32),
    aux: AuxTexture,
}

struct BackdropTargets {
    cap: (u32, u32),
    targets: [AuxTexture; 3],
}

struct BackdropSnapshotState {
    target_depth: usize,
    active_vp: (u32, u32),
    copy_rect: [u32; 4],
    blur_px: Option<f32>,
    composited_rects: SmallVec<[[f32; 4]; 8]>,
}

struct CachedBackdropTex {
    tex: TrackedResource,
    srv_slot: u32,
    cap: (u32, u32),
    active: (u32, u32),
    sub: [u32; 4],
    key: u64,
}

#[inline(always)]
fn fin_f32(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

#[inline(always)]
fn nn_f32(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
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
    if !(rect[2].is_finite() && rect[2] > 0.5)
        || !(rect[3].is_finite() && rect[3] > 0.5)
        || !(m.opacity().is_finite() && m.opacity() > 0.0001)
    {
        return None;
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
    Some(world_aabb_of_rect(rect, pad, &m, q.meta[2]))
}

fn tex_quad_world_aabb(q: &TexQuad, motions: &[GpuMotionSlot]) -> Option<[f32; 4]> {
    let m = motions
        .get(q.meta[1] as usize)
        .copied()
        .unwrap_or(GpuMotionSlot::IDENTITY);
    if !(q.rect[2].is_finite() && q.rect[2] > 0.0)
        || !(q.rect[3].is_finite() && q.rect[3] > 0.0)
        || !(m.opacity().is_finite() && m.opacity() > 0.0001)
    {
        return None;
    }
    let pad = if q.meta[2] == TexQuad::MODE_IMAGE {
        1.0
    } else if q.meta[1] != 0 {
        0.5
    } else {
        0.0
    };
    Some(world_aabb_of_rect(q.rect, pad, &m, q.meta[1]))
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

fn compute_backdrop_region_hash(
    batches: &[RenderBatch],
    quads: &[EffectQuad],
    tex_quads: &[TexQuad],
    packet: &FramePacket<'_>,
    end_cur: usize,
    copy_rect: [u32; 4],
    root_vp: (u32, u32),
    clear_bits: [u32; 4],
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
    let motion_slots = packet.motion_slots;
    let cr = [
        copy_rect[0] as f32,
        copy_rect[1] as f32,
        copy_rect[0].saturating_add(copy_rect[2]) as f32,
        copy_rect[1].saturating_add(copy_rect[3]) as f32,
    ];
    for &b in &batches[..end_cur] {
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
                if let Some(prev_bd) = packet.backdrop_blurs.get(prev_idx as usize)
                    && backdrop_is_visible(prev_bd, packet)
                {
                    let pw = backdrop_world_rect(prev_bd, packet);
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

struct AtlasPageGpu {
    tex: TrackedResource,
    srv_slot: u32,
    kind: AtlasKind,
    epoch: u64,
    rev: u64,
}

struct ImageAtlasPage {
    tex: TrackedResource,
    srv_slot: u32,
    allocator: AtlasAllocator,
    state: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
}

enum ImageStorage {
    Atlas {
        page: usize,
        alloc_id: AllocId,
        uv_rect: [f32; 4],
    },
    Dedicated {
        tex: TrackedResource,
        srv_slot: u32,
    },
}

struct ImageGpuEntry {
    storage: ImageStorage,
    last_used_frame: u64,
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

pub struct D3d12Renderer {
    ctx: Arc<SharedD3d12Context>,
    tracker: Arc<GpuMemoryTracker>,
    ring: FrameRing,
    descriptors: DescriptorTable,
    scene_bufs: SceneGpuBuffers,
    presenter: Option<Box<dyn D3d12Presenter>>,
    flush_first_reveal: fn(),
    offscreen: Option<OffscreenTarget>,
    damage_tracker: DamageTracker,
    pending_damage: RenderDamage,
    atlas_pages: Vec<AtlasPageGpu>,
    atlas_seq: u64,
    fallback_tex: (TrackedResource, u32),
    fallback_initialized: bool,
    image_cache: AHashMap<(ResourceId, u32, u32), ImageGpuEntry>,
    image_atlas_pages: Vec<ImageAtlasPage>,
    retired_image_allocs: VecDeque<(u64, usize, AllocId)>,
    image_keys: Vec<Option<(ResourceId, u32, u32)>>,
    frame_seq: u64,
    backdrop: Option<BackdropTargets>,
    bd_blur_cache: Vec<CachedBackdropTex>,
    scene_target: Option<SceneTarget>,
    layers: (u32, u32, Vec<AuxTexture>),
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
    scratch_canvas_metas: Vec<[u32; 4]>,
    canvas_upload: CanvasUploadState,
    canvas_geom_uploads: u64,
    canvas_meta_uploads: u64,
    canvas_glow_uploads: u64,
    canvas_batches_coalesced: u64,
    fence: u64,
    aux_alloc_gen: u64,
    backdrop_copy_count: u64,
    kawase_pass_count: u64,
    partial_scissor_frames: u64,
    full_render_frames: u64,
    #[cfg(test)]
    bd_blur_cache_hits: u64,
    #[cfg(test)]
    canvas_upload_count: u64,
    #[cfg(test)]
    atlas_barrier_count: u64,
}

impl D3d12Renderer {
    fn from_prewarmed_parts(
        ctx: Arc<SharedD3d12Context>,
        tracker: Arc<GpuMemoryTracker>,
        ring: FrameRing,
        descriptors: DescriptorTable,
        scene_bufs: SceneGpuBuffers,
        fallback_tex: (TrackedResource, u32),
        presenter: Option<Box<dyn D3d12Presenter>>,
        offscreen: Option<OffscreenTarget>,
    ) -> Self {
        let buf_count = presenter.as_ref().map_or(1, |p| p.buffer_count());
        Self {
            ctx,
            tracker,
            ring,
            descriptors,
            scene_bufs,
            presenter,
            flush_first_reveal: noop_first_reveal,
            offscreen,
            damage_tracker: DamageTracker::new(buf_count),
            pending_damage: RenderDamage::Full,
            atlas_pages: Vec::with_capacity(4),
            atlas_seq: 0,
            fallback_tex,
            fallback_initialized: false,
            image_cache: AHashMap::new(),
            image_atlas_pages: Vec::new(),
            retired_image_allocs: VecDeque::new(),
            image_keys: Vec::new(),
            frame_seq: 0,
            backdrop: None,
            bd_blur_cache: Vec::new(),
            scene_target: None,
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
            scratch_canvas_metas: Vec::new(),
            canvas_upload: CanvasUploadState::default(),
            canvas_geom_uploads: 0,
            canvas_meta_uploads: 0,
            canvas_glow_uploads: 0,
            canvas_batches_coalesced: 0,
            fence: 0,
            aux_alloc_gen: 0,
            backdrop_copy_count: 0,
            kawase_pass_count: 0,
            partial_scissor_frames: 0,
            full_render_frames: 0,
            #[cfg(test)]
            bd_blur_cache_hits: 0,
            #[cfg(test)]
            canvas_upload_count: 0,
            #[cfg(test)]
            atlas_barrier_count: 0,
        }
    }

    fn from_context_parts(
        ctx: Arc<SharedD3d12Context>,
        tracker: Arc<GpuMemoryTracker>,
        ring: FrameRing,
        mut descriptors: DescriptorTable,
        fb_tex: TrackedResource,
        presenter: Option<Box<dyn D3d12Presenter>>,
        off: Option<(u32, u32, u32, u32)>,
    ) -> Result<Self, RenderError> {
        let scene_bufs = SceneGpuBuffers::new(&ctx.device, &tracker, &mut descriptors)?;
        let fb_srv = descriptors.alloc_persistent_srv(0)?;
        descriptors.write_tex2d_srv(
            &ctx.device,
            fb_srv,
            &fb_tex.resource,
            fallback_rgba8_format(),
        );
        let offscreen = match off {
            Some((cw, ch, aw, ah)) => Some(make_offscreen(
                &ctx.device,
                &tracker,
                &mut descriptors,
                cw,
                ch,
                aw,
                ah,
            )?),
            None => None,
        };
        Ok(Self::from_prewarmed_parts(
            ctx,
            tracker,
            ring,
            descriptors,
            scene_bufs,
            (fb_tex, fb_srv),
            presenter,
            offscreen,
        ))
    }

    pub(crate) fn build_with_context(
        ctx: Result<Arc<SharedD3d12Context>, RenderError>,
        make_target: &mut dyn FnMut(
            &Arc<SharedD3d12Context>,
            &Arc<GpuMemoryTracker>,
            &mut DescriptorTable,
        ) -> Result<
            (
                Option<Box<dyn D3d12Presenter>>,
                Option<(u32, u32, u32, u32)>,
            ),
            RenderError,
        >,
    ) -> Result<Self, RenderError> {
        Self::build_with_ops(
            ctx,
            &mut |c| DescriptorTable::new(&c.device),
            &mut |c, tr| FrameRing::new(&c.device, tr),
            &mut |c, tr| {
                create_committed_texture2d(
                    &c.device,
                    tr,
                    (1, 1),
                    fallback_rgba8_format(),
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                )
            },
            make_target,
        )
    }

    pub(crate) fn build_with_ops(
        ctx: Result<Arc<SharedD3d12Context>, RenderError>,
        make_desc: &mut dyn FnMut(&Arc<SharedD3d12Context>) -> Result<DescriptorTable, RenderError>,
        make_ring: &mut dyn FnMut(
            &Arc<SharedD3d12Context>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<FrameRing, RenderError>,
        make_fb_tex: &mut dyn FnMut(
            &Arc<SharedD3d12Context>,
            &Arc<GpuMemoryTracker>,
        ) -> Result<TrackedResource, RenderError>,
        make_target: &mut dyn FnMut(
            &Arc<SharedD3d12Context>,
            &Arc<GpuMemoryTracker>,
            &mut DescriptorTable,
        ) -> Result<
            (
                Option<Box<dyn D3d12Presenter>>,
                Option<(u32, u32, u32, u32)>,
            ),
            RenderError,
        >,
    ) -> Result<Self, RenderError> {
        let ctx = ctx?;
        let tracker = Arc::new(GpuMemoryTracker::default());
        let mut descriptors = make_desc(&ctx)?;
        let ring = make_ring(&ctx, &tracker)?;
        let fb_tex = make_fb_tex(&ctx, &tracker)?;
        let (presenter, offscreen_spec) = make_target(&ctx, &tracker, &mut descriptors)?;
        Self::from_context_parts(
            ctx,
            tracker,
            ring,
            descriptors,
            fb_tex,
            presenter,
            offscreen_spec,
        )
    }

    pub fn new_headless(w: u32, h: u32, mode: BackendMode) -> Result<Self, RenderError> {
        let (w, h) = (w.clamp(1, MAX_SURFACE_DIM), h.clamp(1, MAX_SURFACE_DIM));
        Self::build_with_context(acquire_shared_context(mode), &mut |_, _, _| {
            Ok((None, Some((w, h, w, h))))
        })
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
        Self::build_with_context(acquire_shared_context(mode), &mut |_, _, _| {
            Ok((None, Some((cw, ch, aw, ah))))
        })
    }

    pub fn new_for_win32_window(
        hwnd: isize,
        flush_first_reveal: fn(),
        width_px: u32,
        height_px: u32,
        mode: BackendMode,
        bind_frosted_swapchain: Option<Win32BindSwapChainFn>,
    ) -> Result<Self, RenderError> {
        if hwnd == 0 {
            return Err(surface_err("null win32 hwnd"));
        }
        Self::new_for_win32_window_with_ctx(
            acquire_shared_context(mode),
            HWND(hwnd as *mut c_void),
            flush_first_reveal,
            width_px,
            height_px,
            bind_frosted_swapchain,
        )
    }

    pub(crate) fn new_for_win32_window_with_ctx(
        ctx: Result<Arc<SharedD3d12Context>, RenderError>,
        hwnd: HWND,
        flush_first_reveal: fn(),
        width_px: u32,
        height_px: u32,
        bind_frosted_swapchain: Option<Win32BindSwapChainFn>,
    ) -> Result<Self, RenderError> {
        let pw = width_px.clamp(1, MAX_SURFACE_DIM);
        let ph = height_px.clamp(1, MAX_SURFACE_DIM);
        let ctx = ctx?;
        if let Some(mut parts) = take_prewarmed_parts(&ctx) {
            let pres: Box<dyn D3d12Presenter> = Box::new(DCompSwapChainPresenter::new(
                &parts.ctx,
                &parts.tracker,
                &mut parts.descriptors,
                hwnd,
                pw,
                ph,
                bind_frosted_swapchain,
            )?);
            let mut r = Self::from_prewarmed_parts(
                parts.ctx,
                parts.tracker,
                parts.ring,
                parts.descriptors,
                parts.scene_bufs,
                parts.fallback_tex,
                Some(pres),
                None,
            );
            r.flush_first_reveal = flush_first_reveal;
            return Ok(r);
        }
        let mut r = Self::build_with_context(Ok(ctx), &mut |ctx, tracker, descriptors| {
            let pres: Box<dyn D3d12Presenter> = Box::new(DCompSwapChainPresenter::new(
                ctx,
                tracker,
                descriptors,
                hwnd,
                pw,
                ph,
                bind_frosted_swapchain.clone(),
            )?);
            Ok((Some(pres), None))
        })?;
        r.flush_first_reveal = flush_first_reveal;
        Ok(r)
    }

    pub fn supports_translucent_surface(&self) -> bool {
        self.presenter.as_ref().is_some_and(|p| p.is_translucent())
    }

    pub(crate) fn new_with_presenter(
        mode: BackendMode,
        make_presenter: &mut dyn FnMut(
            &Arc<SharedD3d12Context>,
            &Arc<GpuMemoryTracker>,
            &mut DescriptorTable,
        ) -> Result<Box<dyn D3d12Presenter>, RenderError>,
    ) -> Result<Self, RenderError> {
        Self::build_with_context(
            acquire_shared_context(mode),
            &mut |ctx, tracker, descriptors| {
                let pres = make_presenter(ctx, tracker, descriptors)?;
                Ok((Some(pres), None))
            },
        )
    }

    pub fn batch_rebuilds(&self) -> u64 {
        self.batch_rebuilds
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

    #[cfg(test)]
    pub(crate) fn image_atlas_page_count(&self) -> usize {
        self.image_atlas_pages.len()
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

    pub fn last_gpu_time_us(&self) -> f64 {
        self.ring.last_gpu_time_us()
    }

    pub fn last_gpu_time_us_opt(&self) -> Option<f64> {
        self.ring.last_gpu_time_us_opt()
    }

    pub fn flush_gpu_and_read_time_us(&mut self) -> Option<f64> {
        self.ring
            .drain(&mut self.descriptors, self.ctx.timestamp_freq);
        self.ring.last_gpu_time_us_opt()
    }

    pub fn partial_scissor_frames(&self) -> u64 {
        self.partial_scissor_frames
    }

    pub fn full_render_frames(&self) -> u64 {
        self.full_render_frames
    }

    #[cfg(test)]
    pub(crate) fn surface_capacity_dimensions(&self) -> Option<(u32, u32)> {
        self.presenter.as_ref().map(|p| p.capacity_dimensions())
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
        self.presenter
            .as_ref()
            .map_or(0, |p| p.dirty_present_count())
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
    pub(crate) fn bd_blur_cache_hits(&self) -> u64 {
        self.bd_blur_cache_hits
    }

    #[cfg(test)]
    pub(crate) fn bd_blur_cache_len(&self) -> usize {
        self.bd_blur_cache.len()
    }

    #[cfg(test)]
    pub(crate) fn canvas_upload_count(&self) -> u64 {
        self.canvas_upload_count
    }

    #[cfg(test)]
    pub(crate) fn atlas_barrier_count(&self) -> u64 {
        self.atlas_barrier_count
    }

    pub fn kawase_pass_count(&self) -> u64 {
        self.kawase_pass_count
    }

    #[cfg(test)]
    pub(crate) fn backdrop_capacity(&self) -> Option<(u32, u32)> {
        self.backdrop.as_ref().map(|b| b.cap)
    }

    #[cfg(test)]
    pub(crate) fn scene_target_capacity(&self) -> Option<(u32, u32)> {
        self.scene_target.as_ref().map(|t| t.cap)
    }

    #[cfg(test)]
    pub(crate) fn descriptors_mut(&mut self) -> &mut DescriptorTable {
        &mut self.descriptors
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
    pub(crate) fn image_cache_len(&self) -> usize {
        self.image_cache.len()
    }

    #[cfg(test)]
    pub(crate) fn has_cached_image(&self, id: ResourceId) -> bool {
        self.image_cache.keys().any(|k| k.0 == id)
    }

    pub(crate) fn touch_cached_image(&mut self, key: (ResourceId, u32, u32)) {
        if let Some(entry) = self.image_cache.get_mut(&key) {
            entry.last_used_frame = self.frame_seq;
        }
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
            self.ring
                .drain(&mut self.descriptors, self.ctx.timestamp_freq);
        }
        if let Some(pres) = self.presenter.as_mut() {
            let changed = match pres.resize(&self.ctx.device, &self.descriptors, w, h) {
                Ok(changed) => changed,
                Err(e) => {
                    evict_on_removed(
                        &self.ctx,
                        unsafe { self.ctx.device.GetDeviceRemovedReason() }.is_err(),
                    );
                    return Err(e);
                }
            };
            if changed {
                self.damage_tracker.invalidate_all();
            }
        }
        Ok(())
    }

    pub fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        self.ring
            .drain(&mut self.descriptors, self.ctx.timestamp_freq);
        let active = self.presenter.as_ref().map_or_else(
            || self.offscreen.as_ref().map_or((1, 1), |o| o.active),
            |p| p.active_dimensions(),
        );
        if let Some(pres) = self.presenter.as_mut() {
            let trimmed = match pres.trim_capacity(&self.ctx.device, &self.descriptors) {
                Ok(t) => t,
                Err(e) => {
                    evict_on_removed(
                        &self.ctx,
                        unsafe { self.ctx.device.GetDeviceRemovedReason() }.is_err(),
                    );
                    return Err(e);
                }
            };
            if trimmed {
                self.damage_tracker.invalidate_all();
            }
        }
        let completed = self.ring.completed_fence();
        let target = quantize_aux_capacity_clamped(active, (0, 0));
        if let Some(bd) = self.backdrop.as_ref()
            && should_trim_capacity(bd.cap, target, AUX_TARGET_QUANTUM)
            && let Some(old) = self.backdrop.take()
        {
            for t in old.targets {
                self.descriptors.free_rtv(t.rtv_slot);
                self.descriptors
                    .defer_free_persistent_srv(t.srv_slot, completed);
            }
        }
        for old in self.bd_blur_cache.drain(..) {
            self.descriptors
                .defer_free_persistent_srv(old.srv_slot, completed);
        }
        if !self.layers.2.is_empty()
            && should_trim_capacity((self.layers.0, self.layers.1), target, AUX_TARGET_QUANTUM)
        {
            let (_, _, old_layers) = std::mem::take(&mut self.layers);
            for l in old_layers {
                self.descriptors.free_rtv(l.rtv_slot);
                self.descriptors
                    .defer_free_persistent_srv(l.srv_slot, completed);
            }
        }
        let scene_cap_target = quantize_surface_capacity(active, active, MAX_SURFACE_DIM);
        if let Some(st) = self.scene_target.as_ref()
            && should_trim_capacity(st.cap, scene_cap_target, SURFACE_CAPACITY_QUANTUM)
            && let Some(old) = self.scene_target.take()
        {
            self.descriptors.free_rtv(old.aux.rtv_slot);
            self.descriptors
                .defer_free_persistent_srv(old.aux.srv_slot, completed);
            self.damage_tracker.invalidate_all();
        }
        self.descriptors.recycle_retired_srvs(completed);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn readback_full_target(&mut self) -> Result<RgbaImage, RenderError> {
        let (res, cw, ch) = {
            let off = self
                .offscreen
                .as_ref()
                .ok_or_else(|| RenderError::Readback("no offscreen target".into()))?;
            (off.tex.resource.clone(), off.cap.0, off.cap.1)
        };
        self.readback_texture_region(&res, cw, ch)
    }

    #[cfg(test)]
    pub(crate) fn readback_raw_unorm_present(
        &mut self,
        tex: &ID3D12Resource,
        width: u32,
        height: u32,
    ) -> Result<RgbaImage, RenderError> {
        let (w, h) = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let unpadded = u64::from(w) * 4;
        let align = u64::from(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
        let row_pitch = (unpadded.div_ceil(align) * align) as u32;
        let total = u64::from(row_pitch) * u64::from(h);
        let readback = create_committed_buffer(
            &self.ctx.device,
            &self.tracker,
            total,
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
                Width: w,
                Height: h,
                Depth: 1,
                RowPitch: row_pitch,
            },
        };
        let _slot = self
            .ring
            .begin_untimed_frame(&mut self.descriptors, self.ctx.timestamp_freq)?;
        let cmd = self.ring.cmd_list.clone();
        transition_resource(
            &cmd,
            tex,
            D3D12_RESOURCE_STATE_PRESENT,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        copy_texture_to_readback(&cmd, &readback.resource, footprint, tex, w, h);
        transition_resource(
            &cmd,
            tex,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_PRESENT,
        );
        self.ring.end_and_submit(&self.ctx.queue)?;
        self.ring
            .drain(&mut self.descriptors, self.ctx.timestamp_freq);
        let ptr = map_write_only_with(&mut |p| {
            unsafe { readback.resource.Map(0, None, Some(p)) }.map_err(d3d_readback_err)
        })?;
        let mapped = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), total as usize) };
        let (u, p) = (unpadded as usize, row_pitch as usize);
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for r in 0..h as usize {
            pixels[r * u..(r + 1) * u].copy_from_slice(&mapped[r * p..r * p + u]);
        }
        unsafe { readback.resource.Unmap(0, None) };
        Ok(RgbaImage {
            width: w,
            height: h,
            pixels,
        })
    }

    fn readback_texture_region(
        &mut self,
        tex: &ID3D12Resource,
        width: u32,
        height: u32,
    ) -> Result<RgbaImage, RenderError> {
        self.readback_texture_region_with(
            tex,
            width,
            height,
            &mut |dev, tr, total| {
                create_committed_buffer(
                    dev,
                    tr,
                    total,
                    D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )
            },
            &mut |ring, desc, freq| ring.begin_untimed_frame(desc, freq),
            &mut |ring, queue| ring.end_and_submit(queue),
            &mut |res| {
                map_write_only_with(&mut |p| {
                    unsafe { res.Map(0, None, Some(p)) }.map_err(d3d_readback_err)
                })
            },
        )
    }

    pub(crate) fn readback_texture_region_with(
        &mut self,
        tex: &ID3D12Resource,
        width: u32,
        height: u32,
        make_rb: &mut dyn FnMut(
            &windows::Win32::Graphics::Direct3D12::ID3D12Device,
            &Arc<GpuMemoryTracker>,
            u64,
        ) -> Result<TrackedResource, RenderError>,
        begin_fn: &mut dyn FnMut(
            &mut FrameRing,
            &mut DescriptorTable,
            u64,
        ) -> Result<usize, RenderError>,
        submit_fn: &mut dyn FnMut(
            &mut FrameRing,
            &windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue,
        ) -> Result<u64, RenderError>,
        map_fn: &mut dyn FnMut(&ID3D12Resource) -> Result<*mut u8, RenderError>,
    ) -> Result<RgbaImage, RenderError> {
        let (w, h) = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        let unpadded = u64::from(w) * 4;
        let align = u64::from(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
        let row_pitch = (unpadded.div_ceil(align) * align) as u32;
        let total = u64::from(row_pitch) * u64::from(h);
        let readback = make_rb(&self.ctx.device, &self.tracker, total)?;
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                Width: w,
                Height: h,
                Depth: 1,
                RowPitch: row_pitch,
            },
        };
        let _slot = begin_fn(
            &mut self.ring,
            &mut self.descriptors,
            self.ctx.timestamp_freq,
        )?;
        let cmd = self.ring.cmd_list.clone();
        transition_resource(
            &cmd,
            tex,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        copy_texture_to_readback(&cmd, &readback.resource, footprint, tex, w, h);
        transition_resource(
            &cmd,
            tex,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
        submit_fn(&mut self.ring, &self.ctx.queue)?;
        self.ring
            .drain(&mut self.descriptors, self.ctx.timestamp_freq);
        let ptr = map_fn(&readback.resource)?;
        let mapped = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), total as usize) };
        let (u, p) = (unpadded as usize, row_pitch as usize);
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for r in 0..h as usize {
            pixels[r * u..(r + 1) * u].copy_from_slice(&mapped[r * p..r * p + u]);
        }
        unsafe { readback.resource.Unmap(0, None) };
        for px in pixels.as_chunks_mut::<4>().0 {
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

    fn sync_atlas(&mut self, slot: usize, atlas: &dyn AtlasSource) -> Result<u64, RenderError> {
        if self.atlas_seq == atlas.current_seq() && self.atlas_pages.len() == atlas.page_count() {
            return Ok(0);
        }
        let (mut uploaded, sz) = (0u64, (atlas.page_size() as u32).clamp(1, MAX_SURFACE_DIM));
        let mut full_pages = vec![false; atlas.page_count()];
        let mut dirty_count = 0usize;
        let inc_ok = atlas
            .for_each_dirty_rect_since(self.atlas_seq, &mut |_| dirty_count += 1)
            .is_some();
        let cmd = self.ring.cmd_list.clone();
        let pending_fence = self.ring.pending_submit_fence();
        let completed_fence = self.ring.completed_fence();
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
                AtlasKind::Mask => DXGI_FORMAT_R8_UNORM,
                AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            };
            let need_new = idx >= self.atlas_pages.len() || self.atlas_pages[idx].kind != kind;
            if need_new {
                let tex = create_committed_texture2d(
                    &self.ctx.device,
                    &self.tracker,
                    (sz, sz),
                    fmt,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                )?;
                let srv_slot = self.descriptors.alloc_persistent_srv(completed_fence)?;
                if idx < self.atlas_pages.len() {
                    let old_page = std::mem::replace(
                        &mut self.atlas_pages[idx],
                        AtlasPageGpu {
                            tex,
                            srv_slot,
                            kind,
                            epoch: 0,
                            rev: 0,
                        },
                    );
                    self.ring.slots[slot].retired.push(old_page.tex);
                    self.descriptors
                        .defer_free_persistent_srv(old_page.srv_slot, pending_fence);
                } else {
                    self.atlas_pages.push(AtlasPageGpu {
                        tex,
                        srv_slot,
                        kind,
                        epoch: 0,
                        rev: 0,
                    });
                }
                self.descriptors.write_tex2d_srv(
                    &self.ctx.device,
                    srv_slot,
                    &self.atlas_pages[idx].tex.resource,
                    fmt,
                );
            }
            let p = &mut self.atlas_pages[idx];
            if need_new || p.epoch != ep || (!inc_ok && p.rev != rev) {
                let used_h = clamp_atlas_used_height(atlas.page_used_height(idx as u16), s);
                if used_h > 0 {
                    let bpp = kind.bytes_per_pixel();
                    let slice_len = used_h as usize * s as usize * bpp;
                    let frame_slot = &mut self.ring.slots[slot];
                    let (src, fp) = frame_slot.upload.alloc_tex_upload(
                        &self.ctx.device,
                        &self.tracker,
                        &mut frame_slot.retired,
                        s as u32,
                        used_h as u32,
                        bpp,
                        fmt,
                        &px[..slice_len],
                    )?;
                    if !need_new {
                        transition_resource(
                            &cmd,
                            &p.tex.resource,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        );
                    }
                    copy_upload_to_texture(&cmd, &p.tex.resource, 0, 0, &src, fp);
                    uploaded += slice_len as u64;
                }
                if used_h > 0 || need_new {
                    transition_resource(
                        &cmd,
                        &p.tex.resource,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    );
                }
                p.epoch = ep;
                *full = true;
            }
            p.rev = rev;
        }
        if inc_ok && dirty_count > 0 {
            let mut upload_err: Option<RenderError> = None;
            let mut touched: SmallVec<[bool; 16]> =
                smallvec::smallvec![false; self.atlas_pages.len()];
            let mut staged: SmallVec<
                [(
                    usize,
                    u32,
                    u32,
                    ID3D12Resource,
                    D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
                ); 16],
            > = SmallVec::new();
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
                    let fmt = match p.kind {
                        AtlasKind::Mask => DXGI_FORMAT_R8_UNORM,
                        AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    };
                    let bpp = p.kind.bytes_per_pixel();
                    let frame_slot = &mut self.ring.slots[slot];
                    match frame_slot.upload.alloc_tex_upload(
                        &self.ctx.device,
                        &self.tracker,
                        &mut frame_slot.retired,
                        r.width as u32,
                        r.height as u32,
                        bpp,
                        fmt,
                        r.pixels,
                    ) {
                        Ok((src, fp)) => {
                            touched[i] = true;
                            staged.push((i, r.x as u32, r.y as u32, src, fp));
                            uploaded += r.pixels.len() as u64;
                        }
                        Err(e) => upload_err = Some(e),
                    }
                }
            });
            if let Some(e) = upload_err {
                return Err(e);
            }
            if !staged.is_empty() {
                let to_copy: SmallVec<
                    [(
                        &ID3D12Resource,
                        D3D12_RESOURCE_STATES,
                        D3D12_RESOURCE_STATES,
                    ); 8],
                > = touched
                    .iter()
                    .enumerate()
                    .filter(|&(_, &t)| t)
                    .map(|(i, _)| {
                        (
                            &self.atlas_pages[i].tex.resource,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )
                    })
                    .collect();
                transition_resources(&cmd, &to_copy);
                for (i, x, y, src, fp) in staged {
                    copy_upload_to_texture(&cmd, &self.atlas_pages[i].tex.resource, x, y, &src, fp);
                }
                let to_srv: SmallVec<
                    [(
                        &ID3D12Resource,
                        D3D12_RESOURCE_STATES,
                        D3D12_RESOURCE_STATES,
                    ); 8],
                > = touched
                    .iter()
                    .enumerate()
                    .filter(|&(_, &t)| t)
                    .map(|(i, _)| {
                        (
                            &self.atlas_pages[i].tex.resource,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        )
                    })
                    .collect();
                transition_resources(&cmd, &to_srv);
                #[cfg(test)]
                {
                    self.atlas_barrier_count += 2;
                }
            }
        }
        self.atlas_seq = atlas.current_seq();
        Ok(uploaded)
    }

    fn upload_canvases(
        &mut self,
        slot: usize,
        packet: &FramePacket<'_>,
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
        let cmd = self.ring.cmd_list.clone();
        let pending_fence = self.ring.pending_submit_fence();
        let completed_fence = self.ring.completed_fence();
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
                buf.upload_bytes(
                    &self.ctx.device,
                    &self.tracker,
                    &mut self.descriptors,
                    &cmd,
                    &mut frame_slot.upload,
                    &mut frame_slot.retired,
                    pending_fence,
                    completed_fence,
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
                buf.upload_bytes(
                    &self.ctx.device,
                    &self.tracker,
                    &mut self.descriptors,
                    &cmd,
                    &mut frame_slot.upload,
                    &mut frame_slot.retired,
                    pending_fence,
                    completed_fence,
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
            self.scene_bufs.canvas_metas.upload_bytes(
                &self.ctx.device,
                &self.tracker,
                &mut self.descriptors,
                &cmd,
                &mut frame_slot.upload,
                &mut frame_slot.retired,
                pending_fence,
                completed_fence,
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
            self.scene_bufs.canvas_glows.upload_bytes(
                &self.ctx.device,
                &self.tracker,
                &mut self.descriptors,
                &cmd,
                &mut frame_slot.upload,
                &mut frame_slot.retired,
                pending_fence,
                completed_fence,
                glow_bytes,
            )?;
            self.canvas_glow_uploads += 1;
        }
        self.canvas_upload.record(
            packet.canvases,
            &self.plan.canvas_order,
            packet.canvas_glows,
        );
        #[cfg(test)]
        {
            self.canvas_upload_count += 1;
        }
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
        let tex = create_committed_texture2d(
            &self.ctx.device,
            &self.tracker,
            (IMAGE_ATLAS_PAGE_SIZE, IMAGE_ATLAS_PAGE_SIZE),
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
        )?;
        let srv_slot = self.descriptors.alloc_persistent_srv(completed_fence)?;
        self.descriptors.write_tex2d_srv(
            &self.ctx.device,
            srv_slot,
            &tex.resource,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        );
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
            srv_slot,
            allocator,
            state: D3D12_RESOURCE_STATE_COPY_DEST,
        });
        Ok((
            page_idx,
            alloc.id,
            alloc.rectangle.min.x as u32,
            alloc.rectangle.min.y as u32,
        ))
    }

    fn resolve_tex_srv(&self, source: TexSource) -> Option<u32> {
        match source {
            TexSource::Atlas(p) => Some(
                self.atlas_pages
                    .get(p as usize)
                    .map_or(self.fallback_tex.1, |x| x.srv_slot),
            ),
            TexSource::Image(i) => self.image_keys.get(i as usize).and_then(|k| {
                k.and_then(|k| {
                    self.image_cache.get(&k).map(|entry| match entry.storage {
                        ImageStorage::Atlas { page, .. } => self.image_atlas_pages[page].srv_slot,
                        ImageStorage::Dedicated { srv_slot, .. } => srv_slot,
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

    fn upload_images(&mut self, slot: usize, packet: &FramePacket<'_>) -> Result<(), RenderError> {
        self.image_keys.clear();
        if packet.images.is_empty()
            && self.image_cache.is_empty()
            && self.retired_image_allocs.is_empty()
        {
            return Ok(());
        }
        let cmd = self.ring.cmd_list.clone();
        let pending_fence = self.ring.pending_submit_fence();
        let completed_fence = self.ring.completed_fence();
        let frame_seq = self.frame_seq;
        self.recycle_retired_image_allocs(completed_fence);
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
                let (src, fp) = frame_slot.upload.alloc_tex_upload(
                    &self.ctx.device,
                    &self.tracker,
                    &mut frame_slot.retired,
                    w + 2,
                    h + 2,
                    4,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    &padded,
                )?;
                let page = &mut self.image_atlas_pages[page_idx];
                if page.state != D3D12_RESOURCE_STATE_COPY_DEST {
                    transition_resource(
                        &cmd,
                        &page.tex.resource,
                        page.state,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    );
                    page.state = D3D12_RESOURCE_STATE_COPY_DEST;
                }
                copy_upload_to_texture(&cmd, &page.tex.resource, dst_x, dst_y, &src, fp);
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
                let tex = create_committed_texture2d(
                    &self.ctx.device,
                    &self.tracker,
                    (w, h),
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                )?;
                let srv = self.descriptors.alloc_persistent_srv(completed_fence)?;
                self.descriptors.write_tex2d_srv(
                    &self.ctx.device,
                    srv,
                    &tex.resource,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                );
                let frame_slot = &mut self.ring.slots[slot];
                let (src, fp) = frame_slot.upload.alloc_tex_upload(
                    &self.ctx.device,
                    &self.tracker,
                    &mut frame_slot.retired,
                    w,
                    h,
                    4,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                    &img.pixels[..need],
                )?;
                copy_upload_to_texture(&cmd, &tex.resource, 0, 0, &src, fp);
                transition_resource(
                    &cmd,
                    &tex.resource,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                );
                self.image_cache.insert(
                    key,
                    ImageGpuEntry {
                        storage: ImageStorage::Dedicated { tex, srv_slot: srv },
                        last_used_frame: frame_seq,
                    },
                );
            }
            self.image_keys.push(Some(key));
        }
        for page in &mut self.image_atlas_pages {
            if page.state == D3D12_RESOURCE_STATE_COPY_DEST {
                transition_resource(
                    &cmd,
                    &page.tex.resource,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                );
                page.state = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
            }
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
                    ImageStorage::Dedicated { tex, srv_slot } => {
                        self.ring.slots[slot].retired.push(tex);
                        self.descriptors
                            .defer_free_persistent_srv(srv_slot, pending_fence);
                    }
                }
            }
        }
        Ok(())
    }

    fn create_aux_tex(
        &mut self,
        w: u32,
        h: u32,
        completed_fence: u64,
        clear_rgba: Option<[f32; 4]>,
    ) -> Result<AuxTexture, RenderError> {
        let tex = create_committed_texture2d(
            &self.ctx.device,
            &self.tracker,
            (w, h),
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            clear_rgba,
        )?;
        let rtv_slot = self.descriptors.alloc_rtv()?;
        let srv_slot = self.descriptors.alloc_persistent_srv(completed_fence)?;
        self.descriptors.write_rtv(
            &self.ctx.device,
            rtv_slot,
            &tex.resource,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        );
        self.descriptors.write_tex2d_srv(
            &self.ctx.device,
            srv_slot,
            &tex.resource,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        );
        Ok(AuxTexture {
            tex,
            rtv_slot,
            srv_slot,
        })
    }

    fn ensure_scene_target(&mut self, slot: usize, tw: u32, th: u32) -> Result<bool, RenderError> {
        let (tw, th) = (tw.clamp(1, MAX_SURFACE_DIM), th.clamp(1, MAX_SURFACE_DIM));
        let cur_cap = self.scene_target.as_ref().map_or((0, 0), |t| t.cap);
        if tw <= cur_cap.0 && th <= cur_cap.1 {
            return Ok(false);
        }
        let next_cap = quantize_surface_capacity((tw, th), cur_cap, MAX_SURFACE_DIM);
        let pending_fence = self.ring.pending_submit_fence();
        let completed_fence = self.ring.completed_fence();
        if let Some(old) = self.scene_target.take() {
            self.ring.slots[slot].retired.push(old.aux.tex);
            self.descriptors.free_rtv(old.aux.rtv_slot);
            self.descriptors
                .defer_free_persistent_srv(old.aux.srv_slot, pending_fence);
        }
        let aux = self.create_aux_tex(next_cap.0, next_cap.1, completed_fence, None)?;
        self.scene_target = Some(SceneTarget { cap: next_cap, aux });
        self.aux_alloc_gen += 1;
        Ok(true)
    }

    fn ensure_aux_targets(
        &mut self,
        slot: usize,
        tw: u32,
        th: u32,
        has_bd: bool,
        batches: &[RenderBatch],
    ) -> Result<(), RenderError> {
        let (tw, th) = (tw.clamp(1, MAX_SURFACE_DIM), th.clamp(1, MAX_SURFACE_DIM));
        let pending_fence = self.ring.pending_submit_fence();
        let completed_fence = self.ring.completed_fence();
        if has_bd {
            let cur_cap = self.backdrop.as_ref().map_or((0, 0), |t| t.cap);
            let (cw, ch) = quantize_aux_capacity_clamped((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                if let Some(old) = self.backdrop.take() {
                    for t in old.targets {
                        self.ring.slots[slot].retired.push(t.tex);
                        self.descriptors.free_rtv(t.rtv_slot);
                        self.descriptors
                            .defer_free_persistent_srv(t.srv_slot, pending_fence);
                    }
                }
                for old in self.bd_blur_cache.drain(..) {
                    self.ring.slots[slot].retired.push(old.tex);
                    self.descriptors
                        .defer_free_persistent_srv(old.srv_slot, pending_fence);
                }
                let mut targets = Vec::with_capacity(3);
                for (w, h) in [
                    (cw, ch),
                    ((cw / 2).max(1), (ch / 2).max(1)),
                    ((cw / 4).max(1), (ch / 4).max(1)),
                ] {
                    targets.push(self.create_aux_tex(w, h, completed_fence, None)?);
                }
                let mut iter = targets.into_iter();
                let targets = [
                    iter.next().expect("bd0"),
                    iter.next().expect("bd1"),
                    iter.next().expect("bd2"),
                ];
                self.backdrop = Some(BackdropTargets {
                    cap: (cw, ch),
                    targets,
                });
                self.aux_alloc_gen += 1;
            }
        }
        let mut md = 0usize;
        batches.iter().fold(0usize, |d, b| {
            let n = match b {
                RenderBatch::PushLayer { .. } => d + 1,
                RenderBatch::PopLayer => d.saturating_sub(1),
                _ => d,
            };
            md = md.max(n);
            n
        });
        if md > 0 {
            let cur_cap = (self.layers.0, self.layers.1);
            let (cw, ch) = quantize_aux_capacity_clamped((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                let (_, _, old_layers) = std::mem::replace(&mut self.layers, (cw, ch, Vec::new()));
                for l in old_layers {
                    self.ring.slots[slot].retired.push(l.tex);
                    self.descriptors.free_rtv(l.rtv_slot);
                    self.descriptors
                        .defer_free_persistent_srv(l.srv_slot, pending_fence);
                }
            }
            while self.layers.2.len() < md {
                let aux = self.create_aux_tex(cw, ch, completed_fence, Some([0.0; 4]))?;
                self.layers.2.push(aux);
                self.aux_alloc_gen += 1;
            }
        }
        Ok(())
    }

    fn upload_transient_slice_srv(
        &mut self,
        slot: usize,
        stride: u32,
        count: u32,
        raw: &[u8],
    ) -> Result<u32, RenderError> {
        let frame_slot = &mut self.ring.slots[slot];
        let stride_u64 = u64::from(stride.max(1));
        let (res, off) = frame_slot.upload.write_bytes(
            &self.ctx.device,
            &self.tracker,
            &mut frame_slot.retired,
            stride_u64,
            raw,
        )?;
        let srv = self.descriptors.alloc_transient_srv(slot)?;
        self.descriptors.write_structured_srv(
            &self.ctx.device,
            srv,
            &res,
            off / stride_u64,
            count,
            stride,
        );
        Ok(srv)
    }

    fn render_impl(
        &mut self,
        packet: &FramePacket<'_>,
        atlas: &dyn AtlasSource,
        motion_only: bool,
    ) -> Result<RenderStats, RenderError> {
        let t0 = Instant::now();
        let req_damage = std::mem::replace(&mut self.pending_damage, RenderDamage::Full);
        let (target_res, target_rtv, target_cap, active_vp, bb_idx, is_swapchain) =
            match self.presenter.as_mut() {
                Some(pres) => match pres.acquire(&self.descriptors) {
                    PresentAcquire::Ready(frame) => {
                        let active = pres.active_dimensions();
                        (
                            frame.resource,
                            frame.rtv,
                            frame.cap,
                            active,
                            frame.back_buffer_index,
                            true,
                        )
                    }
                    PresentAcquire::Skip => {
                        let active = pres.active_dimensions();
                        let skip_vp = (
                            packet.viewport_px[0]
                                .clamp(1, MAX_SURFACE_DIM)
                                .min(active.0),
                            packet.viewport_px[1]
                                .clamp(1, MAX_SURFACE_DIM)
                                .min(active.1),
                        );
                        let expanded_skip = expand_damage_over_backdrops(
                            req_damage,
                            packet.backdrop_blurs,
                            packet,
                            skip_vp,
                        );
                        self.damage_tracker.record_frame_damage(expanded_skip);
                        return Ok(RenderStats {
                            backend_name: self.ctx.backend_label,
                            skipped: true,
                            ..Default::default()
                        });
                    }
                    #[cfg(test)]
                    PresentAcquire::DeviceLost(msg) => {
                        evict_shared_context(&self.ctx);
                        return Err(RenderError::Surface(msg.into()));
                    }
                },
                None => {
                    let (w, h) = (
                        packet.viewport_px[0].clamp(1, MAX_SURFACE_DIM),
                        packet.viewport_px[1].clamp(1, MAX_SURFACE_DIM),
                    );
                    if let Some(off) = self.offscreen.as_ref()
                        && (w > off.cap.0 || h > off.cap.1)
                    {
                        self.ring
                            .drain(&mut self.descriptors, self.ctx.timestamp_freq);
                        let old = self.offscreen.take().expect("offscreen");
                        self.descriptors.free_rtv(old.rtv_slot);
                        self.offscreen = Some(make_offscreen(
                            &self.ctx.device,
                            &self.tracker,
                            &mut self.descriptors,
                            w,
                            h,
                            w,
                            h,
                        )?);
                        self.damage_tracker.invalidate_all();
                    } else if let Some(off) = self.offscreen.as_mut()
                        && off.active != (w, h)
                    {
                        off.active = (w, h);
                        self.damage_tracker.invalidate_all();
                    }
                    let off = self
                        .offscreen
                        .as_ref()
                        .ok_or_else(|| surface_err("missing headless offscreen target"))?;
                    (
                        off.tex.resource.clone(),
                        self.descriptors.rtv_cpu(off.rtv_slot),
                        off.cap,
                        off.active,
                        0,
                        false,
                    )
                }
            };
        let use_resolve = is_swapchain && self.supports_translucent_surface();
        let can_reuse =
            motion_only && self.plan_dl_gen == packet.generation && packet.generation != 0;
        if !can_reuse {
            self.plan.rebuild(packet);
            self.batch_rebuilds += 1;
        }
        self.ensure_frame_psos(packet, use_resolve)?;
        let root_vp = (
            packet.viewport_px[0]
                .clamp(1, MAX_SURFACE_DIM)
                .min(active_vp.0)
                .min(target_cap.0),
            packet.viewport_px[1]
                .clamp(1, MAX_SURFACE_DIM)
                .min(active_vp.1)
                .min(target_cap.1),
        );
        let expanded_req =
            expand_damage_over_backdrops(req_damage, packet.backdrop_blurs, packet, root_vp);
        self.damage_tracker.record_frame_damage(expanded_req);
        let render_dmg = self.damage_tracker.render_rect_for(bb_idx, root_vp);
        let mut scissor_rect = match expand_damage_over_backdrops(
            render_dmg,
            packet.backdrop_blurs,
            packet,
            root_vp,
        ) {
            RenderDamage::Empty => {
                return Ok(RenderStats {
                    backend_name: self.ctx.backend_label,
                    ..Default::default()
                });
            }
            RenderDamage::Full => None,
            RenderDamage::Partial(rx) => Some(rx),
        };
        let supports_dirty = self
            .presenter
            .as_ref()
            .is_none_or(|p| p.supports_dirty_rect_present());
        if !supports_dirty {
            scissor_rect = None;
        }
        let mut scene_needs_draw = true;
        let mut scene_scissor = scissor_rect;
        if use_resolve {
            let scene_dmg = expand_damage_over_backdrops(
                self.damage_tracker.scene_rect_for(root_vp),
                packet.backdrop_blurs,
                packet,
                root_vp,
            );
            match scene_dmg {
                RenderDamage::Empty => {
                    scene_needs_draw = false;
                    scene_scissor = None;
                }
                RenderDamage::Full => {
                    scene_scissor = None;
                }
                RenderDamage::Partial(rx) => {
                    scene_scissor = if supports_dirty { Some(rx) } else { None };
                }
            }
        }

        self.frame_seq += 1;
        let slot = self
            .ring
            .begin_frame(&mut self.descriptors, self.ctx.timestamp_freq)?;
        self.descriptors.reset_transient_srv(slot);
        let cmd = self.ring.cmd_list.clone();

        if !self.fallback_initialized {
            let frame_slot = &mut self.ring.slots[slot];
            let (src, fp) = frame_slot.upload.alloc_tex_upload(
                &self.ctx.device,
                &self.tracker,
                &mut frame_slot.retired,
                1,
                1,
                4,
                fallback_rgba8_format(),
                &[0u8; 4],
            )?;
            copy_upload_to_texture(&cmd, &self.fallback_tex.0.resource, 0, 0, &src, fp);
            transition_resource(
                &cmd,
                &self.fallback_tex.0.resource,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            );
            self.fallback_initialized = true;
        }

        let upload_bytes = if motion_only {
            0
        } else {
            self.sync_atlas(slot, atlas)?
        };

        let motion_fallback = [GpuMotionSlot::IDENTITY];
        let motion_slice = if packet.motion_slots.is_empty() {
            &motion_fallback[..]
        } else {
            packet.motion_slots
        };
        let motions_srv = self.upload_transient_slice_srv(
            slot,
            size_of::<GpuMotionSlot>() as u32,
            motion_slice.len() as u32,
            bytemuck::cast_slice(motion_slice),
        )?;

        if !(can_reuse && self.uploaded_gen == packet.generation && packet.generation != 0) {
            self.upload_images(slot, packet)?;
            if !self.image_keys.is_empty() {
                self.remap_plan_image_atlas_uvs();
            }
            let pending_fence = self.ring.pending_submit_fence();
            let completed_fence = self.ring.completed_fence();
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
                self.scene_bufs.upload_scene_batch(
                    &self.ctx.device,
                    &self.tracker,
                    &mut self.descriptors,
                    &cmd,
                    frame_slot,
                    (pending_fence, completed_fence),
                    SceneUploadSlices {
                        clips: clip_bytes,
                        quads: quad_bytes,
                        tex_quads: tq_bytes,
                        brand_loaders: bytemuck::cast_slice(packet.brand_loaders),
                    },
                )?;
            }
            self.upload_canvases(slot, packet)?;
            self.plan_dl_gen = packet.generation;
            self.uploaded_gen = packet.generation;
        } else {
            for idx in 0..self.image_keys.len() {
                if let Some(key) = self.image_keys[idx] {
                    self.touch_cached_image(key);
                }
            }
        }

        let mut max_bd_slots = 0usize;
        for b in &self.plan.batches {
            match b {
                RenderBatch::PushLayer { .. } => max_bd_slots += 1,
                RenderBatch::BackdropBlur(_) => max_bd_slots += 3,
                _ => {}
            }
        }
        let (bd_srv, bd_ptr) = if max_bd_slots > 0 {
            let frame_slot = &mut self.ring.slots[slot];
            let (res, first, ptr) = frame_slot.upload.reserve_structured::<BackdropUniform>(
                &self.ctx.device,
                &self.tracker,
                &mut frame_slot.retired,
                max_bd_slots,
            )?;
            let srv = self.descriptors.alloc_transient_srv(slot)?;
            self.descriptors.write_structured_srv(
                &self.ctx.device,
                srv,
                &res,
                first,
                max_bd_slots as u32,
                size_of::<BackdropUniform>() as u32,
            );
            (srv, ptr)
        } else {
            (0, std::ptr::null_mut())
        };
        let mut bd_cursor = 0u32;

        let plan_batches = std::mem::take(&mut self.plan.batches);
        let draw_res = (|| -> Result<usize, RenderError> {
            self.ensure_aux_targets(
                slot,
                root_vp.0,
                root_vp.1,
                has_visible_backdrops(packet),
                &plan_batches,
            )?;
            let mut resolve_srv = 0u32;
            let (scene_res, scene_rtv, scene_cap) = if use_resolve {
                if self.ensure_scene_target(slot, root_vp.0, root_vp.1)? {
                    scene_needs_draw = true;
                    scene_scissor = None;
                    scissor_rect = None;
                }
                let st = self.scene_target.as_ref().expect("scene target");
                resolve_srv = st.aux.srv_slot;
                (
                    st.aux.tex.resource.clone(),
                    self.descriptors.rtv_cpu(st.aux.rtv_slot),
                    st.cap,
                )
            } else {
                (target_res.clone(), target_rtv, target_cap)
            };

            if use_resolve {
                if scene_needs_draw {
                    transition_resource(
                        &cmd,
                        &scene_res,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                    );
                }
            } else if is_swapchain {
                transition_resource(
                    &cmd,
                    &target_res,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                );
            }

            unsafe {
                cmd.SetDescriptorHeaps(&[Some(self.descriptors.srv_heap().clone())]);
                cmd.SetGraphicsRootSignature(&self.ctx.root_sig);
                cmd.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            }

            let (vp_w, vp_h) = (root_vp.0 as f32, root_vp.1 as f32);
            let base_rc = RootConstants {
                viewport: [vp_w, vp_h],
                inv_viewport: [1.0 / vp_w, 1.0 / vp_h],
                clips_idx: self.scene_bufs.clips.srv_slot.expect("clips srv"),
                motions_idx: motions_srv,
                data_idx: 0,
                tex_idx: 0,
                extra_idx: 0,
                base_instance: 0,
                pad0: 0,
                pad1: 0,
            };
            set_root_constants(&cmd, &base_rc);

            let clear_premul = packet.clear_color_linear;
            let clear_bits = clear_premul.map(f32::to_bits);
            let layer_vp = (
                root_vp.0.min(self.layers.0.max(1)),
                root_vp.1.min(self.layers.1.max(1)),
            );
            let (mut lstack, mut cleared, mut cur, mut merged_tex_draws) =
                (Vec::<(usize, f32)>::new(), false, 0usize, 0usize);
            let mut bd_cache: Option<BackdropSnapshotState> = None;

            if scissor_rect.is_some() {
                self.partial_scissor_frames += 1;
            } else {
                self.full_render_frames += 1;
            }

            let bind_root = |cmd: &ID3D12GraphicsCommandList, cl: &mut bool| {
                bind_render_target(cmd, scene_rtv, root_vp, scene_scissor);
                if !*cl {
                    *cl = true;
                    if let Some([dx, dy, dw, dh]) = scene_scissor {
                        let rect = RECT {
                            left: dx as i32,
                            top: dy as i32,
                            right: (dx + dw) as i32,
                            bottom: (dy + dh) as i32,
                        };
                        unsafe {
                            cmd.ClearRenderTargetView(scene_rtv, &clear_premul, Some(&[rect]));
                        }
                    } else {
                        unsafe {
                            cmd.ClearRenderTargetView(scene_rtv, &clear_premul, None);
                        }
                    }
                }
            };

            if scene_needs_draw {
                while cur < plan_batches.len() {
                    match plan_batches[cur] {
                        RenderBatch::PushLayer {
                            opacity, motion_id, ..
                        } => {
                            bd_cache = None;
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
                                        RenderBatch::PushLayer { .. } => depth += 1,
                                        RenderBatch::PopLayer => depth -= 1,
                                        _ => {}
                                    }
                                    cur += 1;
                                }
                                continue;
                            }
                            let lslot = lstack.len();
                            let layer = &self.layers.2[lslot];
                            transition_resource(
                                &cmd,
                                &layer.tex.resource,
                                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                D3D12_RESOURCE_STATE_RENDER_TARGET,
                            );
                            let rtv = self.descriptors.rtv_cpu(layer.rtv_slot);
                            unsafe {
                                cmd.ClearRenderTargetView(rtv, &[0.0; 4], None);
                            }
                            lstack.push((lslot, op));
                            cur += 1;
                        }
                        RenderBatch::PopLayer => {
                            bd_cache = None;
                            if let Some((lslot, op)) = lstack.pop() {
                                let layer = &self.layers.2[lslot];
                                transition_resource(
                                    &cmd,
                                    &layer.tex.resource,
                                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                );
                                let (uv_scale, uv_min, uv_max) =
                                    uv_subregion_params(layer_vp, (self.layers.0, self.layers.1));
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
                                let u_idx = bd_cursor;
                                bd_cursor += 1;
                                unsafe {
                                    std::ptr::write(bd_ptr.add(u_idx as usize), u);
                                }
                                if let Some(&(parent_slot, _)) = lstack.last() {
                                    let parent_rtv = self
                                        .descriptors
                                        .rtv_cpu(self.layers.2[parent_slot].rtv_slot);
                                    bind_render_target(&cmd, parent_rtv, layer_vp, None);
                                } else {
                                    bind_root(&cmd, &mut cleared);
                                }
                                let pso = self.ctx.psos.try_get(P_LAYER).expect("layer pso");
                                unsafe {
                                    cmd.SetPipelineState(pso);
                                    cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
                                    cmd.SetGraphicsRoot32BitConstant(0, layer.srv_slot, 7);
                                    cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
                                    cmd.DrawInstanced(3, 1, 0, 0);
                                }
                            }
                            cur += 1;
                        }
                        RenderBatch::BackdropBlur(idx) => {
                            if !cleared {
                                bind_root(&cmd, &mut cleared);
                            }
                            if let Some(bd) = packet.backdrop_blurs.get(idx as usize) {
                                let target_slot = lstack.last().map(|&(i, _)| i);
                                let dst_vp = if target_slot.is_some() {
                                    layer_vp
                                } else {
                                    root_vp
                                };
                                self.record_backdrop(
                                    slot,
                                    &cmd,
                                    &scene_res,
                                    scene_rtv,
                                    scene_cap,
                                    root_vp,
                                    target_slot,
                                    lstack.len(),
                                    dst_vp,
                                    scene_scissor,
                                    &plan_batches,
                                    cur,
                                    clear_bits,
                                    bd,
                                    packet,
                                    bd_srv,
                                    bd_ptr,
                                    &mut bd_cursor,
                                    &mut bd_cache,
                                )?;
                            }
                            cur += 1;
                        }
                        first => {
                            bd_cache = None;
                            if let Some(&(lslot, _)) = lstack.last() {
                                let rtv = self.descriptors.rtv_cpu(self.layers.2[lslot].rtv_slot);
                                bind_render_target(&cmd, rtv, layer_vp, None);
                            } else {
                                bind_root(&cmd, &mut cleared);
                            }
                            let mut next = Some(first);
                            while let Some(draw) = next.and_then(as_draw_batch) {
                                match draw {
                                    DrawBatch::TexQuads {
                                        start,
                                        mut count,
                                        source,
                                    } => {
                                        let t_srv = self.resolve_tex_srv(source);
                                        cur += 1;
                                        while let Some(DrawBatch::TexQuads {
                                            start: nstart,
                                            count: ncount,
                                            source: nsrc,
                                        }) =
                                            plan_batches.get(cur).copied().and_then(as_draw_batch)
                                        {
                                            if nstart == start + count
                                                && t_srv.is_some()
                                                && self.resolve_tex_srv(nsrc) == t_srv
                                            {
                                                count += ncount;
                                                merged_tex_draws += 1;
                                                cur += 1;
                                            } else {
                                                break;
                                            }
                                        }
                                        if let Some(srv) = t_srv {
                                            self.record_tex_quads(&cmd, start, count, srv);
                                        }
                                    }
                                    DrawBatch::NonTex(non_tex) => {
                                        self.record_non_tex_batch(&cmd, non_tex);
                                        cur += 1;
                                    }
                                }
                                next = plan_batches.get(cur).copied();
                            }
                        }
                    }
                }
                while let Some((lslot, op)) = lstack.pop() {
                    let layer = &self.layers.2[lslot];
                    transition_resource(
                        &cmd,
                        &layer.tex.resource,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    );
                    let (uv_scale, uv_min, uv_max) =
                        uv_subregion_params(layer_vp, (self.layers.0, self.layers.1));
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
                    let u_idx = bd_cursor;
                    bd_cursor += 1;
                    unsafe {
                        std::ptr::write(bd_ptr.add(u_idx as usize), u);
                    }
                    if let Some(&(parent_slot, _)) = lstack.last() {
                        let parent_rtv = self
                            .descriptors
                            .rtv_cpu(self.layers.2[parent_slot].rtv_slot);
                        bind_render_target(&cmd, parent_rtv, layer_vp, None);
                    } else {
                        bind_root(&cmd, &mut cleared);
                    }
                    let pso = self.ctx.psos.try_get(P_LAYER).expect("layer pso");
                    unsafe {
                        cmd.SetPipelineState(pso);
                        cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
                        cmd.SetGraphicsRoot32BitConstant(0, layer.srv_slot, 7);
                        cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
                        cmd.DrawInstanced(3, 1, 0, 0);
                    }
                }
                if !cleared {
                    bind_root(&cmd, &mut cleared);
                }
            }

            if use_resolve {
                if scene_needs_draw {
                    transition_resource(
                        &cmd,
                        &scene_res,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    );
                }
                transition_resource(
                    &cmd,
                    &target_res,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                );
                bind_render_target(&cmd, target_rtv, root_vp, scissor_rect);
                let pso = self
                    .ctx
                    .psos
                    .try_get(P_SRGB_PREMUL_RESOLVE)
                    .expect("srgb premul resolve pso");
                unsafe {
                    cmd.SetPipelineState(pso);
                    cmd.SetGraphicsRoot32BitConstant(0, resolve_srv, 7);
                    cmd.DrawInstanced(3, 1, 0, 0);
                }
                transition_resource(
                    &cmd,
                    &target_res,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                );
            } else if is_swapchain {
                transition_resource(
                    &cmd,
                    &target_res,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                );
            }
            Ok(merged_tex_draws)
        })();
        self.plan.batches = plan_batches;
        let merged_tex_draws = draw_res?;

        if let Err(e) = self.ring.end_and_submit(&self.ctx.queue) {
            evict_on_removed(
                &self.ctx,
                unsafe { self.ctx.device.GetDeviceRemovedReason() }.is_err(),
            );
            return Err(e);
        }

        if let Some(pres) = self.presenter.as_mut() {
            let present_dirty = if pres.supports_dirty_rect_present() {
                match expand_damage_over_backdrops(
                    self.damage_tracker.present_rect_for(root_vp),
                    packet.backdrop_blurs,
                    packet,
                    root_vp,
                ) {
                    RenderDamage::Partial(r) => Some(r),
                    RenderDamage::Full | RenderDamage::Empty => None,
                }
            } else {
                None
            };
            let presented = match pres.present(present_dirty) {
                Ok(p) => p,
                Err(e) => {
                    evict_on_removed(
                        &self.ctx,
                        unsafe { self.ctx.device.GetDeviceRemovedReason() }.is_err(),
                    );
                    return Err(e);
                }
            };
            if !presented {
                return Ok(RenderStats {
                    backend_name: self.ctx.backend_label,
                    skipped: true,
                    ..Default::default()
                });
            }
        }
        self.damage_tracker.mark_rendered(bb_idx);
        self.damage_tracker.mark_presented();
        self.fence += 1;
        self.canvas_batches_coalesced += self.plan.canvas_batches_coalesced;
        let mut stats = self.plan.stats(
            self.standalone_canvas_tris + self.micro_canvas_tris,
            upload_bytes,
            t0.elapsed().as_micros() as u64,
            self.ctx.backend_label,
        );
        stats.draw_calls = stats.draw_calls.saturating_sub(merged_tex_draws);
        Ok(stats)
    }

    fn ensure_frame_psos(
        &self,
        packet: &FramePacket<'_>,
        use_resolve: bool,
    ) -> Result<(), RenderError> {
        let mut mask = (1u16 << P_QUAD) | (1u16 << P_TEX);
        if use_resolve {
            mask |= 1u16 << P_SRGB_PREMUL_RESOLVE;
        }
        if has_visible_backdrops(packet) {
            mask |= (1u16 << P_KAWASE_DOWN) | (1u16 << P_BD_COMP);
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
        if self
            .plan
            .batches
            .iter()
            .any(|b| matches!(b, RenderBatch::PushLayer { .. } | RenderBatch::PopLayer))
        {
            mask |= 1u16 << P_LAYER;
        }
        for idx in 0..PSO_COUNT {
            if (mask & (1u16 << idx)) != 0 {
                let _ = self.ctx.psos.try_get(idx)?;
            }
        }
        Ok(())
    }

    fn reuse_or_create_bd_cache_tex(
        &mut self,
        slot: usize,
        prev: Option<CachedBackdropTex>,
        cap: (u32, u32),
    ) -> Result<(TrackedResource, u32), RenderError> {
        let pending_fence = self.ring.pending_submit_fence();
        let completed_fence = self.ring.completed_fence();
        if let Some(old) = prev {
            if old.cap == cap {
                return Ok((old.tex, old.srv_slot));
            }
            self.ring.slots[slot].retired.push(old.tex);
            self.descriptors
                .defer_free_persistent_srv(old.srv_slot, pending_fence);
        }
        let tex = create_committed_texture2d(
            &self.ctx.device,
            &self.tracker,
            cap,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            None,
        )?;
        let srv_slot = self.descriptors.alloc_persistent_srv(completed_fence)?;
        self.descriptors.write_tex2d_srv(
            &self.ctx.device,
            srv_slot,
            &tex.resource,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        );
        Ok((tex, srv_slot))
    }

    fn record_backdrop(
        &mut self,
        slot: usize,
        cmd: &ID3D12GraphicsCommandList,
        root_res: &ID3D12Resource,
        root_rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
        root_cap: (u32, u32),
        root_vp: (u32, u32),
        target_slot: Option<usize>,
        target_depth: usize,
        dst_vp: (u32, u32),
        dst_scissor: Option<[u32; 4]>,
        plan_batches: &[RenderBatch],
        cur: usize,
        clear_bits: [u32; 4],
        bd: &BackdropBlurItem,
        packet: &FramePacket<'_>,
        bd_srv: u32,
        bd_ptr: *mut BackdropUniform,
        bd_cursor: &mut u32,
        cache: &mut Option<BackdropSnapshotState>,
    ) -> Result<(), RenderError> {
        if !backdrop_is_visible(bd, packet) {
            return Ok(());
        }
        let blur_px = nn_f32(bd.blur_px);
        let blur_pad = (blur_px * 2.5).ceil().max(16.0);
        let (c0, at_w, at_h) = {
            let b = self.backdrop.as_ref().expect("backdrop target");
            ((b.cap.0.max(1), b.cap.1.max(1)), root_cap.0, root_cap.1)
        };
        let c1 = ((c0.0 / 2).max(1), (c0.1 / 2).max(1));
        let c2 = ((c0.0 / 4).max(1), (c0.1 / 4).max(1));
        let a0 = (
            root_vp.0.min(at_w).min(c0.0).max(1),
            root_vp.1.min(at_h).min(c0.1).max(1),
        );
        let a1 = ((a0.0 / 2).max(1).min(c1.0), (a0.1 / 2).max(1).min(c1.1));
        let a2 = ((a0.0 / 4).max(1).min(c2.0), (a0.1 / 4).max(1).min(c2.1));
        let bd_world = backdrop_world_rect(bd, packet);
        let Some(mut copy_rect) = backdrop_pyramid_rects(bd_world, blur_pad, dst_scissor, a0)
        else {
            return Ok(());
        };
        let use_quarter = blur_px > 5.0;
        let mut k1_scissor = scale_scissor_down2(copy_rect, a1);
        let mut k2_scissor = scale_scissor_down2(k1_scissor, a2);
        let (final_idx, f_active, f_cap) = if use_quarter {
            (2usize, a2, c2)
        } else {
            (1usize, a1, c1)
        };
        let mut f_sub = if use_quarter { k2_scissor } else { k1_scissor };
        let bd_hash = if dst_scissor.is_none() && target_depth == 0 && bd.motion_id == 0 {
            compute_backdrop_region_hash(
                plan_batches,
                &self.plan.quads,
                &self.plan.tex_quads,
                packet,
                cur,
                copy_rect,
                root_vp,
                clear_bits,
                blur_px,
                self.aux_alloc_gen,
                self.atlas_seq,
                &self.image_keys,
            )
        } else {
            None
        };
        let hit_slot = bd_hash.and_then(|key| {
            self.bd_blur_cache.iter().position(|c| {
                c.key == key && c.cap == f_cap && c.active == f_active && c.sub == f_sub
            })
        });
        let src_srv = if let Some(hslot) = hit_slot {
            *cache = None;
            #[cfg(test)]
            {
                self.bd_blur_cache_hits += 1;
            }
            self.bd_blur_cache[hslot].srv_slot
        } else {
            let can_reuse_snap = bd.motion_id == 0
                && cache.as_ref().is_some_and(|st| {
                    st.target_depth == target_depth
                        && st.active_vp == a0
                        && rect_u32_covers(st.copy_rect, copy_rect)
                        && !st
                            .composited_rects
                            .iter()
                            .any(|&prev| rects_overlap_padded(prev, bd.rect, blur_pad))
                });
            let can_reuse_blur = can_reuse_snap
                && cache.as_ref().is_some_and(|st| {
                    st.blur_px.is_some_and(|prev_blur| {
                        (prev_blur - blur_px).abs() <= 1e-3 && (prev_blur > 5.0) == use_quarter
                    })
                });
            if !can_reuse_snap {
                if bd.motion_id == 0 && bd_hash.is_none() {
                    let mut seen: SmallVec<[[f32; 4]; 8]> = SmallVec::new();
                    seen.push(bd.rect);
                    for next_b in &plan_batches[cur + 1..] {
                        let RenderBatch::BackdropBlur(nidx) = *next_b else {
                            break;
                        };
                        let Some(nbd) = packet.backdrop_blurs.get(nidx as usize) else {
                            break;
                        };
                        if !backdrop_is_visible(nbd, packet) {
                            continue;
                        }
                        let nblur_px = nn_f32(nbd.blur_px);
                        let nblur_pad = (nblur_px * 2.5).ceil().max(16.0);
                        if nbd.motion_id != 0
                            || (blur_px - nblur_px).abs() > 1e-3
                            || use_quarter != (nblur_px > 5.0)
                            || seen
                                .iter()
                                .any(|&prev| rects_overlap_padded(prev, nbd.rect, nblur_pad))
                        {
                            break;
                        }
                        if let Some(ncopy) =
                            backdrop_pyramid_rects(nbd.rect, nblur_pad, dst_scissor, a0)
                        {
                            copy_rect = union_u32_rect(copy_rect, ncopy);
                            seen.push(nbd.rect);
                        }
                    }
                    k1_scissor = scale_scissor_down2(copy_rect, a1);
                    k2_scissor = scale_scissor_down2(k1_scissor, a2);
                    f_sub = if use_quarter { k2_scissor } else { k1_scissor };
                }
                let snap_res = &self.backdrop.as_ref().expect("backdrop").targets[0]
                    .tex
                    .resource;
                transition_resources(
                    cmd,
                    &[
                        (
                            root_res,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        ),
                        (
                            snap_res,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        ),
                    ],
                );
                copy_texture_region(
                    cmd,
                    snap_res,
                    copy_rect[0],
                    copy_rect[1],
                    root_res,
                    copy_rect[0],
                    copy_rect[1],
                    copy_rect[2],
                    copy_rect[3],
                );
                transition_resources(
                    cmd,
                    &[
                        (
                            snap_res,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        ),
                        (
                            root_res,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                        ),
                    ],
                );
                self.backdrop_copy_count += 1;
            }
            let off = (blur_px * 0.28).clamp(0.6, 3.5);
            if !can_reuse_blur {
                let mut run_k = |src_idx: usize,
                                 dst_idx: usize,
                                 src_active: (u32, u32),
                                 src_cap: (u32, u32),
                                 dst_active: (u32, u32),
                                 src_sub: [u32; 4],
                                 k_scissor: [u32; 4]| {
                    let (uv_scale, uv_min, uv_max) =
                        subrect_uv_params(src_active, src_cap, src_sub);
                    let u = BackdropUniform {
                        rect: [0.0; 4],
                        radii: [0.0; 4],
                        texel_offset: [off / src_cap.0 as f32, off / src_cap.1 as f32],
                        uv_scale,
                        uv_min,
                        uv_max,
                        clip_id: 0,
                        motion_id: 0,
                        pad0: 0,
                        pad1: 0,
                    };
                    let u_idx = *bd_cursor;
                    *bd_cursor += 1;
                    unsafe {
                        std::ptr::write(bd_ptr.add(u_idx as usize), u);
                    }
                    let bd_t = self.backdrop.as_ref().expect("backdrop");
                    let src_srv = bd_t.targets[src_idx].srv_slot;
                    let dst_tex = &bd_t.targets[dst_idx];
                    let dst_rtv = self.descriptors.rtv_cpu(dst_tex.rtv_slot);
                    transition_resource(
                        cmd,
                        &dst_tex.tex.resource,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                    );
                    bind_render_target(cmd, dst_rtv, dst_active, Some(k_scissor));
                    let pso = self.ctx.psos.try_get(P_KAWASE_DOWN).expect("kawase pso");
                    unsafe {
                        cmd.SetPipelineState(pso);
                        cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
                        cmd.SetGraphicsRoot32BitConstant(0, src_srv, 7);
                        cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
                        cmd.DrawInstanced(3, 1, 0, 0);
                    }
                    transition_resource(
                        cmd,
                        &dst_tex.tex.resource,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    );
                    self.kawase_pass_count += 1;
                };
                run_k(0, 1, a0, c0, a1, copy_rect, k1_scissor);
                if use_quarter {
                    run_k(1, 2, a1, c1, a2, k1_scissor, k2_scissor);
                }
            }
            if let Some(key) = bd_hash {
                let prev = if self.bd_blur_cache.len() >= BD_BLUR_CACHE_MAX {
                    Some(self.bd_blur_cache.remove(0))
                } else {
                    None
                };
                let (cache_tex, cache_srv) =
                    self.reuse_or_create_bd_cache_tex(slot, prev, f_cap)?;
                let src_res = &self.backdrop.as_ref().expect("backdrop").targets[final_idx]
                    .tex
                    .resource;
                transition_resources(
                    cmd,
                    &[
                        (
                            src_res,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        ),
                        (
                            &cache_tex.resource,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        ),
                    ],
                );
                copy_texture_region(
                    cmd,
                    &cache_tex.resource,
                    f_sub[0],
                    f_sub[1],
                    src_res,
                    f_sub[0],
                    f_sub[1],
                    f_sub[2],
                    f_sub[3],
                );
                transition_resources(
                    cmd,
                    &[
                        (
                            src_res,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        ),
                        (
                            &cache_tex.resource,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        ),
                    ],
                );
                self.bd_blur_cache.push(CachedBackdropTex {
                    tex: cache_tex,
                    srv_slot: cache_srv,
                    cap: f_cap,
                    active: f_active,
                    sub: f_sub,
                    key,
                });
            }
            if bd.motion_id != 0 {
                *cache = None;
            } else if can_reuse_snap {
                let st = cache.as_mut().expect("cached backdrop snapshot");
                if !can_reuse_blur {
                    st.copy_rect = copy_rect;
                    st.blur_px = Some(blur_px);
                }
                st.composited_rects.push(bd.rect);
            } else {
                let mut rects = SmallVec::new();
                rects.push(bd.rect);
                *cache = Some(BackdropSnapshotState {
                    target_depth,
                    active_vp: a0,
                    copy_rect,
                    blur_px: Some(blur_px),
                    composited_rects: rects,
                });
            }
            self.backdrop.as_ref().expect("backdrop").targets[final_idx].srv_slot
        };
        let (uv_scale, uv_min, uv_max) = subrect_uv_params(f_active, f_cap, f_sub);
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
        let u_idx = *bd_cursor;
        *bd_cursor += 1;
        unsafe {
            std::ptr::write(bd_ptr.add(u_idx as usize), u);
        }
        let dst_rtv = target_slot.map_or(root_rtv, |i| {
            self.descriptors.rtv_cpu(self.layers.2[i].rtv_slot)
        });
        bind_render_target(cmd, dst_rtv, dst_vp, dst_scissor);
        let pso = self.ctx.psos.try_get(P_BD_COMP).expect("bd_comp pso");
        unsafe {
            cmd.SetPipelineState(pso);
            cmd.SetGraphicsRoot32BitConstant(0, bd_srv, 6);
            cmd.SetGraphicsRoot32BitConstant(0, src_srv, 7);
            cmd.SetGraphicsRoot32BitConstant(0, u_idx, 8);
            cmd.DrawInstanced(6, 1, 0, 0);
        }
        Ok(())
    }

    fn record_tex_quads(
        &self,
        cmd: &ID3D12GraphicsCommandList,
        start: u32,
        count: u32,
        t_srv: u32,
    ) {
        let tq_srv = self.scene_bufs.tex_quads.srv_slot.expect("tex_quads srv");
        let pso = self.ctx.psos.try_get(P_TEX).expect("tex pso");
        unsafe {
            cmd.SetPipelineState(pso);
            cmd.SetGraphicsRoot32BitConstant(0, tq_srv, 6);
            cmd.SetGraphicsRoot32BitConstant(0, t_srv, 7);
            cmd.SetGraphicsRoot32BitConstant(0, start, 9);
            cmd.DrawInstanced(6, count, 0, 0);
        }
    }

    fn record_non_tex_batch(&self, cmd: &ID3D12GraphicsCommandList, batch: NonTexBatch) {
        match batch {
            NonTexBatch::Quads { start, count } => {
                let q_srv = self.scene_bufs.quads.srv_slot.expect("quads srv");
                let pso = self.ctx.psos.try_get(P_QUAD).expect("quad pso");
                unsafe {
                    cmd.SetPipelineState(pso);
                    cmd.SetGraphicsRoot32BitConstant(0, q_srv, 6);
                    cmd.SetGraphicsRoot32BitConstant(0, start, 9);
                    cmd.DrawInstanced(6, count, 0, 0);
                }
            }
            NonTexBatch::Canvas(idx) => {
                if let Some(&(fi, ic, bv)) = self.standalone_canvas_ranges.get(idx as usize)
                    && ic > 0
                {
                    let cm_srv = self
                        .scene_bufs
                        .canvas_metas
                        .srv_slot
                        .expect("canvas_metas srv");
                    let vbv = D3D12_VERTEX_BUFFER_VIEW {
                        BufferLocation: unsafe {
                            self.scene_bufs
                                .standalone_canvas_vb
                                .buf
                                .resource
                                .GetGPUVirtualAddress()
                        },
                        SizeInBytes: self.scene_bufs.standalone_canvas_vb.cap_bytes as u32,
                        StrideInBytes: size_of::<GpuCanvasVertex>() as u32,
                    };
                    let ibv = D3D12_INDEX_BUFFER_VIEW {
                        BufferLocation: unsafe {
                            self.scene_bufs
                                .standalone_canvas_ib
                                .buf
                                .resource
                                .GetGPUVirtualAddress()
                        },
                        SizeInBytes: self.scene_bufs.standalone_canvas_ib.cap_bytes as u32,
                        Format: DXGI_FORMAT_R32_UINT,
                    };
                    let pso = self.ctx.psos.try_get(P_CANVAS).expect("canvas pso");
                    unsafe {
                        cmd.SetPipelineState(pso);
                        cmd.SetGraphicsRoot32BitConstant(0, cm_srv, 6);
                        cmd.SetGraphicsRoot32BitConstant(0, idx, 9);
                        cmd.IASetVertexBuffers(0, Some(&[vbv]));
                        cmd.IASetIndexBuffer(Some(&ibv));
                        cmd.DrawIndexedInstanced(ic, 1, fi, bv, 0);
                    }
                }
            }
            NonTexBatch::CanvasBatch {
                order_start,
                order_count,
            } => {
                let start = order_start as usize;
                let end = start.saturating_add(order_count as usize);
                if order_count > 0
                    && let (Some(&(fi, _)), Some(&(last_fi, last_ic))) = (
                        self.micro_order_ranges.get(start),
                        self.micro_order_ranges.get(end - 1),
                    )
                {
                    let ic = last_fi.saturating_add(last_ic).saturating_sub(fi);
                    if ic > 0 {
                        let cm_srv = self
                            .scene_bufs
                            .canvas_metas
                            .srv_slot
                            .expect("canvas_metas srv");
                        let vbv = D3D12_VERTEX_BUFFER_VIEW {
                            BufferLocation: unsafe {
                                self.scene_bufs
                                    .micro_canvas_vb
                                    .buf
                                    .resource
                                    .GetGPUVirtualAddress()
                            },
                            SizeInBytes: self.scene_bufs.micro_canvas_vb.cap_bytes as u32,
                            StrideInBytes: size_of::<GpuCanvasVertex>() as u32,
                        };
                        let ibv = D3D12_INDEX_BUFFER_VIEW {
                            BufferLocation: unsafe {
                                self.scene_bufs
                                    .micro_canvas_ib
                                    .buf
                                    .resource
                                    .GetGPUVirtualAddress()
                            },
                            SizeInBytes: self.scene_bufs.micro_canvas_ib.cap_bytes as u32,
                            Format: DXGI_FORMAT_R32_UINT,
                        };
                        let pso = self.ctx.psos.try_get(P_CANVAS).expect("canvas pso");
                        unsafe {
                            cmd.SetPipelineState(pso);
                            cmd.SetGraphicsRoot32BitConstant(0, cm_srv, 6);
                            cmd.SetGraphicsRoot32BitConstant(0, 0, 9);
                            cmd.IASetVertexBuffers(0, Some(&[vbv]));
                            cmd.IASetIndexBuffer(Some(&ibv));
                            cmd.DrawIndexedInstanced(ic, 1, fi, 0, 0);
                        }
                    }
                }
            }
            NonTexBatch::CanvasGlows { start, count } => {
                let cg_srv = self
                    .scene_bufs
                    .canvas_glows
                    .srv_slot
                    .expect("canvas_glows srv");
                let pso = self
                    .ctx
                    .psos
                    .try_get(P_CANVAS_GLOW)
                    .expect("chart glow pso");
                unsafe {
                    cmd.SetPipelineState(pso);
                    cmd.SetGraphicsRoot32BitConstant(0, cg_srv, 6);
                    cmd.SetGraphicsRoot32BitConstant(0, start, 9);
                    cmd.DrawInstanced(6, count, 0, 0);
                }
            }
            NonTexBatch::BrandLoaders { start, count } => {
                let bl_srv = self
                    .scene_bufs
                    .brand_loaders
                    .srv_slot
                    .expect("brand_loaders srv");
                let pso = self
                    .ctx
                    .psos
                    .try_get(P_BRAND_LOADER)
                    .expect("brand loader pso");
                unsafe {
                    cmd.SetPipelineState(pso);
                    cmd.SetGraphicsRoot32BitConstant(0, bl_srv, 6);
                    cmd.SetGraphicsRoot32BitConstant(0, start, 9);
                    cmd.DrawInstanced(6, count, 0, 0);
                }
            }
        }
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
            self.ring
                .drain(&mut self.descriptors, self.ctx.timestamp_freq);
            (self.flush_first_reveal)();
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

    pub fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        if self.presenter.is_some() {
            return Err(RenderError::Readback(
                "surface backend does not support readback".into(),
            ));
        }
        let (res, aw, ah) = {
            let off = self
                .offscreen
                .as_ref()
                .ok_or_else(|| RenderError::Readback("missing headless offscreen target".into()))?;
            (off.tex.resource.clone(), off.active.0, off.active.1)
        };
        self.readback_texture_region(&res, aw, ah)
    }
}

impl Drop for D3d12Renderer {
    fn drop(&mut self) {
        self.ring
            .drain(&mut self.descriptors, self.ctx.timestamp_freq);
    }
}

fn set_root_constants(cmd: &ID3D12GraphicsCommandList, rc: &RootConstants) {
    const _: () = assert!(size_of::<RootConstants>() == ROOT_CONSTANT_DWORDS as usize * 4);
    unsafe {
        cmd.SetGraphicsRoot32BitConstants(
            0,
            ROOT_CONSTANT_DWORDS,
            (rc as *const RootConstants).cast::<c_void>(),
            0,
        );
    }
}

fn bind_render_target(
    cmd: &ID3D12GraphicsCommandList,
    rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    vp: (u32, u32),
    scissor: Option<[u32; 4]>,
) {
    let (w, h) = (vp.0.max(1), vp.1.max(1));
    let viewport = D3D12_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: w as f32,
        Height: h as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    };
    let rect = match scissor {
        Some([x, y, sw, sh]) => RECT {
            left: x as i32,
            top: y as i32,
            right: (x + sw) as i32,
            bottom: (y + sh) as i32,
        },
        None => RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        },
    };
    unsafe {
        cmd.OMSetRenderTargets(1, Some(&rtv), false, None);
        cmd.RSSetViewports(&[viewport]);
        cmd.RSSetScissorRects(&[rect]);
    }
}

fn make_offscreen(
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    tracker: &Arc<GpuMemoryTracker>,
    descriptors: &mut DescriptorTable,
    cap_w: u32,
    cap_h: u32,
    active_w: u32,
    active_h: u32,
) -> Result<OffscreenTarget, RenderError> {
    let (cw, ch) = (
        cap_w.clamp(1, MAX_SURFACE_DIM),
        cap_h.clamp(1, MAX_SURFACE_DIM),
    );
    let tex = create_committed_texture2d(
        device,
        tracker,
        (cw, ch),
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
        None,
    )?;
    let rtv_slot = descriptors.alloc_rtv()?;
    descriptors.write_rtv(
        device,
        rtv_slot,
        &tex.resource,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    );
    Ok(OffscreenTarget {
        tex,
        rtv_slot,
        cap: (cw, ch),
        active: (active_w.clamp(1, cw), active_h.clamp(1, ch)),
    })
}
