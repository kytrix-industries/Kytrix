use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::HWND,
    Graphics::{
        Direct3D12::{
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT, ID3D12Device,
            ID3D12PipelineState,
        },
        Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
    },
};

use crate::{
    capacity::BackendMode,
    error::RenderError,
    packet::{
        AtlasDirtyRectRef, AtlasPageRef, AtlasSource, EffectQuad, FramePacket, GpuClipEntry,
        GpuMotionSlot, RenderBatch, RenderDamage,
    },
    windows::{
        device::acquire_shared_context,
        memory::{DescriptorTable, GpuMemoryTracker, TrackedResource, create_committed_texture2d},
        pipeline::{PSO_COUNT, serialize_psos_to_library, try_load_psos_from_library},
        renderer::D3d12Renderer,
        swapchain::{
            D3d12Presenter, DCompSwapChainPresenter, PresentAcquire, SWAPCHAIN_BUFFER_COUNT,
            SwapFrame,
        },
    },
};

struct EmptyAtlas;

impl AtlasSource for EmptyAtlas {
    fn current_seq(&self) -> u64 {
        0
    }

    fn page_size(&self) -> u16 {
        64
    }

    fn page_count(&self) -> usize {
        0
    }

    fn page_ref(&self, _page: u16) -> Option<AtlasPageRef<'_>> {
        None
    }

    fn for_each_dirty_rect_since(
        &self,
        _after_seq: u64,
        _f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()> {
        Some(())
    }
}

struct TranslucentBenchPresenter {
    buffers: Vec<TrackedResource>,
    rtv_slots: [u32; SWAPCHAIN_BUFFER_COUNT],
    active: (u32, u32),
    cap: (u32, u32),
    cursor: usize,
    dirty_present_count: u64,
}

impl TranslucentBenchPresenter {
    fn new(
        device: &ID3D12Device,
        tracker: &Arc<GpuMemoryTracker>,
        descriptors: &mut DescriptorTable,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let mut buffers = Vec::with_capacity(SWAPCHAIN_BUFFER_COUNT);
        let mut rtv_slots = [0u32; SWAPCHAIN_BUFFER_COUNT];
        for slot in &mut rtv_slots {
            let tex = create_committed_texture2d(
                device,
                tracker,
                (width, height),
                DXGI_FORMAT_R8G8B8A8_UNORM,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
                None,
            )?;
            let rtv = descriptors.alloc_rtv()?;
            descriptors.write_rtv(device, rtv, &tex.resource, DXGI_FORMAT_R8G8B8A8_UNORM);
            *slot = rtv;
            buffers.push(tex);
        }
        Ok(Self {
            buffers,
            rtv_slots,
            active: (width, height),
            cap: (width, height),
            cursor: 0,
            dirty_present_count: 0,
        })
    }
}

impl D3d12Presenter for TranslucentBenchPresenter {
    fn active_dimensions(&self) -> (u32, u32) {
        self.active
    }

    #[cfg(test)]
    fn capacity_dimensions(&self) -> (u32, u32) {
        self.cap
    }

    fn buffer_count(&self) -> usize {
        SWAPCHAIN_BUFFER_COUNT
    }

    fn will_reconfigure_on_resize(&self, _width: u32, _height: u32) -> bool {
        false
    }

    fn set_in_modal_loop(&mut self, _in_modal: bool) {}

    fn resize(
        &mut self,
        _device: &ID3D12Device,
        _descriptors: &DescriptorTable,
        _width: u32,
        _height: u32,
    ) -> Result<bool, RenderError> {
        Ok(false)
    }

    fn trim_capacity(
        &mut self,
        _device: &ID3D12Device,
        _descriptors: &DescriptorTable,
    ) -> Result<bool, RenderError> {
        Ok(false)
    }

    fn acquire(&mut self, descriptors: &DescriptorTable) -> PresentAcquire {
        let idx = self.cursor % SWAPCHAIN_BUFFER_COUNT;
        PresentAcquire::Ready(SwapFrame {
            resource: self.buffers[idx].resource.clone(),
            rtv: descriptors.rtv_cpu(self.rtv_slots[idx]),
            back_buffer_index: idx,
            cap: self.cap,
        })
    }

    fn present(&mut self, dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError> {
        if dirty_rect.is_some() {
            self.dirty_present_count += 1;
        }
        self.cursor = self.cursor.wrapping_add(1);
        Ok(true)
    }

    fn supports_dirty_rect_present(&self) -> bool {
        true
    }

    fn is_translucent(&self) -> bool {
        true
    }

    fn swapchain_recreate_count(&self) -> u64 {
        0
    }

    fn resize_buffers_count(&self) -> u64 {
        0
    }

    fn dirty_present_count(&self) -> u64 {
        self.dirty_present_count
    }

    fn current_max_latency(&self) -> u32 {
        1
    }
}

pub fn bench_pso_library_load_all_us(iters: usize) -> f64 {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("d3d12 ctx");
    ctx.psos.wait_all_ready().expect("psos ready");
    let pso_refs: [&ID3D12PipelineState; PSO_COUNT] =
        std::array::from_fn(|i| ctx.psos.try_get(i).expect("pso"));
    let payload = serialize_psos_to_library(&ctx.device, &pso_refs)
        .expect("d3d12 device supports pipeline library");
    let _ = try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload);
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let loaded =
            try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload).expect("load psos");
        black_box(loaded.len());
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

pub fn bench_win32_frosted_resize_within_cap_us(iters: usize) -> f64 {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("d3d12 ctx");
    let tracker = Arc::new(GpuMemoryTracker::default());
    let mut descriptors = DescriptorTable::new(&ctx.device).expect("descriptors");
    let mut pres = DCompSwapChainPresenter::new(
        &ctx,
        &tracker,
        &mut descriptors,
        HWND::default(),
        400,
        300,
        Some(Arc::new(|_| Ok(()))),
    )
    .expect("frosted swapchain");
    let _ = pres
        .resize(&ctx.device, &descriptors, 420, 310)
        .expect("warm");
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for step in 0..50u32 {
            let w = 400 + (step % 10) * 10;
            let h = 300 + (step % 10) * 15;
            let changed = pres
                .resize(&ctx.device, &descriptors, w, h)
                .expect("within-cap resize");
            black_box(changed);
        }
        samples.push(t0.elapsed());
    }
    assert_eq!(pres.resize_buffers_count(), 0);
    assert_eq!(pres.swapchain_recreate_count(), 0);
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

pub fn bench_win32_srgb_premul_resolve_partial_scissor_us(iters: usize) -> f64 {
    let mut renderer =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            let pres = TranslucentBenchPresenter::new(&ctx.device, tracker, desc, 1280, 720)?;
            Ok(Box::new(pres))
        })
        .expect("translucent bench renderer");
    assert!(renderer.supports_translucent_surface());

    let clips = [GpuClipEntry {
        rect: [0.0, 0.0, 1280.0, 720.0],
        parent: -1,
        ..Default::default()
    }];
    let motions = [GpuMotionSlot::IDENTITY];
    let motion_anim = [false];
    let mut quads = Vec::with_capacity(5);
    for i in 0..4u32 {
        quads.push(EffectQuad {
            rect: [8.0 + (i as f32) * 316.0, 40.0, 308.0, 640.0],
            radii: [8.0; 4],
            fills: [[0.00433, 0.00433, 0.00627, 0.54], [0.0; 4]],
            border_shadow: [[0.032, 0.032, 0.032, 0.032], [0.0; 4]],
            metrics: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            meta: [0, 0, 0, 1, 0, 0],
        });
    }
    quads.push(EffectQuad::solid(
        [24.0, 64.0, 180.0, 24.0],
        [4.0; 4],
        [0.012, 0.012, 0.012, 0.012],
        0,
        0,
    ));
    let items = [RenderBatch::Quads {
        start: 0,
        count: quads.len() as u32,
    }];
    let atlas = EmptyAtlas;

    for warm in 0..5u64 {
        if warm == 1 || warm == 2 {
            renderer.set_frame_damage(RenderDamage::Empty);
        } else if warm >= 3 {
            renderer.set_frame_damage(RenderDamage::Partial([20, 60, 192, 32]));
        }
        let pkt = FramePacket {
            viewport_px: [1280, 720],
            clear_color_linear: [0.0; 4],
            generation: warm + 1,
            clips: &clips,
            quads: &quads,
            items: &items,
            motion_slots: &motions,
            motion_affine_animated: &motion_anim,
            ..FramePacket::default()
        };
        let _ = renderer.render_frame(&pkt, &atlas).expect("warm resolve");
    }

    let partial_before = renderer.partial_scissor_frames();
    let dirty_before = renderer.dirty_present_count();
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for i in 0..n {
        let y = 60 + ((i as u32) % 6) * 28;
        quads[4].rect[1] = (y + 4) as f32;
        let pkt = FramePacket {
            viewport_px: [1280, 720],
            clear_color_linear: [0.0; 4],
            generation: 100 + i as u64,
            clips: &clips,
            quads: &quads,
            items: &items,
            motion_slots: &motions,
            motion_affine_animated: &motion_anim,
            ..FramePacket::default()
        };
        renderer.set_frame_damage(RenderDamage::Partial([20, y, 192, 32]));
        let t0 = Instant::now();
        let stats = renderer
            .render_frame(&pkt, &atlas)
            .expect("partial resolve frame");
        black_box(stats.draw_calls);
        samples.push(t0.elapsed());
    }
    assert!(renderer.partial_scissor_frames() > partial_before);
    assert!(renderer.dirty_present_count() > dirty_before);
    assert_eq!(renderer.kawase_pass_count(), 0);
    assert!(atlas.page_ref(0).is_none());
    let _ = renderer.gpu_telemetry();
    renderer.set_in_modal_loop(false);
    let _ = renderer.will_reconfigure_on_resize(1280, 720);
    let _ = renderer.resize(1280, 720);
    let _ = renderer.trim_idle_resources();
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}
