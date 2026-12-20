use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

use ash::vk;

use crate::{
    capacity::BackendMode,
    error::RenderError,
    linux::{
        device::{SharedVulkanContext, acquire_shared_context_direct},
        memory::{
            DescriptorPoolChain, FrameRing, GpuMemoryTracker, SceneGpuBuffers, TrackedImage,
            create_image_2d, fallback_rgba8_format,
        },
    },
};

pub(crate) struct PrewarmedRendererParts {
    pub tracker: Arc<GpuMemoryTracker>,
    pub ring: FrameRing,
    pub scene_bufs: SceneGpuBuffers,
    pub fallback_tex: TrackedImage,
    pub fallback_set: (vk::DescriptorPool, vk::DescriptorSet),
    pub persistent_pools: DescriptorPoolChain,
    pub ctx: Arc<SharedVulkanContext>,
}

unsafe impl Send for PrewarmedRendererParts {}

impl PrewarmedRendererParts {
    pub(crate) fn build(ctx: Arc<SharedVulkanContext>) -> Result<Self, RenderError> {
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
        let (fb_pool, fb_set) = persistent_pools.allocate_set(ctx.layouts().bgl_tex)?;
        let img_info = [vk::DescriptorImageInfo::default()
            .sampler(ctx.sampler)
            .image_view(fallback_tex.view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let write = [vk::WriteDescriptorSet::default()
            .dst_set(fb_set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&img_info)];
        unsafe {
            ctx.device.update_descriptor_sets(&write, &[]);
        }
        let scene_bufs = SceneGpuBuffers::new(
            &ctx.device,
            &ctx.mem_props,
            &tracker,
            ctx.has_unified_memory,
        )?;
        Ok(Self {
            tracker,
            ring,
            scene_bufs,
            fallback_tex,
            fallback_set: (fb_pool, fb_set),
            persistent_pools,
            ctx,
        })
    }
}

struct BootstrapState {
    in_flight: Option<JoinHandle<()>>,
    parts: Option<PrewarmedRendererParts>,
}

static BOOTSTRAP: Mutex<BootstrapState> = Mutex::new(BootstrapState {
    in_flight: None,
    parts: None,
});

pub(crate) fn prewarm_with(
    acquire_ctx: fn() -> Result<Arc<SharedVulkanContext>, RenderError>,
) -> bool {
    let mut guard = BOOTSTRAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.in_flight.is_some() || guard.parts.is_some() {
        return false;
    }
    let handle = thread::Builder::new()
        .name(String::from("kytrix-vulkan-bootstrap"))
        .spawn(move || {
            if let Ok(ctx) = acquire_ctx()
                && let Ok(parts) = PrewarmedRendererParts::build(ctx)
            {
                let mut g = BOOTSTRAP
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.parts = Some(parts);
            }
        })
        .expect("spawn vulkan bootstrap thread");
    guard.in_flight = Some(handle);
    true
}

pub fn prewarm_default_vulkan() {
    let _ = prewarm_with(|| acquire_shared_context_direct(BackendMode::Auto));
}

pub(crate) fn join_bootstrap_if_running() {
    let handle = {
        let mut guard = BOOTSTRAP
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_flight.take()
    };
    if let Some(h) = handle {
        let _ = h.join();
    }
}

pub(crate) fn take_prewarmed_parts(
    ctx: &Arc<SharedVulkanContext>,
) -> Option<PrewarmedRendererParts> {
    join_bootstrap_if_running();
    let mut guard = BOOTSTRAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard
        .parts
        .as_ref()
        .is_some_and(|p| Arc::ptr_eq(&p.ctx, ctx))
    {
        guard.parts.take()
    } else {
        None
    }
}
