use std::sync::Arc;

use ash::vk;

use crate::{
    capacity::surface_err,
    error::RenderError,
    linux::{
        device::{SharedVulkanContext, evict_shared_context},
        memory::{DescriptorPoolChain, FrameRing, MAX_SURFACE_DIM},
    },
};

pub(crate) struct VulkanSwapFrame {
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub image_index: u32,
    pub extent: vk::Extent2D,
    pub usage: vk::ImageUsageFlags,
    pub image_available: vk::Semaphore,
    pub render_finished: vk::Semaphore,
    pub suboptimal: bool,
}

pub(crate) enum PresentAcquire {
    Ready(VulkanSwapFrame),
    Skip,
    OutOfDate,
    #[cfg(test)]
    DeviceLost(String),
}

pub(crate) trait VulkanPresenter: Send {
    fn active_dimensions(&self) -> (u32, u32);
    fn format(&self) -> vk::Format;
    fn image_count(&self) -> usize;
    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool;
    fn set_in_modal_loop(&mut self, in_modal: bool);
    fn resize(&mut self, width: u32, height: u32) -> Result<bool, RenderError>;
    fn acquire(&mut self, image_available: vk::Semaphore) -> Result<PresentAcquire, RenderError>;
    fn present(
        &mut self,
        image_index: u32,
        render_finished: vk::Semaphore,
        acquired_suboptimal: bool,
    ) -> Result<bool, RenderError>;
    fn recreate(&mut self) -> Result<(), RenderError>;
    fn is_translucent(&self) -> bool {
        false
    }
    fn swapchain_recreate_count(&self) -> u64;
    fn resize_buffers_count(&self) -> u64;
    fn current_max_latency(&self) -> u32;
}

pub(crate) fn choose_surface_format(
    formats: &[vk::SurfaceFormatKHR],
) -> Result<vk::SurfaceFormatKHR, RenderError> {
    for target in [vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_SRGB] {
        if let Some(found) = formats
            .iter()
            .copied()
            .find(|f| f.format == target && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR)
        {
            return Ok(found);
        }
    }
    Err(surface_err(
        "no supported B8G8R8A8_SRGB or R8G8B8A8_SRGB Wayland surface format",
    ))
}

pub(crate) fn choose_present_mode(
    modes: &[vk::PresentModeKHR],
    low_lat: bool,
) -> vk::PresentModeKHR {
    if low_lat && modes.contains(&vk::PresentModeKHR::MAILBOX) {
        return vk::PresentModeKHR::MAILBOX;
    }
    if modes.contains(&vk::PresentModeKHR::FIFO) {
        return vk::PresentModeKHR::FIFO;
    }
    modes.first().copied().unwrap_or(vk::PresentModeKHR::FIFO)
}

pub(crate) fn choose_composite_alpha(
    supported: vk::CompositeAlphaFlagsKHR,
    frosted_backdrop: bool,
    supports_dual_src_blend: bool,
) -> vk::CompositeAlphaFlagsKHR {
    if frosted_backdrop && supports_dual_src_blend {
        if supported.contains(vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED) {
            return vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED;
        }
        if supported.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) {
            return vk::CompositeAlphaFlagsKHR::OPAQUE;
        }
        if supported.contains(vk::CompositeAlphaFlagsKHR::INHERIT) {
            return vk::CompositeAlphaFlagsKHR::INHERIT;
        }
        return vk::CompositeAlphaFlagsKHR::OPAQUE;
    }
    for candidate in [
        vk::CompositeAlphaFlagsKHR::OPAQUE,
        vk::CompositeAlphaFlagsKHR::INHERIT,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
    ] {
        if supported.contains(candidate) {
            return candidate;
        }
    }
    vk::CompositeAlphaFlagsKHR::OPAQUE
}

pub(crate) fn presenter_is_translucent(
    frosted_backdrop: bool,
    supports_dual_src_blend: bool,
    composite_alpha: vk::CompositeAlphaFlagsKHR,
) -> bool {
    frosted_backdrop
        && supports_dual_src_blend
        && composite_alpha == vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
}

pub(crate) fn compute_swapchain_extent(
    caps: &vk::SurfaceCapabilitiesKHR,
    requested: (u32, u32),
) -> Option<vk::Extent2D> {
    if caps.max_image_extent.width == 0 || caps.max_image_extent.height == 0 {
        return None;
    }
    if (requested.0 == 0 || requested.1 == 0)
        && (caps.min_image_extent.width == 0 || caps.min_image_extent.height == 0)
    {
        return None;
    }
    let min_w = caps.min_image_extent.width.max(1);
    let max_w = caps.max_image_extent.width.max(min_w);
    let w = requested.0.clamp(min_w, max_w).min(MAX_SURFACE_DIM);
    let min_h = caps.min_image_extent.height.max(1);
    let max_h = caps.max_image_extent.height.max(min_h);
    let h = requested.1.clamp(min_h, max_h).min(MAX_SURFACE_DIM);
    Some(vk::Extent2D {
        width: w,
        height: h,
    })
}

pub(crate) fn compute_swapchain_usage(supported: vk::ImageUsageFlags) -> vk::ImageUsageFlags {
    vk::ImageUsageFlags::COLOR_ATTACHMENT
        | (supported & (vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC))
}

pub(crate) fn compute_min_image_count(caps: &vk::SurfaceCapabilitiesKHR) -> u32 {
    if caps.max_image_count > 0 {
        let hi = caps.max_image_count.max(caps.min_image_count);
        3u32.clamp(caps.min_image_count, hi)
    } else {
        3u32.max(caps.min_image_count)
    }
}

pub(crate) fn classify_acquire_result(
    res: Result<(u32, bool), vk::Result>,
) -> Result<Option<(u32, bool)>, vk::Result> {
    match res {
        Ok((idx, suboptimal)) => Ok(Some((idx, suboptimal))),
        Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) fn classify_present_result(
    res: Result<bool, vk::Result>,
    acquired_suboptimal: bool,
) -> Result<bool, RenderError> {
    match res {
        Ok(suboptimal) => Ok(suboptimal || acquired_suboptimal),
        Err(vk::Result::ERROR_OUT_OF_DATE_KHR | vk::Result::SUBOPTIMAL_KHR) => Ok(true),
        Err(err) => Err(surface_err(err)),
    }
}

pub(crate) fn acquire_with_recovery(
    pres: &mut dyn VulkanPresenter,
    ring: &mut FrameRing,
    persistent_pools: &DescriptorPoolChain,
    image_available: vk::Semaphore,
) -> Result<Option<VulkanSwapFrame>, RenderError> {
    match pres.acquire(image_available)? {
        PresentAcquire::Ready(frame) => Ok(Some(frame)),
        PresentAcquire::Skip => Ok(None),
        PresentAcquire::OutOfDate => {
            ring.drain(Some(persistent_pools));
            pres.recreate()?;
            match pres.acquire(image_available)? {
                PresentAcquire::Ready(frame) => Ok(Some(frame)),
                PresentAcquire::Skip | PresentAcquire::OutOfDate => Ok(None),
                #[cfg(test)]
                PresentAcquire::DeviceLost(msg) => Err(surface_err(msg)),
            }
        }
        #[cfg(test)]
        PresentAcquire::DeviceLost(msg) => Err(surface_err(msg)),
    }
}

pub(crate) struct VulkanSwapchainPresenter {
    surface: vk::SurfaceKHR,
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    image_views: Vec<vk::ImageView>,
    render_finished_sems: Vec<vk::Semaphore>,
    format: vk::Format,
    color_space: vk::ColorSpaceKHR,
    usage: vk::ImageUsageFlags,
    present_mode: vk::PresentModeKHR,
    composite_alpha: vk::CompositeAlphaFlagsKHR,
    frosted_backdrop: bool,
    active: (u32, u32),
    extent: vk::Extent2D,
    in_modal_loop: bool,
    swapchain_recreate_count: u64,
    resize_buffers_count: u64,
    ctx: Arc<SharedVulkanContext>,
}

unsafe impl Send for VulkanSwapchainPresenter {}

impl VulkanSwapchainPresenter {
    pub(crate) fn new(
        ctx: Arc<SharedVulkanContext>,
        surface: vk::SurfaceKHR,
        width: u32,
        height: u32,
        low_lat: bool,
        frosted_backdrop: bool,
    ) -> Result<Self, RenderError> {
        let formats = unsafe {
            ctx.surface_fn
                .get_physical_device_surface_formats(ctx.physical_device, surface)
        }
        .map_err(surface_err)?;
        let chosen_fmt = choose_surface_format(&formats)?;
        let modes = unsafe {
            ctx.surface_fn
                .get_physical_device_surface_present_modes(ctx.physical_device, surface)
        }
        .map_err(surface_err)?;
        let present_mode = choose_present_mode(&modes, low_lat);
        let caps = unsafe {
            ctx.surface_fn
                .get_physical_device_surface_capabilities(ctx.physical_device, surface)
        }
        .map_err(surface_err)?;
        let composite_alpha = choose_composite_alpha(
            caps.supported_composite_alpha,
            frosted_backdrop,
            ctx.supports_dual_src_blend,
        );
        let usage = compute_swapchain_usage(caps.supported_usage_flags);
        let active = (width.min(MAX_SURFACE_DIM), height.min(MAX_SURFACE_DIM));
        let mut presenter = Self {
            surface,
            swapchain: vk::SwapchainKHR::null(),
            images: Vec::new(),
            image_views: Vec::new(),
            render_finished_sems: Vec::new(),
            format: chosen_fmt.format,
            color_space: chosen_fmt.color_space,
            usage,
            present_mode,
            composite_alpha,
            frosted_backdrop,
            active,
            extent: vk::Extent2D {
                width: active.0,
                height: active.1,
            },
            in_modal_loop: false,
            swapchain_recreate_count: 0,
            resize_buffers_count: 0,
            ctx,
        };
        if let Err(err) = presenter.build_swapchain() {
            presenter.surface = vk::SurfaceKHR::null();
            return Err(err);
        }
        Ok(presenter)
    }

    fn clear_swapchain_views_and_sems(&mut self) {
        if !self.render_finished_sems.is_empty() || !self.image_views.is_empty() {
            let _ = self.ctx.device_wait_idle();
        }
        unsafe {
            for sem in self.render_finished_sems.drain(..) {
                self.ctx.device.destroy_semaphore(sem, None);
            }
            for view in self.image_views.drain(..) {
                self.ctx.device.destroy_image_view(view, None);
            }
        }
        self.images.clear();
    }

    fn build_swapchain(&mut self) -> Result<(), RenderError> {
        let caps = unsafe {
            self.ctx
                .surface_fn
                .get_physical_device_surface_capabilities(self.ctx.physical_device, self.surface)
        }
        .map_err(surface_err)?;
        let Some(extent) = compute_swapchain_extent(&caps, self.active) else {
            self.clear_swapchain_views_and_sems();
            if self.swapchain != vk::SwapchainKHR::null() {
                unsafe {
                    self.ctx
                        .swapchain_fn
                        .destroy_swapchain(self.swapchain, None);
                }
                self.swapchain = vk::SwapchainKHR::null();
            }
            self.extent = vk::Extent2D {
                width: 0,
                height: 0,
            };
            return Ok(());
        };
        let min_image_count = compute_min_image_count(&caps);
        let usage = compute_swapchain_usage(caps.supported_usage_flags);
        let composite_alpha = choose_composite_alpha(
            caps.supported_composite_alpha,
            self.frosted_backdrop,
            self.ctx.supports_dual_src_blend,
        );
        let pre_transform = if caps
            .supported_transforms
            .contains(vk::SurfaceTransformFlagsKHR::IDENTITY)
        {
            vk::SurfaceTransformFlagsKHR::IDENTITY
        } else {
            caps.current_transform
        };
        self.clear_swapchain_views_and_sems();
        let old_swapchain = self.swapchain;
        let sc_info = vk::SwapchainCreateInfoKHR::default()
            .surface(self.surface)
            .min_image_count(min_image_count)
            .image_format(self.format)
            .image_color_space(self.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(pre_transform)
            .composite_alpha(composite_alpha)
            .present_mode(self.present_mode)
            .clipped(true)
            .old_swapchain(old_swapchain);
        let new_sc = unsafe { self.ctx.swapchain_fn.create_swapchain(&sc_info, None) };
        if old_swapchain != vk::SwapchainKHR::null() {
            unsafe {
                self.ctx.swapchain_fn.destroy_swapchain(old_swapchain, None);
            }
        }
        let swapchain = match new_sc {
            Ok(sc) => sc,
            Err(e) => {
                self.swapchain = vk::SwapchainKHR::null();
                return Err(surface_err(e));
            }
        };
        self.swapchain = swapchain;
        self.usage = usage;
        self.composite_alpha = composite_alpha;
        self.extent = extent;
        let images = unsafe { self.ctx.swapchain_fn.get_swapchain_images(swapchain) }
            .map_err(surface_err)?;
        struct SwapViewsCleanup<'a> {
            device: &'a ash::Device,
            views: Vec<vk::ImageView>,
            sems: Vec<vk::Semaphore>,
        }
        impl Drop for SwapViewsCleanup<'_> {
            fn drop(&mut self) {
                unsafe {
                    for sem in self.sems.drain(..) {
                        self.device.destroy_semaphore(sem, None);
                    }
                    for view in self.views.drain(..) {
                        self.device.destroy_image_view(view, None);
                    }
                }
            }
        }
        let mut cleanup = SwapViewsCleanup {
            device: &self.ctx.device,
            views: Vec::with_capacity(images.len()),
            sems: Vec::with_capacity(images.len()),
        };
        for &image in &images {
            let view_info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(self.format)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            let view = unsafe { self.ctx.device.create_image_view(&view_info, None) }
                .map_err(surface_err)?;
            cleanup.views.push(view);
            let sem_info = vk::SemaphoreCreateInfo::default();
            let sem = unsafe { self.ctx.device.create_semaphore(&sem_info, None) }
                .map_err(surface_err)?;
            cleanup.sems.push(sem);
        }
        self.images = images;
        self.image_views = std::mem::take(&mut cleanup.views);
        self.render_finished_sems = std::mem::take(&mut cleanup.sems);
        Ok(())
    }
}

impl Drop for VulkanSwapchainPresenter {
    fn drop(&mut self) {
        let _ = self.ctx.device_wait_idle();
        self.clear_swapchain_views_and_sems();
        unsafe {
            if self.swapchain != vk::SwapchainKHR::null() {
                self.ctx
                    .swapchain_fn
                    .destroy_swapchain(self.swapchain, None);
                self.swapchain = vk::SwapchainKHR::null();
            }
            if self.surface != vk::SurfaceKHR::null() {
                self.ctx.surface_fn.destroy_surface(self.surface, None);
                self.surface = vk::SurfaceKHR::null();
            }
        }
    }
}

impl VulkanPresenter for VulkanSwapchainPresenter {
    fn active_dimensions(&self) -> (u32, u32) {
        (self.extent.width.max(1), self.extent.height.max(1))
    }

    fn format(&self) -> vk::Format {
        self.format
    }

    fn image_count(&self) -> usize {
        self.images.len().max(1)
    }

    fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        let next = (width.min(MAX_SURFACE_DIM), height.min(MAX_SURFACE_DIM));
        next != self.active
    }

    fn set_in_modal_loop(&mut self, in_modal: bool) {
        self.in_modal_loop = in_modal;
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<bool, RenderError> {
        let next = (width.min(MAX_SURFACE_DIM), height.min(MAX_SURFACE_DIM));
        if next == self.active {
            return Ok(false);
        }
        self.active = next;
        self.build_swapchain()?;
        self.resize_buffers_count += 1;
        Ok(true)
    }

    fn acquire(&mut self, image_available: vk::Semaphore) -> Result<PresentAcquire, RenderError> {
        if self.active.0 == 0 || self.active.1 == 0 {
            return Ok(PresentAcquire::Skip);
        }
        if self.swapchain == vk::SwapchainKHR::null() {
            self.build_swapchain()?;
            if self.swapchain == vk::SwapchainKHR::null() {
                return Ok(PresentAcquire::Skip);
            }
        }
        let res = unsafe {
            self.ctx.swapchain_fn.acquire_next_image(
                self.swapchain,
                u64::MAX,
                image_available,
                vk::Fence::null(),
            )
        };
        match classify_acquire_result(res) {
            Ok(Some((idx, suboptimal))) => {
                let i = idx as usize;
                Ok(PresentAcquire::Ready(VulkanSwapFrame {
                    image: self.images[i],
                    view: self.image_views[i],
                    image_index: idx,
                    extent: self.extent,
                    usage: self.usage,
                    image_available,
                    render_finished: self.render_finished_sems[i],
                    suboptimal,
                }))
            }
            Ok(None) => Ok(PresentAcquire::Skip),
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Ok(PresentAcquire::OutOfDate),
            Err(vk::Result::ERROR_DEVICE_LOST) => {
                evict_shared_context(&self.ctx);
                Err(surface_err("vulkan device lost during acquire"))
            }
            Err(e) => Err(surface_err(e)),
        }
    }

    fn present(
        &mut self,
        image_index: u32,
        render_finished: vk::Semaphore,
        acquired_suboptimal: bool,
    ) -> Result<bool, RenderError> {
        let swapchains = [self.swapchain];
        let image_indices = [image_index];
        let wait_sems = [render_finished];
        let present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&wait_sems)
            .swapchains(&swapchains)
            .image_indices(&image_indices);
        let res = self.ctx.queue_present(&present_info);
        if res == Err(vk::Result::ERROR_DEVICE_LOST) {
            evict_shared_context(&self.ctx);
        }
        classify_present_result(res, acquired_suboptimal)
    }

    fn recreate(&mut self) -> Result<(), RenderError> {
        self.build_swapchain()?;
        self.swapchain_recreate_count += 1;
        Ok(())
    }

    fn is_translucent(&self) -> bool {
        presenter_is_translucent(
            self.frosted_backdrop,
            self.ctx.supports_dual_src_blend,
            self.composite_alpha,
        )
    }

    fn swapchain_recreate_count(&self) -> u64 {
        self.swapchain_recreate_count
    }

    fn resize_buffers_count(&self) -> u64 {
        self.resize_buffers_count
    }

    fn current_max_latency(&self) -> u32 {
        if self.in_modal_loop { 2 } else { 1 }
    }
}
