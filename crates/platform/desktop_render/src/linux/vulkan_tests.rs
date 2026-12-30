use std::{
    collections::VecDeque,
    ffi::c_void,
    path::PathBuf,
    ptr::NonNull,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use ash::vk;
use bytes::Bytes;
use etagere::{AtlasAllocator, size2};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
    protocol::{wl_compositor, wl_registry, wl_surface},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::{
    capacity::{AUX_TARGET_QUANTUM, BackendMode, surface_err},
    color::srgb_u8_to_linear,
    error::RenderError,
    linux::{
        bootstrap::{
            PrewarmedRendererParts, join_bootstrap_if_running, prewarm_default_vulkan,
            prewarm_with, take_prewarmed_parts,
        },
        device::{
            SharedVulkanContext, acquire_context_slot, acquire_shared_context,
            acquire_shared_context_direct, acquire_shared_context_for_wayland,
            create_wayland_vk_surface, default_headless_render_format, detect_unified_memory,
            evict_shared_context, rank_device_type, select_ranked_candidate,
        },
        memory::{
            DescriptorPoolChain, FrameRing, FrameUploadArena, GpuMemoryTracker,
            INITIAL_UPLOAD_ARENA_BYTES, MAX_SURFACE_DIM, SceneBuffer, SceneGpuBuffers,
            TrackedImage, TransientDescriptorPools, checked_tex_upload_layout, create_buffer,
            create_image_2d, fallback_rgba8_format, find_memory_type, layout_stage_access,
        },
        perf::{
            EmptyAtlas, bench_vulkan_first_frame_with_readback_us,
            bench_vulkan_warm_pipeline_cache_init_us,
        },
        pipeline::{
            P_BD_COMP, P_QUAD, PSO_COUNT, PsoBank, compile_graphics_pipeline,
            compile_indices_parallel_with, compute_pso_cache_digest_with_dual_src,
            create_pso_bank_with_cache, decode_pso_cache_file, encode_pso_cache_file, hex_digest,
            pso_cache_dir_from_env, pso_cache_file_path, spv_bytes_to_words,
            write_pso_cache_atomic, write_pso_cache_atomic_with,
        },
        presenter::{
            PresentAcquire, VulkanPresenter, VulkanSwapFrame, VulkanSwapchainPresenter,
            acquire_with_recovery, choose_composite_alpha, choose_present_mode,
            choose_surface_format, classify_acquire_result, classify_present_result,
            compute_min_image_count, compute_swapchain_extent, compute_swapchain_usage,
            presenter_is_translucent,
        },
        renderer::{VulkanRenderer, backdrop_world_rect, expand_rect_over_backdrops},
    },
    packet::{
        AtlasDirtyRectRef, AtlasKind, AtlasPageRef, AtlasSource, BackdropBlurItem, CanvasDrawItem,
        DecodedImage, EffectQuad, FramePacket, GpuBrandLoader, GpuCanvasGlow, GpuCanvasVertex,
        GpuClipEntry, GpuMotionSlot, RenderBatch, RenderDamage, ResourceId, TessellatedCanvas,
        TexQuad, TexSource,
    },
};

const CANVAS_BG_HEX: u32 = 0x18181C;

fn hex_linear(hex: u32) -> [f32; 4] {
    [
        srgb_u8_to_linear(((hex >> 16) & 0xFF) as u8),
        srgb_u8_to_linear(((hex >> 8) & 0xFF) as u8),
        srgb_u8_to_linear((hex & 0xFF) as u8),
        1.0,
    ]
}

fn rgba8_premul_linear(r: u8, g: u8, b: u8, a: u8) -> [f32; 4] {
    let af = a as f32 / 255.0;
    [
        srgb_u8_to_linear(r) * af,
        srgb_u8_to_linear(g) * af,
        srgb_u8_to_linear(b) * af,
        af,
    ]
}

fn motion_translation_opacity(dx: f32, dy: f32, opacity: f32) -> GpuMotionSlot {
    GpuMotionSlot {
        affine_row0: [1.0, 0.0, dx, 0.0],
        affine_row1: [0.0, 1.0, dy, 0.0],
        params: [opacity, 0.0, 0.0, 0.0],
        ..GpuMotionSlot::IDENTITY
    }
}

struct TestAtlasPage {
    kind: AtlasKind,
    size: u16,
    used_height: u16,
    allocator: AtlasAllocator,
    epoch: u64,
    revision: u64,
    pixels: Vec<u8>,
}

struct TestDirtyRect {
    page: u16,
    epoch: u64,
    seq: u64,
    x: u16,
    y: u16,
    width: u16,
    height: u16,
    pixels: Vec<u8>,
}

struct TestAtlas {
    page_size: u16,
    max_pages: usize,
    pages: Vec<TestAtlasPage>,
    pending: Vec<TestDirtyRect>,
    next_seq: u64,
    min_seq: u64,
    next_epoch: u64,
}

impl TestAtlas {
    fn new(page_size: u16, max_pages: usize) -> Self {
        Self {
            page_size: page_size.max(4),
            max_pages: max_pages.max(1),
            pages: Vec::new(),
            pending: Vec::new(),
            next_seq: 0,
            min_seq: 0,
            next_epoch: 1,
        }
    }

    fn alloc_upload(
        &mut self,
        kind: AtlasKind,
        w: u16,
        h: u16,
        pixels: &[u8],
    ) -> Option<(u16, u16, u16, u16, u16)> {
        let bpp = kind.bytes_per_pixel();
        let (pw, ph) = (w.saturating_add(2), h.saturating_add(2));
        let sz = size2(pw as i32, ph as i32);
        let mut hit = None;
        for (i, p) in self.pages.iter_mut().enumerate() {
            if p.kind == kind
                && let Some(al) = p.allocator.allocate(sz)
            {
                hit = Some((i as u16, al.rectangle));
                break;
            }
        }
        let (page_idx, rect) = if let Some(h) = hit {
            h
        } else {
            let epoch = self.next_epoch;
            self.next_epoch += 1;
            let idx = if self.pages.len() < self.max_pages {
                let s = self.page_size;
                self.pages.push(TestAtlasPage {
                    kind,
                    size: s,
                    used_height: 0,
                    allocator: AtlasAllocator::new(size2(s as i32, s as i32)),
                    epoch,
                    revision: 0,
                    pixels: vec![0u8; s as usize * s as usize * bpp],
                });
                (self.pages.len() - 1) as u16
            } else {
                let p = &mut self.pages[0];
                p.kind = kind;
                p.used_height = 0;
                p.allocator.clear();
                p.pixels.resize(p.size as usize * p.size as usize * bpp, 0);
                p.pixels.fill(0);
                p.epoch = epoch;
                self.pending.retain(|u| u.page != 0);
                0
            };
            let al = self.pages[idx as usize].allocator.allocate(sz)?;
            (idx, al.rectangle)
        };
        let (x, y, sr, dr) = (
            rect.min.x as u16 + 1,
            rect.min.y as u16 + 1,
            w as usize * bpp,
            pw as usize * bpp,
        );
        let mut padded = vec![0u8; pw as usize * ph as usize * bpp];
        for row in 0..h as usize {
            let (so, doff) = (row * sr, (row + 1) * dr + bpp);
            padded[doff..doff + sr].copy_from_slice(&pixels[so..so + sr]);
        }
        let page = &mut self.pages[page_idx as usize];
        let stride = page.size as usize * bpp;
        for row in 0..ph as usize {
            let doff = ((y - 1) as usize + row) * stride + (x - 1) as usize * bpp;
            page.pixels[doff..doff + dr].copy_from_slice(&padded[row * dr..(row + 1) * dr]);
        }
        page.used_height = page.used_height.max((y - 1).saturating_add(ph));
        page.revision += 1;
        self.next_seq += 1;
        let epoch = page.epoch;
        self.pending.push(TestDirtyRect {
            page: page_idx,
            epoch,
            seq: self.next_seq,
            x: x - 1,
            y: y - 1,
            width: pw,
            height: ph,
            pixels: padded,
        });
        Some((page_idx, x, y, w, h))
    }

    fn drain_dirty_uploads(&mut self) {
        self.pending.clear();
        self.min_seq = self.next_seq;
    }
}

impl AtlasSource for TestAtlas {
    fn current_seq(&self) -> u64 {
        self.next_seq
    }

    fn page_size(&self) -> u16 {
        self.page_size
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_ref(&self, page: u16) -> Option<AtlasPageRef<'_>> {
        let p = self.pages.get(page as usize)?;
        Some(AtlasPageRef {
            kind: p.kind,
            size: p.size,
            epoch: p.epoch,
            revision: p.revision,
            pixels: &p.pixels,
        })
    }

    fn page_used_height(&self, page: u16) -> Option<u16> {
        self.pages.get(page as usize).map(|p| p.used_height)
    }

    fn for_each_dirty_rect_since(
        &self,
        after_seq: u64,
        f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()> {
        if after_seq < self.min_seq {
            return None;
        }
        for u in &self.pending {
            if u.seq > after_seq {
                f(AtlasDirtyRectRef {
                    page: u.page,
                    epoch: u.epoch,
                    x: u.x,
                    y: u.y,
                    width: u.width,
                    height: u.height,
                    pixels: &u.pixels,
                });
            }
        }
        Some(())
    }
}

struct MockVulkanPresenter {
    ctx: Arc<SharedVulkanContext>,
    tracker: Arc<GpuMemoryTracker>,
    images: Vec<TrackedImage>,
    render_finished: Vec<vk::Semaphore>,
    width: u32,
    height: u32,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
    in_modal_loop: bool,
    recreate_count: u64,
    resize_count: u64,
    next_idx: usize,
    acquire_queue: VecDeque<MockAcquireMode>,
    present_suboptimal: bool,
    present_err: bool,
    recreate_err: bool,
    resize_err: bool,
    presented_log: Option<Arc<std::sync::Mutex<Vec<vk::Image>>>>,
}

#[derive(Clone, Copy)]
enum MockAcquireMode {
    Ready(bool),
    Skip,
    OutOfDate,
    DeviceLost,
    Err,
}

impl MockVulkanPresenter {
    fn new(
        ctx: Arc<SharedVulkanContext>,
        width: u32,
        height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> Result<Self, RenderError> {
        let tracker = Arc::new(GpuMemoryTracker::default());
        let mut images = Vec::with_capacity(2);
        let mut render_finished = Vec::with_capacity(2);
        for _ in 0..2 {
            images.push(create_image_2d(
                &ctx.device,
                &ctx.mem_props,
                &tracker,
                width,
                height,
                format,
                usage,
            )?);
            let sem = unsafe {
                ctx.device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }
            .map_err(surface_err)?;
            render_finished.push(sem);
        }
        Ok(Self {
            ctx,
            tracker,
            images,
            render_finished,
            width,
            height,
            format,
            usage,
            in_modal_loop: false,
            recreate_count: 0,
            resize_count: 0,
            next_idx: 0,
            acquire_queue: VecDeque::new(),
            present_suboptimal: false,
            present_err: false,
            recreate_err: false,
            resize_err: false,
            presented_log: None,
        })
    }

    fn signal_semaphore(&self, sem: vk::Semaphore) -> Result<(), RenderError> {
        let signal_infos = [vk::SemaphoreSubmitInfo::default()
            .semaphore(sem)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let submit = [vk::SubmitInfo2::default().signal_semaphore_infos(&signal_infos)];
        self.ctx
            .queue_submit2(&submit, vk::Fence::null())
            .map_err(surface_err)
    }

    fn consume_semaphore(&self, sem: vk::Semaphore) -> Result<(), RenderError> {
        let wait_infos = [vk::SemaphoreSubmitInfo::default()
            .semaphore(sem)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let submit = [vk::SubmitInfo2::default().wait_semaphore_infos(&wait_infos)];
        self.ctx
            .queue_submit2(&submit, vk::Fence::null())
            .map_err(surface_err)?;
        self.ctx.queue_wait_idle().map_err(surface_err)
    }
}

impl Drop for MockVulkanPresenter {
    fn drop(&mut self) {
        let _ = self.ctx.device_wait_idle();
        unsafe {
            for sem in self.render_finished.drain(..) {
                self.ctx.device.destroy_semaphore(sem, None);
            }
        }
        self.images.clear();
    }
}

impl VulkanPresenter for MockVulkanPresenter {
    fn active_dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn format(&self) -> vk::Format {
        self.format
    }

    fn image_count(&self) -> usize {
        self.images.len()
    }

    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        (width, height) != (self.width, self.height)
    }

    fn set_in_modal_loop(&mut self, in_modal: bool) {
        self.in_modal_loop = in_modal;
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<bool, RenderError> {
        if self.resize_err {
            return Err(surface_err("mock resize err"));
        }
        if (width, height) == (self.width, self.height) {
            return Ok(false);
        }
        self.width = width.max(1);
        self.height = height.max(1);
        let mut next = Vec::with_capacity(self.images.len());
        for _ in 0..self.images.len() {
            next.push(create_image_2d(
                &self.ctx.device,
                &self.ctx.mem_props,
                &self.tracker,
                self.width,
                self.height,
                self.format,
                self.usage,
            )?);
        }
        self.images = next;
        self.resize_count += 1;
        Ok(true)
    }

    fn acquire(&mut self, image_available: vk::Semaphore) -> Result<PresentAcquire, RenderError> {
        let mode = self
            .acquire_queue
            .pop_front()
            .unwrap_or(MockAcquireMode::Ready(false));
        match mode {
            MockAcquireMode::Ready(suboptimal) => {
                let idx = self.next_idx % self.images.len();
                self.next_idx += 1;
                self.signal_semaphore(image_available)?;
                Ok(PresentAcquire::Ready(VulkanSwapFrame {
                    image: self.images[idx].image,
                    view: self.images[idx].view,
                    image_index: idx as u32,
                    extent: vk::Extent2D {
                        width: self.width,
                        height: self.height,
                    },
                    usage: self.usage,
                    image_available,
                    render_finished: self.render_finished[idx],
                    suboptimal,
                }))
            }
            MockAcquireMode::Skip => Ok(PresentAcquire::Skip),
            MockAcquireMode::OutOfDate => Ok(PresentAcquire::OutOfDate),
            MockAcquireMode::DeviceLost => {
                Ok(PresentAcquire::DeviceLost(String::from("mock device lost")))
            }
            MockAcquireMode::Err => Err(surface_err("mock acquire error")),
        }
    }

    fn present(
        &mut self,
        image_index: u32,
        render_finished: vk::Semaphore,
        acquired_suboptimal: bool,
    ) -> Result<bool, RenderError> {
        self.consume_semaphore(render_finished)?;
        if self.present_err {
            return Err(surface_err("mock present err"));
        }
        if let Some(log) = &self.presented_log
            && let Some(img) = self.images.get(image_index as usize)
        {
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(img.image);
        }
        Ok(self.present_suboptimal || acquired_suboptimal)
    }

    fn recreate(&mut self) -> Result<(), RenderError> {
        if self.recreate_err {
            return Err(surface_err("mock recreate err"));
        }
        self.recreate_count += 1;
        Ok(())
    }

    fn swapchain_recreate_count(&self) -> u64 {
        self.recreate_count
    }

    fn resize_buffers_count(&self) -> u64 {
        self.resize_count
    }

    fn current_max_latency(&self) -> u32 {
        self.images.len() as u32
    }
}

struct StubRecoveryPresenter {
    responses: VecDeque<Result<PresentAcquire, RenderError>>,
    recreate_count: u64,
    recreate_err: bool,
}

impl VulkanPresenter for StubRecoveryPresenter {
    fn active_dimensions(&self) -> (u32, u32) {
        (64, 64)
    }

    fn format(&self) -> vk::Format {
        vk::Format::R8G8B8A8_SRGB
    }

    fn image_count(&self) -> usize {
        2
    }

    fn will_reconfigure_on_resize(&self, w: u32, h: u32) -> bool {
        (w, h) != (64, 64)
    }

    fn set_in_modal_loop(&mut self, _: bool) {}

    fn resize(&mut self, _: u32, _: u32) -> Result<bool, RenderError> {
        Ok(false)
    }

    fn acquire(&mut self, _: vk::Semaphore) -> Result<PresentAcquire, RenderError> {
        self.responses
            .pop_front()
            .unwrap_or(Ok(PresentAcquire::Skip))
    }

    fn present(&mut self, _: u32, _: vk::Semaphore, _: bool) -> Result<bool, RenderError> {
        Ok(false)
    }

    fn recreate(&mut self) -> Result<(), RenderError> {
        if self.recreate_err {
            return Err(surface_err("stub recreate fail"));
        }
        self.recreate_count += 1;
        Ok(())
    }

    fn swapchain_recreate_count(&self) -> u64 {
        self.recreate_count
    }

    fn resize_buffers_count(&self) -> u64 {
        0
    }

    fn current_max_latency(&self) -> u32 {
        2
    }
}

#[test]
fn vulkan_device_ranking_context_slot_and_eviction() {
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::DISCRETE_GPU, false),
        Some(0)
    );
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::INTEGRATED_GPU, false),
        Some(1)
    );
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::VIRTUAL_GPU, false),
        Some(2)
    );
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::OTHER, false),
        Some(3)
    );
    assert_eq!(rank_device_type(vk::PhysicalDeviceType::CPU, false), None);

    assert_eq!(rank_device_type(vk::PhysicalDeviceType::CPU, true), Some(0));
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::VIRTUAL_GPU, true),
        Some(1)
    );
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::INTEGRATED_GPU, true),
        Some(2)
    );
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::DISCRETE_GPU, true),
        Some(3)
    );
    assert_eq!(
        rank_device_type(vk::PhysicalDeviceType::OTHER, true),
        Some(4)
    );

    let cands = [
        (vk::PhysicalDeviceType::CPU, "cpu"),
        (vk::PhysicalDeviceType::INTEGRATED_GPU, "igpu"),
        (vk::PhysicalDeviceType::DISCRETE_GPU, "dgpu"),
    ];
    assert_eq!(
        select_ranked_candidate(&cands, false, &mut |c| c.0).map(|c| c.1),
        Some("dgpu")
    );
    assert_eq!(
        select_ranked_candidate(&cands, true, &mut |c| c.0).map(|c| c.1),
        Some("cpu")
    );
    assert!(
        select_ranked_candidate(&[(vk::PhysicalDeviceType::CPU, "cpu")], false, &mut |c| c.0)
            .is_none()
    );

    let ctx_sw = acquire_shared_context(BackendMode::Software).expect("sw vulkan ctx");
    assert!(ctx_sw.is_alive());
    let ctx_auto = acquire_shared_context(BackendMode::Auto).expect("auto vulkan ctx");
    assert!(ctx_auto.is_alive());
    match acquire_shared_context(BackendMode::Hardware) {
        Ok(ctx_hw) => assert_eq!(ctx_hw.backend_label, "Vulkan(Hardware)"),
        Err(err) => assert!(matches!(err, RenderError::NoAdapter)),
    }

    let pso_srgb = ctx_auto
        .psos_for_format(default_headless_render_format())
        .expect("srgb psos");
    let pso_srgb_cached = ctx_auto
        .psos_for_format(default_headless_render_format())
        .expect("cached srgb psos");
    assert!(Arc::ptr_eq(&pso_srgb, &pso_srgb_cached));
    let pso_bgra = ctx_auto
        .psos_for_format(vk::Format::B8G8R8A8_SRGB)
        .expect("bgra psos");
    assert!(!Arc::ptr_eq(&pso_srgb, &pso_bgra));

    let mut slot: Option<Arc<SharedVulkanContext>> = None;
    let init_err = acquire_context_slot(&mut slot, &mut |_| true, &mut || {
        Err(RenderError::NoAdapter)
    });
    assert!(matches!(init_err, Err(RenderError::NoAdapter)));
    assert!(slot.is_none());

    let c1 = acquire_context_slot(&mut slot, &mut |c| c.is_alive(), &mut || {
        Ok(Arc::clone(&ctx_sw))
    })
    .expect("slot init");
    assert!(Arc::ptr_eq(&c1, &ctx_sw));

    let c2 = acquire_context_slot(&mut slot, &mut |_| false, &mut || Ok(Arc::clone(&ctx_auto)))
        .expect("slot replace");
    assert!(Arc::ptr_eq(&c2, &ctx_auto));

    evict_shared_context(&ctx_sw);
    assert!(!ctx_sw.is_alive());
    let ctx_sw2 = acquire_shared_context_direct(BackendMode::Software).expect("reacquire sw");
    assert!(!Arc::ptr_eq(&ctx_sw, &ctx_sw2));
    assert!(ctx_sw2.is_alive());

    let mut uma_types = [vk::MemoryType::default(); 32];
    uma_types[0].property_flags = vk::MemoryPropertyFlags::DEVICE_LOCAL
        | vk::MemoryPropertyFlags::HOST_VISIBLE
        | vk::MemoryPropertyFlags::HOST_COHERENT;
    let uma_props = vk::PhysicalDeviceMemoryProperties {
        memory_type_count: 1,
        memory_types: uma_types,
        ..Default::default()
    };
    assert!(detect_unified_memory(
        &uma_props,
        vk::PhysicalDeviceType::CPU
    ));
    assert!(detect_unified_memory(
        &uma_props,
        vk::PhysicalDeviceType::INTEGRATED_GPU
    ));

    let mut disc_types = [vk::MemoryType::default(); 32];
    disc_types[0].property_flags = vk::MemoryPropertyFlags::DEVICE_LOCAL;
    disc_types[1].property_flags =
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    let disc_props = vk::PhysicalDeviceMemoryProperties {
        memory_type_count: 2,
        memory_types: disc_types,
        ..Default::default()
    };
    assert!(!detect_unified_memory(
        &disc_props,
        vk::PhysicalDeviceType::DISCRETE_GPU
    ));
}

#[test]
fn vulkan_bootstrap_prewarm_and_take_once() {
    let ctx_a = acquire_shared_context(BackendMode::Auto).expect("ctx a");
    let ctx_b = acquire_shared_context(BackendMode::Software).expect("ctx b");

    let _ = take_prewarmed_parts(&ctx_a);
    let _ = take_prewarmed_parts(&ctx_b);

    assert!(prewarm_with(|| Err(RenderError::NoAdapter)));
    join_bootstrap_if_running();
    assert!(take_prewarmed_parts(&ctx_a).is_none());

    let parts_direct = PrewarmedRendererParts::build(Arc::clone(&ctx_a)).expect("direct parts");
    assert!(Arc::ptr_eq(&parts_direct.ctx, &ctx_a));
    drop(parts_direct);

    let ctx_a_flag = Arc::new(AtomicBool::new(false));
    let _ = &ctx_a_flag;
    assert!(prewarm_with(|| acquire_shared_context_direct(
        BackendMode::Auto
    )));
    assert!(!prewarm_with(|| acquire_shared_context_direct(
        BackendMode::Auto
    )));
    join_bootstrap_if_running();

    assert!(take_prewarmed_parts(&ctx_b).is_none());
    let auto_now = acquire_shared_context_direct(BackendMode::Auto).expect("auto");
    let taken = take_prewarmed_parts(&auto_now);
    assert!(taken.is_some());
    assert!(take_prewarmed_parts(&auto_now).is_none());

    prewarm_default_vulkan();
    let r = VulkanRenderer::new_headless(64, 64, BackendMode::Auto).expect("headless consumes");
    assert!(!r.backend_name().is_empty());
    drop(r);
}

#[test]
fn vulkan_memory_tracker_arena_scene_buffers_pools_and_ring() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("ctx");
    let tracker = Arc::new(GpuMemoryTracker::default());
    assert_eq!(tracker.committed_bytes(), 0);
    assert_eq!(tracker.alloc_count(), 0);

    tracker.set_fail_on_op(1);
    assert!(
        create_buffer(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            256,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )
        .is_err()
    );
    assert_eq!(tracker.committed_bytes(), 0);

    tracker.set_fail_on_op(2);
    assert!(SceneGpuBuffers::new(&ctx.device, &ctx.mem_props, &tracker, true).is_err());
    tracker.set_fail_on_op(2);
    assert!(FrameRing::new(&ctx, &tracker).is_err());
    assert_eq!(tracker.committed_bytes(), 0);

    tracker.set_fail_on_op(1);
    assert!(
        create_image_2d(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            16,
            16,
            fallback_rgba8_format(),
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        )
        .is_err()
    );
    assert_eq!(tracker.committed_bytes(), 0);

    assert_eq!(
        find_memory_type(
            &ctx.mem_props,
            0,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            vk::MemoryPropertyFlags::DEVICE_LOCAL
        ),
        None
    );
    let fb_mem = find_memory_type(
        &ctx.mem_props,
        u32::MAX,
        vk::MemoryPropertyFlags::HOST_VISIBLE,
        vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::from_raw(1 << 30),
    );
    assert!(fb_mem.is_some());

    assert!(checked_tex_upload_layout(0, 4, 4, 0, 256).is_err());
    assert!(checked_tex_upload_layout(MAX_SURFACE_DIM + 1, 1, 4, 4, 256).is_err());
    assert!(checked_tex_upload_layout(4, 4, 4, 12, 256).is_err());
    let (rb, rp, tot) = checked_tex_upload_layout(3, 2, 4, 24, 256).expect("valid tex layout");
    assert_eq!(rb, 12);
    assert_eq!(rp, 256);
    assert_eq!(tot, 512);

    let (st_uninit, _) = layout_stage_access(vk::ImageLayout::UNDEFINED);
    assert!(st_uninit == vk::PipelineStageFlags2::TOP_OF_PIPE);
    let (st_pres, _) = layout_stage_access(vk::ImageLayout::PRESENT_SRC_KHR);
    assert!(st_pres == vk::PipelineStageFlags2::BOTTOM_OF_PIPE);
    let (st_gen, _) = layout_stage_access(vk::ImageLayout::GENERAL);
    assert!(st_gen == vk::PipelineStageFlags2::ALL_COMMANDS);

    let mut arena = FrameUploadArena::new(
        &ctx.device,
        &ctx.mem_props,
        &tracker,
        INITIAL_UPLOAD_ARENA_BYTES,
    )
    .expect("arena");
    let mut retired = Vec::new();
    let (_, off_empty, len_empty) = arena
        .write_bytes(&ctx.device, &ctx.mem_props, &tracker, &mut retired, 16, &[])
        .expect("empty write");
    assert_eq!(off_empty, 0);
    assert!(len_empty >= 64);
    let (_, _, len_small) = arena
        .write_bytes(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            &mut retired,
            16,
            &[0xAAu8; 16],
        )
        .expect("small non-empty write");
    assert!(len_small >= 64);

    let (_, _, ptr, stride) = arena
        .reserve_strided::<[f32; 4]>(&ctx.device, &ctx.mem_props, &tracker, &mut retired, 64, 2)
        .expect("strided");
    assert!(!ptr.is_null());
    assert_eq!(stride, 64);

    let big = vec![7u8; (INITIAL_UPLOAD_ARENA_BYTES as usize) + 4096];
    let (_, off_big, _) = arena
        .write_bytes(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            &mut retired,
            16,
            &big,
        )
        .expect("grow arena");
    assert_eq!(off_big, 0);
    assert_eq!(arena.realloc_count(), 1);
    assert_eq!(retired.len(), 1);
    arena.reset();

    tracker.set_fail_on_op(1);
    assert!(
        arena
            .write_bytes(
                &ctx.device,
                &ctx.mem_props,
                &tracker,
                &mut retired,
                16,
                &[1, 2]
            )
            .is_err()
    );
    retired.clear();

    let mut uma_buf = SceneBuffer::new(
        &ctx.device,
        &ctx.mem_props,
        &tracker,
        64,
        vk::BufferUsageFlags::STORAGE_BUFFER,
        true,
    )
    .expect("uma buf");
    let mut pending_copies = Vec::new();
    let init_uma_sz = uma_buf.active_size();
    uma_buf
        .upload_bytes(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            0,
            &mut arena,
            &mut retired,
            &mut pending_copies,
            &[1u8; 32],
        )
        .expect("uma small");
    assert_eq!(uma_buf.active_size(), init_uma_sz);
    assert!(pending_copies.is_empty());
    let big_scene = vec![2u8; 512];
    uma_buf
        .upload_bytes(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            1,
            &mut arena,
            &mut retired,
            &mut pending_copies,
            &big_scene,
        )
        .expect("uma grow");
    assert!(uma_buf.active_size() >= 512);
    assert_ne!(uma_buf.active_buffer(), vk::Buffer::null());

    let mut disc_buf = SceneBuffer::new(
        &ctx.device,
        &ctx.mem_props,
        &tracker,
        64,
        vk::BufferUsageFlags::STORAGE_BUFFER,
        false,
    )
    .expect("discrete buf");
    disc_buf
        .upload_bytes(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            0,
            &mut arena,
            &mut retired,
            &mut pending_copies,
            &[],
        )
        .expect("discrete empty");
    assert!(pending_copies.is_empty());
    disc_buf
        .upload_bytes(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            0,
            &mut arena,
            &mut retired,
            &mut pending_copies,
            &big_scene,
        )
        .expect("discrete grow");
    assert_eq!(pending_copies.len(), 1);
    assert!(disc_buf.active_size() >= 512);
    assert_ne!(disc_buf.active_buffer(), vk::Buffer::null());

    let scene_uma =
        SceneGpuBuffers::new(&ctx.device, &ctx.mem_props, &tracker, true).expect("scene uma");
    drop(scene_uma);
    let scene_disc =
        SceneGpuBuffers::new(&ctx.device, &ctx.mem_props, &tracker, false).expect("scene discrete");
    drop(scene_disc);

    let pchain = DescriptorPoolChain::new(ctx.device.clone());
    let mut persistent_sets = Vec::with_capacity(1030);
    for _ in 0..1030 {
        persistent_sets.push(pchain.allocate_set(ctx.layouts().bgl_tex).expect("p set"));
    }
    for (pool, set) in persistent_sets {
        pchain.free_set(pool, set);
    }

    let mut tpools = TransientDescriptorPools::new(ctx.device.clone()).expect("tpools");
    for _ in 0..270 {
        let _ = tpools.allocate_set(ctx.layouts().bgl_data).expect("t set");
    }
    tpools.reset_all().expect("reset tpools");
    let _ = tpools.allocate_set(ctx.layouts().bgl_data).expect("reuse");
    drop(tpools);

    let mut ring = FrameRing::new(&ctx, &tracker).expect("ring");
    assert_eq!(ring.allocator_count(), 3);
    let (s0, _) = ring.wait_current_slot(Some(&pchain)).expect("wait s0");
    ring.set_test_faults(true, false);
    assert!(ring.begin_slot_commands(s0).is_err());
    ring.set_test_faults(false, true);
    let _ = ring.begin_slot_commands(s0).expect("begin s0");
    assert!(ring.submit_slot(s0, None, None).is_err());
    ring.set_test_faults(false, false);

    for _ in 0..4 {
        let (slot_idx, _) = ring.wait_current_slot(Some(&pchain)).expect("wait");
        let _ = ring.begin_slot_commands(slot_idx).expect("begin");
        let fv = ring.submit_slot(slot_idx, None, None).expect("submit");
        assert!(fv >= 1);
    }
    ring.drain(Some(&pchain));
    assert!(ring.completed_fence() >= 4);
    assert!(ring.last_gpu_time_us() >= 0.0);
    if let Some(us) = ring.last_gpu_time_us_opt() {
        assert!(us.is_finite() && us >= 0.0);
    }
    assert_eq!(ring.upload_arena_realloc_count(), 0);
    drop(ring);
    drop(pchain);
    drop(disc_buf);
    drop(uma_buf);
    drop(arena);
    retired.clear();
    assert_eq!(tracker.committed_bytes(), 0);
}

#[test]
fn vulkan_pso_bank_two_tier_and_disk_cache_roundtrip() {
    assert!(spv_bytes_to_words(&[0u8; 16]).is_err());
    assert!(spv_bytes_to_words(&[0u8; 21]).is_err());
    assert!(spv_bytes_to_words(&[0u8; 20]).is_err());

    assert_eq!(
        pso_cache_dir_from_env(
            Some(PathBuf::from("/xdg/cache")),
            Some(PathBuf::from("/home/u"))
        ),
        Some(PathBuf::from("/xdg/cache/kytrix"))
    );
    assert_eq!(
        pso_cache_dir_from_env(Some(PathBuf::new()), Some(PathBuf::from("/home/u"))),
        Some(PathBuf::from("/home/u/.cache/kytrix"))
    );
    assert_eq!(pso_cache_dir_from_env(None, None), None);

    let digest = compute_pso_cache_digest_with_dual_src(
        vk::Format::R8G8B8A8_SRGB,
        [1, 2, 3, 4],
        9,
        [5u8; vk::UUID_SIZE],
        false,
    );
    assert_eq!(hex_digest(&digest).len(), 64);
    let cache_dir = tempfile::tempdir().expect("tempdir");
    let cache_path =
        pso_cache_file_path(Some(cache_dir.path()), vk::Format::R8G8B8A8_SRGB, &digest)
            .expect("cache path");
    assert_eq!(
        pso_cache_file_path(None, vk::Format::R8G8B8A8_SRGB, &digest),
        None
    );

    let encoded = encode_pso_cache_file(&digest, b"payload");
    assert_eq!(
        decode_pso_cache_file(&encoded, &digest),
        Some(&b"payload"[..])
    );
    assert_eq!(decode_pso_cache_file(&encoded[..10], &digest), None);
    let mut bad_digest = digest;
    bad_digest[0] ^= 0xFF;
    assert_eq!(decode_pso_cache_file(&encoded, &bad_digest), None);

    let err_mkdir = write_pso_cache_atomic_with(
        &cache_path,
        b"x",
        &mut |_| Err(std::io::Error::other("mkdir")),
        &mut |_, _| Ok(()),
        &mut |_, _| Ok(()),
    );
    assert!(err_mkdir.is_err());
    let err_write = write_pso_cache_atomic_with(
        &cache_path,
        b"x",
        &mut |_| Ok(()),
        &mut |_, _| Err(std::io::Error::other("write")),
        &mut |_, _| Ok(()),
    );
    assert!(err_write.is_err());
    let err_rename = write_pso_cache_atomic_with(
        &cache_path,
        b"x",
        &mut |_| Ok(()),
        &mut |_, _| Ok(()),
        &mut |_, _| Err(std::io::Error::other("rename")),
    );
    assert!(err_rename.is_err());
    write_pso_cache_atomic(&cache_path, b"corrupt-cache-payload").expect("atomic write");

    let par_err = compile_indices_parallel_with(&[0, 1], &|idx| {
        if idx == 1 {
            Err(RenderError::DeviceInit("par fail".into()))
        } else {
            Ok(vk::Pipeline::null())
        }
    });
    assert!(par_err.is_err());

    let ctx = acquire_shared_context(BackendMode::Auto).expect("ctx");
    let ready_bank = PsoBank::from_ready(
        ctx.device.clone(),
        vk::PipelineCache::null(),
        Arc::clone(ctx.layouts()),
        [vk::Pipeline::null(); PSO_COUNT],
        true,
    );
    assert!(ready_bank.cache_hit());
    assert!(ready_bank.is_ready(P_QUAD));
    assert_eq!(
        ready_bank.try_get(P_QUAD).expect("ready get"),
        vk::Pipeline::null()
    );
    drop(ready_bank);

    let cold_bank = create_pso_bank_with_cache(
        &ctx.device,
        Arc::clone(ctx.layouts()),
        vk::Format::R8G8B8A8_SRGB,
        ctx.adapter_key,
        ctx.driver_version,
        ctx.pipeline_cache_uuid,
        Some(cache_path.clone()),
    )
    .expect("cold bank");
    assert!(!cold_bank.cache_hit());
    assert!(cold_bank.is_ready(P_QUAD));
    cold_bank.wait_all_ready().expect("cold wait");
    for idx in 0..PSO_COUNT {
        assert_ne!(cold_bank.try_get(idx).expect("pso"), vk::Pipeline::null());
    }

    let warm_bank = create_pso_bank_with_cache(
        &ctx.device,
        Arc::clone(ctx.layouts()),
        vk::Format::R8G8B8A8_SRGB,
        ctx.adapter_key,
        ctx.driver_version,
        ctx.pipeline_cache_uuid,
        Some(cache_path.clone()),
    )
    .expect("warm bank");
    assert!(warm_bank.cache_hit());
    warm_bank.wait_all_ready().expect("warm wait");

    std::fs::write(&cache_path, b"BAD_MAGIC_HEADER_IGNORED").expect("corrupt write");
    let corrupt_fallback = create_pso_bank_with_cache(
        &ctx.device,
        Arc::clone(ctx.layouts()),
        vk::Format::R8G8B8A8_SRGB,
        ctx.adapter_key,
        ctx.driver_version,
        ctx.pipeline_cache_uuid,
        Some(cache_path),
    )
    .expect("corrupt fallback");
    assert!(!corrupt_fallback.cache_hit());
    corrupt_fallback.wait_all_ready().expect("corrupt wait");
}

#[test]
fn vulkan_presenter_selection_recovery_and_swapchain_fallbacks() {
    let srgb_bgra = vk::SurfaceFormatKHR {
        format: vk::Format::B8G8R8A8_SRGB,
        color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
    };
    let srgb_rgba = vk::SurfaceFormatKHR {
        format: vk::Format::R8G8B8A8_SRGB,
        color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
    };
    let unorm_rgba = vk::SurfaceFormatKHR {
        format: vk::Format::R8G8B8A8_UNORM,
        color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
    };
    assert!(
        choose_surface_format(&[srgb_rgba, srgb_bgra])
            .unwrap()
            .format
            == vk::Format::B8G8R8A8_SRGB
    );
    assert!(
        choose_surface_format(&[unorm_rgba, srgb_rgba])
            .unwrap()
            .format
            == vk::Format::R8G8B8A8_SRGB
    );
    assert!(choose_surface_format(&[unorm_rgba]).is_err());

    assert!(
        choose_present_mode(
            &[vk::PresentModeKHR::FIFO, vk::PresentModeKHR::MAILBOX],
            true
        ) == vk::PresentModeKHR::MAILBOX
    );
    assert!(
        choose_present_mode(
            &[vk::PresentModeKHR::FIFO, vk::PresentModeKHR::MAILBOX],
            false
        ) == vk::PresentModeKHR::FIFO
    );
    assert!(
        choose_present_mode(&[vk::PresentModeKHR::IMMEDIATE], false)
            == vk::PresentModeKHR::IMMEDIATE
    );
    assert!(choose_present_mode(&[], false) == vk::PresentModeKHR::FIFO);

    assert!(
        choose_composite_alpha(
            vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            true,
            true,
        ) == vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
    );
    assert!(
        choose_composite_alpha(
            vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            true,
            false,
        ) == vk::CompositeAlphaFlagsKHR::OPAQUE
    );
    assert!(
        choose_composite_alpha(
            vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            false,
            true,
        ) == vk::CompositeAlphaFlagsKHR::OPAQUE
    );
    assert!(
        choose_composite_alpha(vk::CompositeAlphaFlagsKHR::INHERIT, true, true)
            == vk::CompositeAlphaFlagsKHR::INHERIT
    );
    assert!(
        choose_composite_alpha(vk::CompositeAlphaFlagsKHR::empty(), true, true)
            == vk::CompositeAlphaFlagsKHR::OPAQUE
    );
    assert!(presenter_is_translucent(
        true,
        true,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
    ));
    assert!(!presenter_is_translucent(
        true,
        false,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
    ));
    assert!(!presenter_is_translucent(
        true,
        true,
        vk::CompositeAlphaFlagsKHR::OPAQUE
    ));

    let caps_zero = vk::SurfaceCapabilitiesKHR {
        min_image_count: 2,
        max_image_count: 4,
        min_image_extent: vk::Extent2D {
            width: 0,
            height: 0,
        },
        max_image_extent: vk::Extent2D {
            width: 1920,
            height: 1080,
        },
        ..Default::default()
    };
    assert!(compute_swapchain_extent(&caps_zero, (0, 100)).is_none());
    assert!(
        compute_swapchain_extent(
            &vk::SurfaceCapabilitiesKHR {
                max_image_extent: vk::Extent2D {
                    width: 0,
                    height: 100,
                },
                ..caps_zero
            },
            (100, 100)
        )
        .is_none()
    );
    assert_eq!(
        compute_swapchain_extent(&caps_zero, (2560, 480)).map(|e| (e.width, e.height)),
        Some((1920, 480))
    );
    assert_eq!(
        compute_swapchain_extent(
            &vk::SurfaceCapabilitiesKHR {
                min_image_extent: vk::Extent2D {
                    width: 800,
                    height: 600,
                },
                max_image_extent: vk::Extent2D {
                    width: 400,
                    height: 300,
                },
                ..caps_zero
            },
            (500, 500),
        )
        .map(|e| (e.width, e.height)),
        Some((800, 600))
    );

    assert!(
        compute_swapchain_usage(
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST
        ) == (vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST)
    );
    assert_eq!(compute_min_image_count(&caps_zero), 3);
    assert_eq!(
        compute_min_image_count(&vk::SurfaceCapabilitiesKHR {
            min_image_count: 1,
            max_image_count: 2,
            ..caps_zero
        }),
        2
    );
    assert_eq!(
        compute_min_image_count(&vk::SurfaceCapabilitiesKHR {
            min_image_count: 4,
            max_image_count: 0,
            ..caps_zero
        }),
        4
    );
    assert_eq!(
        compute_min_image_count(&vk::SurfaceCapabilitiesKHR {
            min_image_count: 5,
            max_image_count: 2,
            ..caps_zero
        }),
        5
    );

    assert_eq!(classify_acquire_result(Ok((2, true))), Ok(Some((2, true))));
    assert_eq!(classify_acquire_result(Err(vk::Result::TIMEOUT)), Ok(None));
    assert_eq!(
        classify_acquire_result(Err(vk::Result::NOT_READY)),
        Ok(None)
    );
    assert_eq!(
        classify_acquire_result(Err(vk::Result::ERROR_OUT_OF_DATE_KHR)),
        Err(vk::Result::ERROR_OUT_OF_DATE_KHR)
    );

    assert!(!classify_present_result(Ok(false), false).unwrap());
    assert!(classify_present_result(Ok(false), true).unwrap());
    assert!(classify_present_result(Ok(true), false).unwrap());
    assert!(classify_present_result(Err(vk::Result::ERROR_OUT_OF_DATE_KHR), false).unwrap());
    assert!(classify_present_result(Err(vk::Result::SUBOPTIMAL_KHR), false).unwrap());
    assert!(classify_present_result(Err(vk::Result::ERROR_DEVICE_LOST), false).is_err());

    let ctx = acquire_shared_context(BackendMode::Auto).expect("ctx");
    let tracker = Arc::new(GpuMemoryTracker::default());
    let pchain = DescriptorPoolChain::new(ctx.device.clone());
    let mut ring = FrameRing::new(&ctx, &tracker).expect("ring");

    let mut stub = StubRecoveryPresenter {
        responses: VecDeque::from([
            Ok(PresentAcquire::OutOfDate),
            Ok(PresentAcquire::OutOfDate),
            Ok(PresentAcquire::DeviceLost(String::from("lost1"))),
            Ok(PresentAcquire::OutOfDate),
            Ok(PresentAcquire::DeviceLost(String::from("lost2"))),
        ]),
        recreate_count: 0,
        recreate_err: false,
    };
    assert!(
        acquire_with_recovery(&mut stub, &mut ring, &pchain, vk::Semaphore::null())
            .expect("double out of date")
            .is_none()
    );
    assert_eq!(stub.recreate_count, 1);
    assert!(acquire_with_recovery(&mut stub, &mut ring, &pchain, vk::Semaphore::null()).is_err());
    assert!(acquire_with_recovery(&mut stub, &mut ring, &pchain, vk::Semaphore::null()).is_err());
    stub.recreate_err = true;
    stub.responses.push_back(Ok(PresentAcquire::OutOfDate));
    assert!(acquire_with_recovery(&mut stub, &mut ring, &pchain, vk::Semaphore::null()).is_err());
    drop(ring);
    drop(pchain);

    let full_usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::TRANSFER_SRC
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::SAMPLED;
    let mut renderer_direct = VulkanRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        let mut p = MockVulkanPresenter::new(
            Arc::clone(c),
            128,
            96,
            vk::Format::R8G8B8A8_SRGB,
            full_usage,
        )?;
        p.acquire_queue.push_back(MockAcquireMode::Skip);
        p.acquire_queue.push_back(MockAcquireMode::OutOfDate);
        p.acquire_queue.push_back(MockAcquireMode::Ready(true));
        Ok(Box::new(p))
    })
    .expect("direct presenter");
    assert_eq!(
        renderer_direct.surface_capacity_dimensions(),
        Some((128, 96))
    );
    assert_eq!(renderer_direct.current_max_latency(), 2);
    assert!(renderer_direct.readback().is_err());
    renderer_direct.set_in_modal_loop(true);
    assert!(renderer_direct.will_reconfigure_on_resize(160, 120));

    let atlas = TestAtlas::new(32, 1);
    let quads = [EffectQuad::solid(
        [8.0, 8.0, 48.0, 32.0],
        [4.0; 4],
        rgba8_premul_linear(59, 130, 246, 255),
        0,
        0,
    )];
    let bds = [BackdropBlurItem {
        rect: [12.0, 12.0, 40.0, 30.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    }];
    let items = [
        RenderBatch::Quads { start: 0, count: 1 },
        RenderBatch::BackdropBlur(0),
    ];
    let pkt = FramePacket {
        viewport_px: [128, 96],
        clear_color_linear: hex_linear(CANVAS_BG_HEX),
        generation: 1,
        quads: &quads,
        backdrop_blurs: &bds,
        items: &items,
        ..FramePacket::empty()
    };

    let s_skip = renderer_direct.render_frame(&pkt, &atlas).expect("skip");
    assert!(s_skip.skipped);
    let s_sub = renderer_direct
        .render_first_frame(&pkt, &atlas)
        .expect("suboptimal + out-of-date");
    assert!(!s_sub.skipped);
    assert_eq!(renderer_direct.swapchain_recreate_count(), 2);

    renderer_direct.resize(128, 96).expect("noop resize");
    assert_eq!(renderer_direct.resize_buffers_count(), 0);
    renderer_direct.resize(160, 120).expect("actual resize");
    assert_eq!(renderer_direct.resize_buffers_count(), 1);
    let pkt_resized = FramePacket {
        viewport_px: [160, 120],
        ..pkt
    };
    let _ = renderer_direct
        .render_frame(&pkt_resized, &atlas)
        .expect("post resize");
    renderer_direct.trim_idle_resources().expect("trim pres");

    let no_dst_usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
    let mut renderer_blit = VulkanRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        Ok(Box::new(MockVulkanPresenter::new(
            Arc::clone(c),
            128,
            96,
            vk::Format::R8G8B8A8_SRGB,
            no_dst_usage,
        )?))
    })
    .expect("no transfer dst/src presenter");
    let _ = renderer_blit
        .render_frame(&pkt, &atlas)
        .expect("intermediate offscreen + shader blit");
    renderer_blit.resize(192, 144).expect("resize blit");
    let pkt_192 = FramePacket {
        viewport_px: [192, 144],
        ..pkt
    };
    let _ = renderer_blit
        .render_frame(&pkt_192, &atlas)
        .expect("resized offscreen + shader blit");

    let copy_only_usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::SAMPLED;
    let mut renderer_copy = VulkanRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        Ok(Box::new(MockVulkanPresenter::new(
            Arc::clone(c),
            128,
            96,
            vk::Format::R8G8B8A8_SRGB,
            copy_only_usage,
        )?))
    })
    .expect("copy only presenter");
    let _ = renderer_copy
        .render_frame(&pkt, &atlas)
        .expect("intermediate offscreen + copy_image");

    let pkt_quad_only = FramePacket {
        backdrop_blurs: &[],
        items: &items[..1],
        ..pkt
    };
    let _ = renderer_blit
        .render_frame(&pkt_quad_only, &atlas)
        .expect("direct swapchain + clear");
    renderer_blit.set_frame_damage(RenderDamage::Partial([0, 0, 64, 48]));
    let _ = renderer_blit
        .render_frame(&pkt_quad_only, &atlas)
        .expect("partial clear");
    let pkt_root_bd = FramePacket {
        items: &items[1..2],
        ..pkt
    };
    let _ = renderer_blit
        .render_frame(&pkt_root_bd, &atlas)
        .expect("root bd populate on shader blit");
    renderer_blit.set_frame_damage(RenderDamage::Partial([0, 0, 64, 48]));
    let _ = renderer_blit
        .render_frame(&pkt_root_bd, &atlas)
        .expect("root bd hit on shader blit");
    renderer_copy.set_frame_damage(RenderDamage::Partial([0, 0, 64, 48]));
    let _ = renderer_copy
        .render_frame(&pkt_quad_only, &atlas)
        .expect("partial copy dst");

    let mut renderer_faults = VulkanRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        let mut p = MockVulkanPresenter::new(
            Arc::clone(c),
            128,
            96,
            vk::Format::B8G8R8A8_SRGB,
            full_usage,
        )?;
        p.acquire_queue.push_back(MockAcquireMode::Ready(false));
        p.acquire_queue.push_back(MockAcquireMode::DeviceLost);
        p.acquire_queue.push_back(MockAcquireMode::Err);
        Ok(Box::new(p))
    })
    .expect("fault presenter");
    assert!(renderer_faults.render_frame(&pkt, &atlas).is_ok());
    assert!(renderer_faults.render_frame(&pkt, &atlas).is_err());
    assert!(renderer_faults.render_frame(&pkt, &atlas).is_err());

    let mut renderer_err_pres = VulkanRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        let mut p = MockVulkanPresenter::new(
            Arc::clone(c),
            128,
            96,
            vk::Format::R8G8B8A8_SRGB,
            no_dst_usage,
        )?;
        p.present_err = true;
        p.resize_err = true;
        p.recreate_err = true;
        Ok(Box::new(p))
    })
    .expect("err presenter");
    assert!(renderer_err_pres.resize(160, 120).is_err());
    assert!(renderer_err_pres.render_frame(&pkt, &atlas).is_err());
}

#[test]
fn vulkan_renderer_all_9_pipelines_readback_caches_damage_and_faults() {
    let mut renderer =
        VulkanRenderer::new_headless_with_capacity(96, 96, 128, 128, BackendMode::Auto)
            .expect("headless");
    let _ = renderer.has_unified_memory();
    let _ = renderer.context();
    assert!(renderer.surface_capacity_dimensions().is_none());
    let tel0 = renderer.gpu_telemetry();
    assert_eq!(tel0.command_allocators, 3);
    assert_eq!(renderer.last_gpu_time_us_opt(), None);
    assert_eq!(renderer.flush_gpu_and_read_time_us(), None);

    let mut atlas = TestAtlas::new(32, 2);
    let mask_pixels = vec![255u8; 8 * 8];
    let (m_page, mx, my, mw, mh) = atlas
        .alloc_upload(AtlasKind::Mask, 8, 8, &mask_pixels)
        .expect("mask alloc");
    let color_pixels = [32u8, 200u8, 120u8, 255u8].repeat(4 * 4);
    let (c_page, cx, cy, cw, ch) = atlas
        .alloc_upload(AtlasKind::Color, 4, 4, &color_pixels)
        .expect("color alloc");

    let inv_a = 1.0 / f32::from(atlas.page_size());
    let small_img = Arc::new(DecodedImage::from_srgb_rgba8(
        4,
        4,
        [240u8, 120u8, 40u8, 255u8].repeat(16),
    ));
    let large_img = Arc::new(DecodedImage::from_srgb_rgba8(
        130,
        130,
        [40u8, 180u8, 240u8, 255u8].repeat(130 * 130),
    ));
    let zero_img = Arc::new(DecodedImage {
        width: 0,
        height: 0,
        pixels: Bytes::new(),
    });
    let images = [
        (ResourceId(10), small_img),
        (ResourceId(11), large_img),
        (ResourceId(12), zero_img),
    ];

    let clips = [
        GpuClipEntry {
            rect: [0.0, 0.0, 200.0, 200.0],
            radii: [0.0; 4],
            parent: -1,
            motion_id: 0,
            pad: [0; 2],
        },
        GpuClipEntry {
            rect: [10.0, 10.0, 180.0, 180.0],
            radii: [8.0; 4],
            parent: 0,
            motion_id: 0,
            pad: [0; 2],
        },
    ];
    let motions = [
        GpuMotionSlot::IDENTITY,
        motion_translation_opacity(4.0, 2.0, 0.85),
    ];

    let mut grad_quad = EffectQuad::solid(
        [16.0, 16.0, 64.0, 48.0],
        [6.0; 4],
        rgba8_premul_linear(30, 60, 120, 255),
        1,
        0,
    );
    grad_quad.fills[1] = rgba8_premul_linear(120, 60, 30, 255);
    grad_quad.border_shadow[0] = rgba8_premul_linear(220, 220, 240, 255);
    grad_quad.border_shadow[1] = rgba8_premul_linear(0, 0, 0, 160);
    grad_quad.metrics = [1.5, 6.0, 1.0, 0.5, 0.0, 2.0];
    grad_quad.meta[3] = 1;

    let quads = [
        EffectQuad::solid(
            [12.0, 12.0, 120.0, 120.0],
            [0.0; 4],
            rgba8_premul_linear(32, 48, 80, 255),
            0,
            0,
        ),
        grad_quad,
        EffectQuad::solid(
            [80.0, 80.0, 40.0, 40.0],
            [4.0; 4],
            rgba8_premul_linear(200, 80, 80, 255),
            0,
            1,
        ),
    ];
    let tex_quads = [
        TexQuad {
            rect: [20.0, 70.0, 16.0, 16.0],
            uv: [
                mx as f32 * inv_a,
                my as f32 * inv_a,
                (mx + mw) as f32 * inv_a,
                (my + mh) as f32 * inv_a,
            ],
            color: [1.0, 1.0, 1.0, 1.0],
            radii: [0.0; 4],
            meta: [1, 0, TexQuad::MODE_MASK, 0],
        },
        TexQuad {
            rect: [42.0, 70.0, 16.0, 16.0],
            uv: [
                cx as f32 * inv_a,
                cy as f32 * inv_a,
                (cx + cw) as f32 * inv_a,
                (cy + ch) as f32 * inv_a,
            ],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_COLOR, 0],
        },
        TexQuad {
            rect: [64.0, 70.0, 16.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [2.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexQuad {
            rect: [86.0, 70.0, 20.0, 20.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 1, TexQuad::MODE_IMAGE, 0],
        },
    ];
    let chart = CanvasDrawItem {
        clip_id: 0,
        motion_id: 0,
        bounds: [120.0, 20.0, 40.0, 40.0],
        tess: Arc::new(TessellatedCanvas {
            vertices: vec![
                GpuCanvasVertex {
                    pos: [120.0, 20.0],
                    color: [0.2, 0.9, 0.4, 1.0],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                    meta_idx: 0,
                },
                GpuCanvasVertex {
                    pos: [160.0, 20.0],
                    color: [0.2, 0.9, 0.4, 1.0],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                    meta_idx: 0,
                },
                GpuCanvasVertex {
                    pos: [140.0, 60.0],
                    color: [0.2, 0.9, 0.4, 1.0],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                    meta_idx: 0,
                },
            ],
            indices: vec![0, 1, 2],
            glows: Vec::new(),
            bounds: [120.0, 20.0, 40.0, 40.0],
        }),
    };
    let canvas_glows = [GpuCanvasGlow {
        bounds: [130.0, 30.0, 150.0, 50.0],
        color: [0.2, 0.9, 0.4, 0.8],
        geom_a: [140.0, 40.0, 0.0, 0.0],
        falloff: [2.0, 8.0, 0.6, 0.2],
        clip_id: 0,
        motion_id: 0,
        max_r: 8.0,
        ..Default::default()
    }];
    let brand_loaders = [GpuBrandLoader {
        rect: [140.0, 120.0, 32.0, 32.0],
        opacity: 1.0,
        clip_id: 0,
        motion_id: 0,
        variant: 0,
    }];
    let backdrops = [
        BackdropBlurItem {
            rect: [16.0, 16.0, 60.0, 40.0],
            radii: [4.0; 4],
            blur_px: 4.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        },
        BackdropBlurItem {
            rect: [24.0, 90.0, 80.0, 40.0],
            radii: [6.0; 4],
            blur_px: 10.0,
            clip_id: 1,
            motion_id: 1,
            pad: 0,
        },
        BackdropBlurItem {
            rect: [120.0, 90.0, 50.0, 40.0],
            radii: [6.0; 4],
            blur_px: 10.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        },
    ];
    let items = [
        RenderBatch::Quads { start: 0, count: 1 },
        RenderBatch::BackdropBlur(0),
        RenderBatch::Quads { start: 1, count: 1 },
        RenderBatch::TexQuads {
            start: 0,
            count: 1,
            source: TexSource::Atlas(m_page),
        },
        RenderBatch::TexQuads {
            start: 1,
            count: 1,
            source: TexSource::Atlas(c_page),
        },
        RenderBatch::TexQuads {
            start: 2,
            count: 1,
            source: TexSource::Image(0),
        },
        RenderBatch::TexQuads {
            start: 3,
            count: 1,
            source: TexSource::Image(1),
        },
        RenderBatch::PushLayer {
            bounds: [0.0, 0.0, 200.0, 180.0],
            opacity: 0.6,
            clip_id: 0,
            motion_id: 0,
        },
        RenderBatch::PushLayer {
            bounds: [0.0, 0.0, 200.0, 180.0],
            opacity: 0.8,
            clip_id: 1,
            motion_id: 1,
        },
        RenderBatch::Quads { start: 2, count: 1 },
        RenderBatch::TexQuads {
            start: 0,
            count: 1,
            source: TexSource::Atlas(m_page),
        },
        RenderBatch::Canvas(0),
        RenderBatch::BackdropBlur(1),
        RenderBatch::BackdropBlur(2),
        RenderBatch::PopLayer,
        RenderBatch::PopLayer,
        RenderBatch::PushLayer {
            bounds: [0.0, 0.0, 200.0, 180.0],
            opacity: 0.0,
            clip_id: 0,
            motion_id: 0,
        },
        RenderBatch::Quads { start: 0, count: 1 },
        RenderBatch::PopLayer,
        RenderBatch::Canvas(0),
        RenderBatch::CanvasGlows { start: 0, count: 1 },
        RenderBatch::BrandLoaders { start: 0, count: 1 },
        RenderBatch::BackdropBlur(1),
    ];

    let pkt = FramePacket {
        viewport_px: [200, 180],
        clear_color_linear: hex_linear(CANVAS_BG_HEX),
        generation: 1,
        clips: &clips,
        motion_slots: &motions,
        quads: &quads,
        tex_quads: &tex_quads,
        canvases: &[chart],
        canvas_glows: &canvas_glows,
        brand_loaders: &brand_loaders,
        backdrop_blurs: &backdrops,
        images: &images,
        items: &items,
        ..FramePacket::empty()
    };

    let stats1 = renderer
        .render_first_frame(&pkt, &atlas)
        .expect("first frame");
    assert!(!stats1.skipped);
    assert!(renderer.completed_fence() >= 1);
    let flushed = renderer.flush_gpu_and_read_time_us();
    assert_eq!(renderer.last_gpu_time_us_opt(), flushed);
    if let Some(us) = flushed {
        assert!(us.is_finite() && us >= 0.0);
    }
    assert!(renderer.batch_rebuilds() == 1);
    assert!(renderer.kawase_pass_count() >= 3);
    assert!(renderer.backdrop_copy_count() >= 2);
    assert!(renderer.aux_alloc_generation() >= 1);
    assert!(renderer.backdrop_capacity().is_some());
    assert_eq!(renderer.image_atlas_page_count(), 1);
    assert_eq!(renderer.image_cache_len(), 2);
    assert!(renderer.has_cached_image(ResourceId(10)));
    assert!(renderer.has_cached_image(ResourceId(11)));

    let rb1 = renderer.readback().expect("readback");
    assert_eq!((rb1.width, rb1.height), (200, 180));
    let rb_full = renderer.readback_full_target().expect("full target rb");
    assert!(rb_full.width >= 200 && rb_full.height >= 180);

    let mask_px_off = ((78 * 200) + 28) * 4;
    assert!(rb1.pixels[mask_px_off] > 180);

    let bd_world = backdrop_world_rect(&backdrops[1], &pkt);
    assert!(bd_world[2] > 0.0 && bd_world[3] > 0.0);
    let expanded = expand_rect_over_backdrops([20, 90, 20, 20], &backdrops, &pkt, (200, 180));
    assert!(matches!(
        expanded,
        RenderDamage::Partial(_) | RenderDamage::Full
    ));
    assert!(matches!(
        expand_rect_over_backdrops([0, 0, 10, 10], &[], &pkt, (200, 180)),
        RenderDamage::Partial(_)
    ));
    let hidden_slots = [
        GpuMotionSlot::IDENTITY,
        GpuMotionSlot {
            params: [0.0, 0.0, 0.0, 0.0],
            ..GpuMotionSlot::IDENTITY
        },
    ];
    let hidden_bd = [BackdropBlurItem {
        rect: [0.0, 0.0, 60.0, 60.0],
        radii: [4.0; 4],
        blur_px: 32.0,
        clip_id: 0,
        motion_id: 1,
        pad: 0,
    }];
    let hidden_pkt = FramePacket {
        motion_slots: &hidden_slots,
        backdrop_blurs: &hidden_bd,
        ..FramePacket::empty()
    };
    assert_eq!(
        expand_rect_over_backdrops([4, 4, 10, 10], &hidden_bd, &hidden_pkt, (200, 180)),
        RenderDamage::Partial([4, 4, 10, 10])
    );

    let pkt2 = FramePacket {
        generation: 2,
        ..pkt
    };
    let _ = renderer.render_frame(&pkt2, &atlas).expect("root bd hit");

    let mut motions_moved = motions;
    motions_moved[1] = motion_translation_opacity(12.0, 6.0, 0.7);
    let pkt_motion = FramePacket {
        motion_slots: &motions_moved,
        ..pkt2
    };
    let rebuilds_before = renderer.batch_rebuilds();
    renderer.set_frame_damage(RenderDamage::Partial([10, 10, 40, 40]));
    let _ = renderer
        .render_motion_only(&pkt_motion, &atlas)
        .expect("motion only");
    assert_eq!(renderer.batch_rebuilds(), rebuilds_before);
    assert!(renderer.partial_scissor_frames() >= 1);
    assert!(renderer.full_render_frames() >= 2);

    renderer.set_frame_damage(RenderDamage::Empty);
    let s_empty = renderer.render_frame(&pkt2, &atlas).expect("empty dmg");
    assert_eq!(s_empty.draw_calls, 0);

    renderer.set_frame_damage(RenderDamage::Partial([5000, 5000, 10, 10]));
    let s_oob = renderer.render_frame(&pkt2, &atlas).expect("oob dmg");
    assert_eq!(s_oob.draw_calls, 0);

    atlas.drain_dirty_uploads();
    let _ = atlas.alloc_upload(AtlasKind::Mask, 4, 4, &[128u8; 16]);
    let _ = renderer.render_frame(&pkt2, &atlas).expect("dirty rect");

    let _ = atlas.alloc_upload(AtlasKind::Color, 4, 4, &[255u8; 64]);
    let _ = renderer.render_frame(&pkt2, &atlas).expect("epoch replace");

    let mut many_imgs = Vec::with_capacity(520);
    for i in 0..520u32 {
        many_imgs.push((
            ResourceId(1000 + i),
            Arc::new(DecodedImage::from_srgb_rgba8(
                2,
                2,
                [10, 20, 30, 255].repeat(4),
            )),
        ));
    }
    let pkt_many = FramePacket {
        viewport_px: [64, 64],
        clear_color_linear: [0.0, 0.0, 0.0, 0.0],
        generation: 3,
        images: &many_imgs,
        items: &[],
        ..FramePacket::empty()
    };
    let _ = renderer.render_frame(&pkt_many, &atlas).expect("evict");
    assert!(!renderer.has_cached_image(ResourceId(10)));
    assert!(!renderer.has_cached_image(ResourceId(11)));

    let pkt_small_clear = FramePacket {
        viewport_px: [32, 32],
        clear_color_linear: [0.0, 0.0, 0.0, 0.0],
        generation: 4,
        ..FramePacket::empty()
    };
    renderer.set_frame_damage(RenderDamage::Partial([0, 0, 16, 16]));
    let _ = renderer
        .render_frame(&pkt_small_clear, &atlas)
        .expect("transparent partial");
    assert!(renderer.image_cache_len() <= 512);

    renderer.trim_idle_resources().expect("trim idle");

    renderer.tracker_ref().set_fail_on_op(1);
    assert!(renderer.readback().is_err());

    renderer.ring_mut().set_test_faults(true, false);
    assert!(renderer.render_frame(&pkt_small_clear, &atlas).is_err());
    renderer.ring_mut().set_test_faults(false, true);
    assert!(renderer.render_frame(&pkt_small_clear, &atlas).is_err());
    renderer.ring_mut().set_test_faults(false, false);

    let empty_atlas = EmptyAtlas;
    assert_eq!(empty_atlas.current_seq(), 0);
    assert_eq!(empty_atlas.page_size(), 64);
    assert_eq!(empty_atlas.page_count(), 0);
    assert!(empty_atlas.page_ref(0).is_none());
    let mut dirty_hits = 0usize;
    assert!(
        empty_atlas
            .for_each_dirty_rect_since(0, &mut |_| dirty_hits += 1)
            .is_some()
    );
    assert_eq!(dirty_hits, 0);

    let warm_us = bench_vulkan_warm_pipeline_cache_init_us(1);
    let rb_us = bench_vulkan_first_frame_with_readback_us(1);
    assert!(warm_us.is_finite() && warm_us >= 0.0);
    assert!(rb_us.is_finite() && rb_us >= 0.0);
    const { assert!(AUX_TARGET_QUANTUM > 0) };
}

struct SwayTestGuard {
    child: Option<std::process::Child>,
    dir: Option<tempfile::TempDir>,
    prev_xdg: Option<std::ffi::OsString>,
    prev_wayland: Option<std::ffi::OsString>,
}

impl Drop for SwayTestGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        unsafe {
            match self.prev_xdg.take() {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
            match self.prev_wayland.take() {
                Some(v) => std::env::set_var("WAYLAND_DISPLAY", v),
                None => std::env::remove_var("WAYLAND_DISPLAY"),
            }
        }
        drop(self.dir.take());
    }
}

struct TestWaylandState {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
}

delegate_noop!(TestWaylandState: ignore wl_compositor::WlCompositor);
delegate_noop!(TestWaylandState: ignore wl_surface::WlSurface);
delegate_noop!(TestWaylandState: ignore xdg_toplevel::XdgToplevel);

impl Dispatch<wl_registry::WlRegistry, ()> for TestWaylandState {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(reg.bind(name, version.min(4), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(reg.bind(name, version.min(2), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for TestWaylandState {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for TestWaylandState {
    fn event(
        _: &mut Self,
        xs: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xs.ack_configure(serial);
        }
    }
}

#[test]
fn vulkan_wayland_surface_swapchain_and_resize() {
    let _guard = if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let child = std::process::Command::new("sway")
            .args(["-c", "/dev/null"])
            .env("XDG_RUNTIME_DIR", tmp.path())
            .env("WLR_BACKENDS", "headless")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_RENDERER", "pixman")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn headless sway");
        let sock = tmp.path().join("wayland-1");
        let start = Instant::now();
        while !sock.exists() && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(sock.exists());
        let prev_xdg = std::env::var_os("XDG_RUNTIME_DIR");
        let prev_wayland = std::env::var_os("WAYLAND_DISPLAY");
        unsafe {
            std::env::set_var("XDG_RUNTIME_DIR", tmp.path());
            std::env::set_var("WAYLAND_DISPLAY", "wayland-1");
        }
        Some(SwayTestGuard {
            child: Some(child),
            dir: Some(tmp),
            prev_xdg,
            prev_wayland,
        })
    } else {
        None
    };

    let conn = Connection::connect_to_env().expect("wayland conn");
    let mut eq = conn.new_event_queue::<TestWaylandState>();
    let qh = eq.handle();
    let mut state = TestWaylandState {
        compositor: None,
        wm_base: None,
    };
    let _reg = conn.display().get_registry(&qh, ());
    eq.roundtrip(&mut state).expect("registry roundtrip");
    let comp = state.compositor.as_ref().expect("wl_compositor");
    let wm = state.wm_base.as_ref().expect("xdg_wm_base");
    let surf = comp.create_surface(&qh, ());
    let xdg_surf = wm.get_xdg_surface(&surf, &qh, ());
    let _toplevel = xdg_surf.get_toplevel(&qh, ());
    surf.commit();
    eq.roundtrip(&mut state).expect("toplevel roundtrip");

    let disp_ptr = NonNull::new(conn.backend().display_ptr().cast::<c_void>()).expect("disp ptr");
    let surf_ptr = NonNull::new(surf.id().as_ptr().cast::<c_void>()).expect("surf ptr");

    let (ctx, raw_surf) = acquire_shared_context_for_wayland(BackendMode::Auto, disp_ptr, surf_ptr)
        .expect("acquire wayland vk ctx");
    assert!(ctx.is_alive());
    assert_ne!(raw_surf, vk::SurfaceKHR::null());
    let direct_surf = create_wayland_vk_surface(
        &ctx.wayland_surface_fn,
        ctx.supports_wayland_surface,
        disp_ptr,
        surf_ptr,
    )
    .expect("create wayland vk surface");
    assert_ne!(direct_surf, vk::SurfaceKHR::null());
    assert!(create_wayland_vk_surface(&ctx.wayland_surface_fn, false, disp_ptr, surf_ptr).is_err());
    unsafe {
        ctx.surface_fn.destroy_surface(direct_surf, None);
        ctx.surface_fn.destroy_surface(raw_surf, None);
    }

    let mut renderer = VulkanRenderer::new_for_wayland_handles(
        disp_ptr,
        surf_ptr,
        160,
        120,
        BackendMode::Auto,
        false,
    )
    .expect("wayland renderer");
    assert!(!renderer.supports_translucent_surface());
    assert!(!renderer.will_reconfigure_on_resize(160, 120));
    assert!(renderer.will_reconfigure_on_resize(200, 150));
    renderer.set_in_modal_loop(true);
    assert!(renderer.will_reconfigure_on_resize(220, 160));
    renderer.set_in_modal_loop(false);
    assert_eq!(renderer.surface_capacity_dimensions(), Some((160, 120)));
    assert!(renderer.current_max_latency() >= 1);

    let atlas = TestAtlas::new(32, 1);
    let quads = [EffectQuad::solid(
        [10.0, 10.0, 60.0, 40.0],
        [4.0; 4],
        rgba8_premul_linear(80, 140, 220, 255),
        0,
        0,
    )];
    let bds = [BackdropBlurItem {
        rect: [20.0, 20.0, 50.0, 30.0],
        radii: [4.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    }];
    let items = [
        RenderBatch::Quads { start: 0, count: 1 },
        RenderBatch::BackdropBlur(0),
    ];
    let pkt = FramePacket {
        viewport_px: [160, 120],
        clear_color_linear: hex_linear(CANVAS_BG_HEX),
        generation: 1,
        quads: &quads,
        backdrop_blurs: &bds,
        items: &items,
        ..FramePacket::empty()
    };
    let s1 = renderer
        .render_first_frame(&pkt, &atlas)
        .expect("wayland first frame");
    assert!(!s1.skipped);
    eq.roundtrip(&mut state).expect("post first present");

    renderer.resize(0, 0).expect("wayland clamped resize");
    let s_clamped = renderer.render_frame(&pkt, &atlas).expect("wayland 1x1");
    assert!(!s_clamped.skipped);

    renderer.resize(200, 150).expect("wayland resize");
    renderer.resize(200, 150).expect("wayland noop resize");
    let pkt2 = FramePacket {
        viewport_px: [200, 150],
        generation: 2,
        ..pkt
    };
    let s2 = renderer
        .render_frame(&pkt2, &atlas)
        .expect("wayland resized frame");
    assert!(!s2.skipped);
    assert_eq!(renderer.resize_buffers_count(), 2);
    renderer.trim_idle_resources().expect("wayland trim");
    drop(renderer);

    let (ctx2, surf2) = acquire_shared_context_for_wayland(BackendMode::Auto, disp_ptr, surf_ptr)
        .expect("second wayland surface");
    let mut pres =
        VulkanSwapchainPresenter::new(Arc::clone(&ctx2), surf2, 128, 96, true, true).expect("pres");
    assert_eq!(pres.active_dimensions(), (128, 96));
    assert!(pres.image_count() >= 1);
    assert_eq!(pres.swapchain_recreate_count(), 0);
    pres.recreate().expect("recreate");
    assert_eq!(pres.swapchain_recreate_count(), 1);
    assert!(pres.resize(0, 0).expect("zero resize"));
    assert!(matches!(
        pres.acquire(vk::Semaphore::null()),
        Ok(PresentAcquire::Skip)
    ));
    assert!(pres.resize(128, 96).expect("restore resize"));
    assert_eq!(pres.resize_buffers_count(), 2);
    drop(pres);
}

#[test]
fn vulkan_renderer_partial_damage_culling_caches_and_edge_paths() {
    let mut renderer = VulkanRenderer::new_headless(220, 200, BackendMode::Auto).expect("headless");
    let mut atlas = TestAtlas::new(32, 2);
    let (m_page, mx, my, mw, mh) = atlas
        .alloc_upload(AtlasKind::Mask, 4, 4, &[255u8; 16])
        .expect("mask");
    let inv_a = 1.0 / f32::from(atlas.page_size());

    let clips = [
        GpuClipEntry {
            rect: [0.0, 0.0, 220.0, 200.0],
            radii: [0.0; 4],
            parent: -1,
            motion_id: 0,
            pad: [0; 2],
        },
        GpuClipEntry {
            rect: [4.0, 4.0, 210.0, 190.0],
            radii: [4.0; 4],
            parent: 0,
            motion_id: 0,
            pad: [0; 2],
        },
        GpuClipEntry {
            rect: [4.0, 4.0, 210.0, 190.0],
            radii: [4.0; 4],
            parent: 0,
            motion_id: 1,
            pad: [0; 2],
        },
    ];
    let motions = [
        GpuMotionSlot::IDENTITY,
        motion_translation_opacity(2.0, 2.0, 0.9),
    ];
    let img = Arc::new(DecodedImage::from_srgb_rgba8(
        4,
        4,
        [200, 100, 50, 255].repeat(16),
    ));
    let images = [(ResourceId(77), img)];

    let mut quads = [
        EffectQuad::solid(
            [10.0, 10.0, 30.0, 30.0],
            [0.0; 4],
            rgba8_premul_linear(50, 90, 140, 255),
            1,
            0,
        ),
        EffectQuad::solid(
            [60.0, 60.0, 20.0, 20.0],
            [0.0; 4],
            rgba8_premul_linear(90, 50, 140, 255),
            0,
            0,
        ),
        EffectQuad::solid(
            [100.0, 100.0, 20.0, 20.0],
            [0.0; 4],
            rgba8_premul_linear(140, 90, 50, 255),
            0,
            0,
        ),
        EffectQuad::solid(
            [140.0, 140.0, 20.0, 20.0],
            [0.0; 4],
            rgba8_premul_linear(60, 140, 90, 255),
            0,
            0,
        ),
        EffectQuad::solid(
            [180.0, 160.0, 20.0, 20.0],
            [0.0; 4],
            rgba8_premul_linear(200, 60, 60, 255),
            0,
            0,
        ),
        EffectQuad::solid(
            [12.0, 12.0, 12.0, 12.0],
            [0.0; 4],
            rgba8_premul_linear(250, 250, 250, 255),
            0,
            0,
        ),
    ];
    let tex_quads = [
        TexQuad {
            rect: [8.0, 8.0, 16.0, 16.0],
            uv: [
                mx as f32 * inv_a,
                my as f32 * inv_a,
                (mx + mw) as f32 * inv_a,
                (my + mh) as f32 * inv_a,
            ],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [1, 0, TexQuad::MODE_MASK, 0],
        },
        TexQuad {
            rect: [160.0, 160.0, 16.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexQuad {
            rect: [12.0, 12.0, 12.0, 12.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexQuad {
            rect: [90.0, 90.0, 12.0, 12.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexQuad {
            rect: [4.0, 4.0, 10.0, 10.0],
            uv: [
                mx as f32 * inv_a,
                my as f32 * inv_a,
                (mx + mw) as f32 * inv_a,
                (my + mh) as f32 * inv_a,
            ],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_MASK, 0],
        },
    ];
    let canvas_glows = [
        GpuCanvasGlow {
            bounds: [4.0, 4.0, 20.0, 20.0],
            color: [0.2, 0.8, 0.5, 0.8],
            geom_a: [12.0, 12.0, 0.0, 0.0],
            falloff: [1.0, 4.0, 0.5, 0.1],
            clip_id: 0,
            motion_id: 0,
            max_r: 4.0,
            ..Default::default()
        },
        GpuCanvasGlow {
            bounds: [170.0, 150.0, 190.0, 170.0],
            color: [0.2, 0.8, 0.5, 0.8],
            geom_a: [180.0, 160.0, 0.0, 0.0],
            falloff: [1.0, 4.0, 0.5, 0.1],
            clip_id: 0,
            motion_id: 0,
            max_r: 4.0,
            ..Default::default()
        },
        GpuCanvasGlow {
            bounds: [100.0, 100.0, 120.0, 120.0],
            color: [0.2, 0.8, 0.5, 0.8],
            geom_a: [110.0, 110.0, 0.0, 0.0],
            falloff: [1.0, 4.0, 0.5, 0.1],
            clip_id: 0,
            motion_id: 0,
            max_r: 4.0,
            ..Default::default()
        },
        GpuCanvasGlow {
            bounds: [140.0, 140.0, 160.0, 160.0],
            color: [0.2, 0.8, 0.5, 0.8],
            geom_a: [150.0, 150.0, 0.0, 0.0],
            falloff: [1.0, 4.0, 0.5, 0.1],
            clip_id: 0,
            motion_id: 0,
            max_r: 4.0,
            ..Default::default()
        },
        GpuCanvasGlow {
            bounds: [6.0, 6.0, 18.0, 18.0],
            color: [0.2, 0.8, 0.5, 0.8],
            geom_a: [12.0, 12.0, 0.0, 0.0],
            falloff: [1.0, 4.0, 0.5, 0.1],
            clip_id: 0,
            motion_id: 0,
            max_r: 4.0,
            ..Default::default()
        },
    ];
    let loaders = [
        GpuBrandLoader {
            rect: [4.0, 4.0, 16.0, 16.0],
            opacity: 1.0,
            clip_id: 0,
            motion_id: 0,
            variant: 0,
        },
        GpuBrandLoader {
            rect: [160.0, 160.0, 16.0, 16.0],
            opacity: 1.0,
            clip_id: 0,
            motion_id: 0,
            variant: 0,
        },
        GpuBrandLoader {
            rect: [100.0, 100.0, 16.0, 16.0],
            opacity: 1.0,
            clip_id: 0,
            motion_id: 0,
            variant: 0,
        },
        GpuBrandLoader {
            rect: [140.0, 140.0, 16.0, 16.0],
            opacity: 1.0,
            clip_id: 0,
            motion_id: 0,
            variant: 0,
        },
        GpuBrandLoader {
            rect: [6.0, 6.0, 12.0, 12.0],
            opacity: 1.0,
            clip_id: 0,
            motion_id: 0,
            variant: 0,
        },
    ];
    let bds = [
        BackdropBlurItem {
            rect: [12.0, 12.0, 40.0, 40.0],
            radii: [4.0; 4],
            blur_px: 4.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        },
        BackdropBlurItem {
            rect: [14.0, 14.0, 40.0, 40.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 1,
            motion_id: 0,
            pad: 0,
        },
        BackdropBlurItem {
            rect: [110.0, 14.0, 40.0, 40.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        },
    ];
    let root_items = [
        RenderBatch::Quads { start: 0, count: 1 },
        RenderBatch::BackdropBlur(0),
        RenderBatch::TexQuads {
            start: 0,
            count: 2,
            source: TexSource::Atlas(m_page),
        },
        RenderBatch::TexQuads {
            start: 1,
            count: 2,
            source: TexSource::Image(0),
        },
        RenderBatch::BackdropBlur(1),
        RenderBatch::CanvasGlows { start: 0, count: 1 },
        RenderBatch::BackdropBlur(2),
    ];

    for step in 0..10u8 {
        quads[0].fills[0][0] = 0.1 + f32::from(step) * 0.05;
        let pkt_cache = FramePacket {
            viewport_px: [220, 200],
            clear_color_linear: [0.2, 0.3, 0.4, 1.0],
            generation: u64::from(step) + 1,
            clips: &clips,
            motion_slots: &motions,
            quads: &quads,
            tex_quads: &tex_quads,
            canvas_glows: &canvas_glows,
            brand_loaders: &loaders,
            backdrop_blurs: &bds,
            images: &images,
            items: &root_items,
            ..FramePacket::empty()
        };
        let _ = renderer
            .render_frame(&pkt_cache, &atlas)
            .expect("bd blur cache populate + evict");
    }
    let pkt_hit = FramePacket {
        viewport_px: [220, 200],
        clear_color_linear: [0.2, 0.3, 0.4, 1.0],
        generation: 11,
        clips: &clips,
        motion_slots: &motions,
        quads: &quads,
        tex_quads: &tex_quads,
        canvas_glows: &canvas_glows,
        brand_loaders: &loaders,
        backdrop_blurs: &bds,
        images: &images,
        items: &root_items,
        ..FramePacket::empty()
    };
    let _ = renderer
        .render_frame(&pkt_hit, &atlas)
        .expect("bd blur cache hit");

    let layer_items = [
        RenderBatch::PushLayer {
            bounds: [0.0, 0.0, 220.0, 200.0],
            opacity: 0.75,
            clip_id: 0,
            motion_id: 0,
        },
        RenderBatch::Quads { start: 0, count: 6 },
        RenderBatch::BackdropBlur(1),
        RenderBatch::BackdropBlur(2),
        RenderBatch::PopLayer,
    ];
    let pkt_layer = FramePacket {
        items: &layer_items,
        generation: 12,
        ..pkt_hit
    };
    let _ = renderer
        .render_frame(&pkt_layer, &atlas)
        .expect("layer blur coalesce");

    let sparse_items = [
        RenderBatch::Quads { start: 0, count: 6 },
        RenderBatch::TexQuads {
            start: 0,
            count: 5,
            source: TexSource::Atlas(m_page),
        },
        RenderBatch::CanvasGlows { start: 0, count: 5 },
        RenderBatch::BrandLoaders { start: 0, count: 5 },
    ];
    let pkt_sparse_opaque = FramePacket {
        viewport_px: [220, 200],
        clear_color_linear: [0.2, 0.4, 0.6, 1.0],
        generation: 13,
        clips: &clips,
        motion_slots: &motions,
        quads: &quads,
        tex_quads: &tex_quads,
        canvas_glows: &canvas_glows,
        brand_loaders: &loaders,
        images: &images,
        items: &sparse_items,
        ..FramePacket::empty()
    };
    renderer.set_frame_damage(RenderDamage::Partial([0, 0, 18, 18]));
    let _ = renderer
        .render_frame(&pkt_sparse_opaque, &atlas)
        .expect("sparse partial opaque clear");

    let pkt_sparse_trans = FramePacket {
        clear_color_linear: [0.1, 0.2, 0.3, 0.5],
        generation: 14,
        ..pkt_sparse_opaque
    };
    renderer.set_frame_damage(RenderDamage::Partial([0, 0, 18, 18]));
    let _ = renderer
        .render_frame(&pkt_sparse_trans, &atlas)
        .expect("sparse partial trans clear");

    atlas.pages[0].size = 64;
    atlas.pages[0].pixels = vec![255u8; 64 * 64];
    atlas.pages[0].epoch += 1;
    let pkt_unclosed = FramePacket {
        viewport_px: [220, 200],
        clear_color_linear: [0.0, 0.0, 0.0, 1.0],
        generation: 15,
        clips: &clips,
        motion_slots: &motions,
        quads: &quads,
        backdrop_blurs: &bds,
        items: &[
            RenderBatch::PushLayer {
                bounds: [0.0, 0.0, 120.0, 120.0],
                opacity: 0.5,
                clip_id: 2,
                motion_id: 1,
            },
            RenderBatch::Quads { start: 0, count: 2 },
            RenderBatch::BackdropBlur(1),
        ],
        ..FramePacket::empty()
    };
    let _ = renderer
        .render_frame(&pkt_unclosed, &atlas)
        .expect("atlas resize replace + unclosed PushLayer");
}

fn read_presented_vk_image_rgba8(
    ctx: &SharedVulkanContext,
    image: vk::Image,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let tracker = Arc::new(GpuMemoryTracker::default());
    let byte_len = u64::from(width) * u64::from(height) * 4;
    let buf = create_buffer(
        &ctx.device,
        &ctx.mem_props,
        &tracker,
        byte_len,
        vk::BufferUsageFlags::TRANSFER_DST,
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
    )
    .expect("readback staging buf");
    let pool_info = vk::CommandPoolCreateInfo::default()
        .flags(vk::CommandPoolCreateFlags::TRANSIENT)
        .queue_family_index(ctx.queue_family_index);
    let pool = unsafe { ctx.device.create_command_pool(&pool_info, None) }.expect("pool");
    let alloc_info = vk::CommandBufferAllocateInfo::default()
        .command_pool(pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    let cmd = unsafe { ctx.device.allocate_command_buffers(&alloc_info) }.expect("cmd")[0];
    let fence = unsafe {
        ctx.device
            .create_fence(&vk::FenceCreateInfo::default(), None)
    }
    .expect("fence");

    let begin =
        vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    unsafe {
        ctx.device.begin_command_buffer(cmd, &begin).expect("begin");
    }
    let mut layout = vk::ImageLayout::PRESENT_SRC_KHR;
    crate::linux::memory::transition_image(
        &ctx.device,
        cmd,
        image,
        &mut layout,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
    );
    let region = [vk::BufferImageCopy::default()
        .buffer_offset(0)
        .buffer_row_length(width)
        .buffer_image_height(height)
        .image_subresource(vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        })
        .image_offset(vk::Offset3D { x: 0, y: 0, z: 0 })
        .image_extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })];
    unsafe {
        ctx.device.cmd_copy_image_to_buffer(
            cmd,
            image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            buf.buffer,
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
        ctx.device.cmd_pipeline_barrier2(cmd, &dep);
        ctx.device.end_command_buffer(cmd).expect("end");
    }
    let cmd_infos = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
    let submits = [vk::SubmitInfo2::default().command_buffer_infos(&cmd_infos)];
    ctx.queue_submit2(&submits, fence).expect("submit");
    unsafe {
        ctx.device
            .wait_for_fences(&[fence], true, 5_000_000_000)
            .expect("wait");
        ctx.device.destroy_fence(fence, None);
        ctx.device.destroy_command_pool(pool, None);
    }
    let ptr = buf.mapped.expect("mapped").as_ptr();
    let raw = unsafe { std::slice::from_raw_parts(ptr.cast_const(), byte_len as usize) };
    raw.to_vec()
}

#[test]
fn vulkan_wayland_surface_disabled_extension_fails_cleanly() {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("ctx");
    let res = create_wayland_vk_surface(
        &ctx.wayland_surface_fn,
        false,
        NonNull::dangling(),
        NonNull::dangling(),
    );
    assert!(res.is_err());
}

#[test]
fn vulkan_uma_motion_only_multi_slot_no_race_and_resize_realloc() {
    let mut renderer = VulkanRenderer::new_headless(64, 64, BackendMode::Software).expect("sw");
    assert!(renderer.has_unified_memory());
    let atlas = TestAtlas::new(32, 1);

    let quads_gen1 = [EffectQuad::solid(
        [4.0, 4.0, 20.0, 20.0],
        [0.0; 4],
        rgba8_premul_linear(230, 30, 30, 255),
        0,
        1,
    )];
    let items_1 = [RenderBatch::Quads { start: 0, count: 1 }];
    let motions_a = [
        GpuMotionSlot::IDENTITY,
        motion_translation_opacity(0.0, 0.0, 1.0),
    ];
    let motions_b = [
        GpuMotionSlot::IDENTITY,
        motion_translation_opacity(2.0, 0.0, 1.0),
    ];
    let motions_c = [
        GpuMotionSlot::IDENTITY,
        motion_translation_opacity(4.0, 0.0, 1.0),
    ];

    let pkt1 = FramePacket {
        viewport_px: [64, 64],
        clear_color_linear: [0.0, 0.0, 0.0, 1.0],
        generation: 1,
        quads: &quads_gen1,
        motion_slots: &motions_a,
        items: &items_1,
        ..FramePacket::empty()
    };
    let _ = renderer.render_frame(&pkt1, &atlas).expect("f1 gen1");

    let pkt1_m1 = FramePacket {
        motion_slots: &motions_b,
        ..pkt1
    };
    let _ = renderer
        .render_motion_only(&pkt1_m1, &atlas)
        .expect("f2 motion_only");

    let pkt1_m2 = FramePacket {
        motion_slots: &motions_c,
        ..pkt1
    };
    let _ = renderer
        .render_motion_only(&pkt1_m2, &atlas)
        .expect("f3 motion_only");

    let quads_gen2 = [EffectQuad::solid(
        [36.0, 36.0, 20.0, 20.0],
        [0.0; 4],
        rgba8_premul_linear(30, 220, 60, 255),
        0,
        0,
    )];
    let pkt2 = FramePacket {
        viewport_px: [64, 64],
        clear_color_linear: [0.0, 0.0, 0.0, 1.0],
        generation: 2,
        quads: &quads_gen2,
        motion_slots: &motions_a,
        items: &items_1,
        ..FramePacket::empty()
    };
    let _ = renderer.render_frame(&pkt2, &atlas).expect("f4 gen2");
    let _ = renderer
        .render_motion_only(&pkt2, &atlas)
        .expect("f5 gen2 motion_only");

    let img = renderer.readback().expect("readback gen2");
    let px_bg = img.pixel_at(14, 14);
    let px_green = img.pixel_at(46, 46);
    assert!(
        px_bg[0] < 8 && px_bg[1] < 8 && px_bg[2] < 8,
        "stale gen1 red leaked into bg: {px_bg:?}"
    );
    assert!(
        px_green[1] > 180 && px_green[0] < 60,
        "expected green quad in gen2, got {px_green:?}"
    );

    let mut many_quads = Vec::with_capacity(400);
    for _ in 0..399 {
        many_quads.push(EffectQuad::solid(
            [0.0, 0.0, 4.0, 4.0],
            [0.0; 4],
            rgba8_premul_linear(10, 10, 10, 255),
            0,
            0,
        ));
    }
    many_quads.push(EffectQuad::solid(
        [10.0, 36.0, 16.0, 16.0],
        [0.0; 4],
        rgba8_premul_linear(40, 120, 240, 255),
        0,
        0,
    ));
    let pkt3 = FramePacket {
        viewport_px: [64, 64],
        clear_color_linear: [0.0, 0.0, 0.0, 1.0],
        generation: 3,
        quads: &many_quads,
        items: &[RenderBatch::Quads {
            start: 0,
            count: many_quads.len() as u32,
        }],
        ..FramePacket::empty()
    };
    let _ = renderer.render_frame(&pkt3, &atlas).expect("f6 grow");
    let _ = renderer
        .render_motion_only(&pkt3, &atlas)
        .expect("f7 grow motion_only");
    let _ = renderer
        .render_motion_only(&pkt3, &atlas)
        .expect("f8 grow motion_only");
    let img_grow = renderer.readback().expect("readback grow");
    let px_blue = img_grow.pixel_at(18, 44);
    assert!(
        px_blue[2] > 200 && px_blue[0] < 80,
        "expected blue quad after realloc, got {px_blue:?}"
    );
}

#[test]
fn vulkan_root_bd_hit_without_transfer_dst_and_transparent_inter_blit() {
    let presented_log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log_for_pres = Arc::clone(&presented_log);
    let src_no_dst = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::TRANSFER_SRC
        | vk::ImageUsageFlags::SAMPLED;
    let mut renderer = VulkanRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        let mut p =
            MockVulkanPresenter::new(Arc::clone(c), 96, 96, vk::Format::R8G8B8A8_SRGB, src_no_dst)?;
        p.presented_log = Some(Arc::clone(&log_for_pres));
        Ok(Box::new(p))
    })
    .expect("src_no_dst presenter");
    let ctx = Arc::clone(renderer.context());
    let atlas = TestAtlas::new(32, 1);

    let bds = [BackdropBlurItem {
        rect: [8.0, 8.0, 80.0, 80.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    }];
    let clear_col = rgba8_premul_linear(210, 60, 40, 255);
    let pkt_no_tail = FramePacket {
        viewport_px: [96, 96],
        clear_color_linear: clear_col,
        generation: 1,
        backdrop_blurs: &bds,
        items: &[RenderBatch::BackdropBlur(0)],
        ..FramePacket::empty()
    };
    let _ = renderer
        .render_frame(&pkt_no_tail, &atlas)
        .expect("root bd populate no tail");
    let _ = renderer
        .render_frame(&pkt_no_tail, &atlas)
        .expect("root bd hit no tail");
    let last_img = *presented_log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .expect("presented image");
    let px_no_tail = read_presented_vk_image_rgba8(&ctx, last_img, 96, 96);
    let idx_bg = ((48 * 96 + 48) * 4) as usize;
    assert!(
        px_no_tail[idx_bg] > 170 && px_no_tail[idx_bg + 1] < 90 && px_no_tail[idx_bg + 3] == 255,
        "expected root_bd_cache shader blit with no tail batches, got {:?}",
        &px_no_tail[idx_bg..idx_bg + 4]
    );

    let green_quad = [EffectQuad::solid(
        [32.0, 32.0, 24.0, 24.0],
        [0.0; 4],
        rgba8_premul_linear(40, 220, 70, 255),
        0,
        0,
    )];
    let pkt_with_tail = FramePacket {
        viewport_px: [96, 96],
        clear_color_linear: clear_col,
        generation: 2,
        quads: &green_quad,
        backdrop_blurs: &bds,
        items: &[
            RenderBatch::BackdropBlur(0),
            RenderBatch::Quads { start: 0, count: 1 },
        ],
        ..FramePacket::empty()
    };
    let _ = renderer
        .render_frame(&pkt_with_tail, &atlas)
        .expect("root bd populate with tail");
    let _ = renderer
        .render_frame(&pkt_with_tail, &atlas)
        .expect("root bd hit with tail");
    let last_img_tail = *presented_log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .expect("presented tail image");
    let px_tail = read_presented_vk_image_rgba8(&ctx, last_img_tail, 96, 96);
    let idx_outer = ((16 * 96 + 16) * 4) as usize;
    let idx_quad = ((44 * 96 + 44) * 4) as usize;
    assert!(
        px_tail[idx_outer] > 170 && px_tail[idx_outer + 1] < 90,
        "expected root_bd_cache shader blit outside tail quad, got {:?}",
        &px_tail[idx_outer..idx_outer + 4]
    );
    assert!(
        px_tail[idx_quad + 1] > 180 && px_tail[idx_quad] < 80,
        "expected tail green quad over root_bd_cache, got {:?}",
        &px_tail[idx_quad..idx_quad + 4]
    );
    drop(renderer);

    let no_transfer = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
    let mut renderer_inter = VulkanRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        Ok(Box::new(MockVulkanPresenter::new(
            Arc::clone(c),
            96,
            96,
            vk::Format::R8G8B8A8_SRGB,
            no_transfer,
        )?))
    })
    .expect("no_transfer presenter");
    let pkt_trans_inter = FramePacket {
        viewport_px: [96, 96],
        clear_color_linear: [0.1, 0.2, 0.3, 0.25],
        generation: 1,
        quads: &green_quad,
        backdrop_blurs: &bds,
        items: &[
            RenderBatch::Quads { start: 0, count: 1 },
            RenderBatch::BackdropBlur(0),
        ],
        ..FramePacket::empty()
    };
    let s_inter = renderer_inter
        .render_frame(&pkt_trans_inter, &atlas)
        .expect("use_inter + !TRANSFER_DST transparent clear");
    assert!(!s_inter.skipped);
}

#[test]
fn vulkan_frosted_translucent_clear_dual_source_partial_scissor_and_fallback() {
    assert_eq!(PSO_COUNT, 8);
    let frosted_bg = rgba8_premul_linear(22, 22, 26, 163);
    let atlas = TestAtlas::new(32, 2);

    let mut r = VulkanRenderer::new_headless(128, 128, BackendMode::Auto).expect("headless");
    assert!(!r.supports_translucent_surface());
    let pkt_clear = FramePacket {
        viewport_px: [128, 128],
        clear_color_linear: frosted_bg,
        generation: 1,
        ..FramePacket::empty()
    };
    let _ = r.render_frame(&pkt_clear, &atlas).expect("clear");
    assert_eq!(r.kawase_pass_count(), 0);
    assert_eq!(r.backdrop_copy_count(), 0);
    assert_eq!(r.backdrop_capacity(), None);
    let rb_clear = r.readback().expect("clear readback");
    let px_clear = rb_clear.pixel_at(64, 64);
    assert!(px_clear[3].abs_diff(163) <= 1);
    assert!(px_clear[0].abs_diff(22) <= 2 && px_clear[2].abs_diff(26) <= 2);

    let bds = [BackdropBlurItem {
        rect: [24.0, 24.0, 80.0, 80.0],
        radii: [16.0; 4],
        blur_px: 32.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    }];
    let bd_items = [RenderBatch::BackdropBlur(0)];
    let pkt_bd = FramePacket {
        viewport_px: [128, 128],
        clear_color_linear: frosted_bg,
        generation: 2,
        backdrop_blurs: &bds,
        items: &bd_items,
        ..FramePacket::empty()
    };
    let _ = r.render_frame(&pkt_bd, &atlas).expect("bd comp");
    assert!(r.kawase_pass_count() >= 2);
    let rb_bd = r.readback().expect("bd readback");
    let px_center = rb_bd.pixel_at(64, 64);
    assert!(px_center[3].abs_diff(163) <= 2);
    assert!(
        px_center[0] <= px_center[3]
            && px_center[1] <= px_center[3]
            && px_center[2] <= px_center[3]
    );
    for d in 0..16u32 {
        let edge_px = rb_bd.pixel_at(24 + d, 24 + d);
        assert!(edge_px[3].abs_diff(163) <= 2 && edge_px[0] >= 18 && edge_px[2] >= 20);
    }

    let pkt_opaque = FramePacket {
        viewport_px: [128, 128],
        clear_color_linear: hex_linear(0x16161A),
        generation: 3,
        backdrop_blurs: &bds,
        items: &bd_items,
        ..FramePacket::empty()
    };
    let _ = r.render_frame(&pkt_opaque, &atlas).expect("opaque bd");
    let rb_opaque = r.readback().expect("opaque readback");
    assert_eq!(rb_opaque.pixel_at(64, 64)[3], 255);

    let mut r_part = VulkanRenderer::new_headless(128, 128, BackendMode::Auto).expect("part");
    let _ = r_part.render_frame(&pkt_clear, &atlas).expect("full");
    let part_quad = [EffectQuad::solid(
        [24.0, 24.0, 12.0, 12.0],
        [0.0; 4],
        rgba8_premul_linear(50, 120, 220, 255),
        0,
        0,
    )];
    let part_items = [RenderBatch::Quads { start: 0, count: 1 }];
    for frame in 2..=6u64 {
        let pkt_part = FramePacket {
            viewport_px: [128, 128],
            clear_color_linear: frosted_bg,
            generation: frame,
            quads: &part_quad,
            items: &part_items,
            ..FramePacket::empty()
        };
        r_part.set_frame_damage(RenderDamage::Partial([16, 16, 32, 32]));
        let _ = r_part.render_frame(&pkt_part, &atlas).expect("partial");
    }
    assert!(r_part.partial_scissor_frames() >= 5);
    let rb_part = r_part.readback().expect("partial readback");
    assert!(rb_part.pixel_at(18, 18)[3].abs_diff(163) <= 1);
    assert_eq!(rb_part.pixel_at(30, 30)[3], 255);

    assert!(
        choose_composite_alpha(
            vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            true,
            false,
        ) == vk::CompositeAlphaFlagsKHR::OPAQUE
    );
    assert!(!presenter_is_translucent(
        true,
        false,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
    ));

    let ctx = acquire_shared_context(BackendMode::Auto).expect("vk ctx");
    let fallback_pso = compile_graphics_pipeline(
        &ctx.device,
        vk::PipelineCache::null(),
        ctx.layouts(),
        default_headless_render_format(),
        false,
        P_BD_COMP,
    )
    .expect("non-dual-src fallback P_BD_COMP");
    unsafe {
        ctx.device.destroy_pipeline(fallback_pso, None);
    }
}
