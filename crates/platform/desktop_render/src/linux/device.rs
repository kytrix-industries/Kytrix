use std::{
    ffi::{CStr, c_void},
    mem::ManuallyDrop,
    path::PathBuf,
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use ash::vk;

use crate::{
    capacity::{BackendMode, device_init_err, select_adapter_mode, surface_err},
    error::RenderError,
    linux::{
        bootstrap::join_bootstrap_if_running,
        pipeline::{
            PipelineLayouts, PsoBank, compute_pso_cache_digest_with_dual_src,
            create_pso_bank_with_cache_dual_src, default_pso_cache_dir, pso_cache_file_path,
        },
    },
};

pub(crate) fn default_headless_render_format() -> vk::Format {
    vk::Format::R8G8B8A8_SRGB
}

pub(crate) struct SharedVulkanContext {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub surface_fn: ash::khr::surface::Instance,
    pub wayland_surface_fn: ash::khr::wayland_surface::Instance,
    pub physical_device: vk::PhysicalDevice,
    pub mem_props: vk::PhysicalDeviceMemoryProperties,
    pub device: ash::Device,
    pub swapchain_fn: ash::khr::swapchain::Device,
    pub queue: vk::Queue,
    queue_lock: Mutex<()>,
    pub queue_family_index: u32,
    pub sampler: vk::Sampler,
    layouts: ManuallyDrop<Arc<PipelineLayouts>>,
    pso_banks: Mutex<Vec<(vk::Format, Arc<PsoBank>)>>,
    pub psos_cache_dir: Option<PathBuf>,
    pub backend_label: &'static str,
    pub has_unified_memory: bool,
    pub timestamp_period_ns: f32,
    pub timestamp_valid_bits: u32,
    pub min_ubo_offset_alignment: u64,
    pub min_ssbo_offset_alignment: u64,
    pub optimal_buffer_copy_offset_alignment: u64,
    pub optimal_buffer_copy_row_pitch_alignment: u64,
    pub adapter_key: [u32; 4],
    pub driver_version: u32,
    pub pipeline_cache_uuid: [u8; vk::UUID_SIZE],
    pub supports_swapchain: bool,
    pub supports_wayland_surface: bool,
    pub supports_dual_src_blend: bool,
    alive: AtomicBool,
}

unsafe impl Send for SharedVulkanContext {}
unsafe impl Sync for SharedVulkanContext {}

impl SharedVulkanContext {
    pub(crate) fn layouts(&self) -> &Arc<PipelineLayouts> {
        &self.layouts
    }

    pub(crate) fn mark_device_lost(&self) {
        self.alive.store(false, Ordering::Release);
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn psos_for_format(
        &self,
        render_format: vk::Format,
    ) -> Result<Arc<PsoBank>, RenderError> {
        {
            let guard = self
                .pso_banks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((_, bank)) = guard.iter().find(|(fmt, _)| *fmt == render_format) {
                return Ok(Arc::clone(bank));
            }
        }
        let digest = compute_pso_cache_digest_with_dual_src(
            render_format,
            self.adapter_key,
            self.driver_version,
            self.pipeline_cache_uuid,
            self.supports_dual_src_blend,
        );
        let cache_path =
            pso_cache_file_path(self.psos_cache_dir.as_deref(), render_format, &digest);
        let bank = Arc::new(create_pso_bank_with_cache_dual_src(
            &self.device,
            Arc::clone(&self.layouts),
            render_format,
            self.adapter_key,
            self.driver_version,
            self.pipeline_cache_uuid,
            self.supports_dual_src_blend,
            cache_path,
        )?);
        let mut guard = self
            .pso_banks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, existing)) = guard.iter().find(|(fmt, _)| *fmt == render_format) {
            return Ok(Arc::clone(existing));
        }
        guard.push((render_format, Arc::clone(&bank)));
        Ok(bank)
    }

    pub(crate) fn queue_submit2(
        &self,
        submits: &[vk::SubmitInfo2<'_>],
        fence: vk::Fence,
    ) -> ash::prelude::VkResult<()> {
        let _guard = self
            .queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe { self.device.queue_submit2(self.queue, submits, fence) }
    }

    pub(crate) fn queue_present(
        &self,
        present_info: &vk::PresentInfoKHR<'_>,
    ) -> ash::prelude::VkResult<bool> {
        let _guard = self
            .queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe { self.swapchain_fn.queue_present(self.queue, present_info) }
    }

    #[cfg(test)]
    pub(crate) fn queue_wait_idle(&self) -> ash::prelude::VkResult<()> {
        let _guard = self
            .queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe { self.device.queue_wait_idle(self.queue) }
    }

    pub(crate) fn device_wait_idle(&self) -> ash::prelude::VkResult<()> {
        let _guard = self
            .queue_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe { self.device.device_wait_idle() }
    }
}

impl Drop for SharedVulkanContext {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
        }
        {
            let mut guard = self
                .pso_banks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.clear();
        }
        unsafe {
            self.device.destroy_sampler(self.sampler, None);
            ManuallyDrop::drop(&mut self.layouts);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
        std::hint::black_box(&self.entry);
    }
}

static SHARED_CONTEXTS: Mutex<[Option<Arc<SharedVulkanContext>>; 3]> =
    Mutex::new([None, None, None]);

pub(crate) fn rank_device_type(device_type: vk::PhysicalDeviceType, use_sw: bool) -> Option<u8> {
    if !use_sw {
        match device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => Some(0),
            vk::PhysicalDeviceType::INTEGRATED_GPU => Some(1),
            vk::PhysicalDeviceType::VIRTUAL_GPU => Some(2),
            vk::PhysicalDeviceType::OTHER => Some(3),
            _ => None,
        }
    } else {
        match device_type {
            vk::PhysicalDeviceType::CPU => Some(0),
            vk::PhysicalDeviceType::VIRTUAL_GPU => Some(1),
            vk::PhysicalDeviceType::INTEGRATED_GPU => Some(2),
            vk::PhysicalDeviceType::DISCRETE_GPU => Some(3),
            _ => Some(4),
        }
    }
}

pub(crate) fn select_ranked_candidate<T: Clone>(
    items: &[T],
    use_sw: bool,
    device_type_of: &mut dyn FnMut(&T) -> vk::PhysicalDeviceType,
) -> Option<T> {
    let mut best: Option<(u8, T)> = None;
    for item in items {
        let Some(rank) = rank_device_type(device_type_of(item), use_sw) else {
            continue;
        };
        if best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank) {
            best = Some((rank, item.clone()));
        }
    }
    best.map(|(_, item)| item)
}

fn has_extension(exts: &[vk::ExtensionProperties], target: &CStr) -> bool {
    exts.iter().any(|ext| {
        let bytes = &ext.extension_name;
        let len = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
        let raw = unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), len) };
        raw == target.to_bytes()
    })
}

pub(crate) fn detect_unified_memory(
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    device_type: vk::PhysicalDeviceType,
) -> bool {
    let types = &mem_props.memory_types[..mem_props.memory_type_count as usize];
    let has_uma = types.iter().any(|mt| {
        mt.property_flags.contains(
            vk::MemoryPropertyFlags::DEVICE_LOCAL
                | vk::MemoryPropertyFlags::HOST_VISIBLE
                | vk::MemoryPropertyFlags::HOST_COHERENT,
        )
    });
    let has_pure_device_local = types.iter().any(|mt| {
        mt.property_flags
            .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            && !mt
                .property_flags
                .contains(vk::MemoryPropertyFlags::HOST_VISIBLE)
    });
    if device_type == vk::PhysicalDeviceType::CPU {
        return true;
    }
    has_uma && !has_pure_device_local
}

struct PhysicalCandidate {
    physical_device: vk::PhysicalDevice,
    device_type: vk::PhysicalDeviceType,
    props: vk::PhysicalDeviceProperties,
    queue_family_index: u32,
    timestamp_valid_bits: u32,
    supports_swapchain: bool,
    supports_dual_src_blend: bool,
}

impl Clone for PhysicalCandidate {
    fn clone(&self) -> Self {
        Self {
            physical_device: self.physical_device,
            device_type: self.device_type,
            props: self.props,
            queue_family_index: self.queue_family_index,
            timestamp_valid_bits: self.timestamp_valid_bits,
            supports_swapchain: self.supports_swapchain,
            supports_dual_src_blend: self.supports_dual_src_blend,
        }
    }
}

fn create_instance(
    entry: &ash::Entry,
) -> Result<
    (
        ash::Instance,
        ash::khr::surface::Instance,
        ash::khr::wayland_surface::Instance,
        bool,
    ),
    RenderError,
> {
    let inst_exts =
        unsafe { entry.enumerate_instance_extension_properties(None) }.map_err(device_init_err)?;
    let has_surface = has_extension(&inst_exts, ash::khr::surface::NAME);
    let has_wayland = has_extension(&inst_exts, ash::khr::wayland_surface::NAME);
    let enabled_exts: Vec<*const i8> = [
        (has_surface, ash::khr::surface::NAME),
        (has_wayland, ash::khr::wayland_surface::NAME),
    ]
    .into_iter()
    .filter_map(|(ok, name)| ok.then_some(name.as_ptr()))
    .collect();
    let app_info = vk::ApplicationInfo::default()
        .application_name(c"kytrix")
        .application_version(vk::make_api_version(0, 0, 3, 0))
        .engine_name(c"kytrix")
        .engine_version(vk::make_api_version(0, 0, 3, 0))
        .api_version(vk::API_VERSION_1_3);
    let inst_info = vk::InstanceCreateInfo::default()
        .application_info(&app_info)
        .enabled_extension_names(&enabled_exts);
    let instance = unsafe { entry.create_instance(&inst_info, None) }.map_err(device_init_err)?;
    let surface_fn = ash::khr::surface::Instance::new(entry, &instance);
    let wayland_surface_fn = ash::khr::wayland_surface::Instance::new(entry, &instance);
    Ok((
        instance,
        surface_fn,
        wayland_surface_fn,
        has_surface && has_wayland,
    ))
}

fn create_linear_sampler(device: &ash::Device) -> Result<vk::Sampler, RenderError> {
    let info = vk::SamplerCreateInfo::default()
        .mag_filter(vk::Filter::LINEAR)
        .min_filter(vk::Filter::LINEAR)
        .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .min_lod(0.0)
        .max_lod(0.0);
    unsafe { device.create_sampler(&info, None) }.map_err(device_init_err)
}

fn select_physical_candidate(
    instance: &ash::Instance,
    surface_fn: &ash::khr::surface::Instance,
    wayland_surface_fn: &ash::khr::wayland_surface::Instance,
    use_sw: bool,
    wayland_probe: Option<(NonNull<c_void>, vk::SurfaceKHR)>,
) -> Result<PhysicalCandidate, RenderError> {
    let phys_devs =
        unsafe { instance.enumerate_physical_devices() }.map_err(|_| RenderError::NoAdapter)?;
    let mut candidates = Vec::new();
    for phys in phys_devs {
        let props = unsafe { instance.get_physical_device_properties(phys) };
        if props.api_version < vk::API_VERSION_1_3 {
            continue;
        }
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default();
        let supports_dual_src_blend = {
            let mut features2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut features13);
            unsafe {
                instance.get_physical_device_features2(phys, &mut features2);
            }
            features2.features.dual_src_blend == vk::TRUE
        };
        if features13.dynamic_rendering == vk::FALSE || features13.synchronization2 == vk::FALSE {
            continue;
        }
        let dev_exts =
            unsafe { instance.enumerate_device_extension_properties(phys) }.unwrap_or_default();
        let supports_swapchain = has_extension(&dev_exts, ash::khr::swapchain::NAME);
        if wayland_probe.is_some() && !supports_swapchain {
            continue;
        }
        let qf_props = unsafe { instance.get_physical_device_queue_family_properties(phys) };
        let mut chosen_qfi: Option<(u32, u32)> = None;
        for (idx, qf) in qf_props.iter().enumerate() {
            if !qf.queue_flags.contains(vk::QueueFlags::GRAPHICS) || qf.queue_count == 0 {
                continue;
            }
            let qfi = idx as u32;
            if let Some((display_ptr, vk_surface)) = wayland_probe {
                let wl_ok = unsafe {
                    wayland_surface_fn.get_physical_device_wayland_presentation_support(
                        phys,
                        qfi,
                        &mut *display_ptr.as_ptr(),
                    )
                };
                let surf_ok = unsafe {
                    surface_fn.get_physical_device_surface_support(phys, qfi, vk_surface)
                }
                .unwrap_or(false);
                if !wl_ok || !surf_ok {
                    continue;
                }
            }
            chosen_qfi = Some((qfi, qf.timestamp_valid_bits));
            break;
        }
        let Some((queue_family_index, timestamp_valid_bits)) = chosen_qfi else {
            continue;
        };
        candidates.push(PhysicalCandidate {
            physical_device: phys,
            device_type: props.device_type,
            props,
            queue_family_index,
            timestamp_valid_bits,
            supports_swapchain,
            supports_dual_src_blend,
        });
    }
    select_ranked_candidate(&candidates, use_sw, &mut |c| c.device_type)
        .ok_or(RenderError::NoAdapter)
}

struct InitCleanupGuard {
    instance: Option<ash::Instance>,
    surface_fn: ash::khr::surface::Instance,
    wayland_surface: Option<vk::SurfaceKHR>,
    device: Option<ash::Device>,
    sampler: Option<vk::Sampler>,
}

impl Drop for InitCleanupGuard {
    fn drop(&mut self) {
        unsafe {
            if let (Some(dev), Some(samp)) = (self.device.as_ref(), self.sampler.take()) {
                dev.destroy_sampler(samp, None);
            }
            if let Some(dev) = self.device.take() {
                dev.destroy_device(None);
            }
            if let Some(surf) = self.wayland_surface.take() {
                self.surface_fn.destroy_surface(surf, None);
            }
            if let Some(inst) = self.instance.take() {
                inst.destroy_instance(None);
            }
        }
    }
}

fn build_context_from_parts(
    entry: ash::Entry,
    instance: ash::Instance,
    surface_fn: ash::khr::surface::Instance,
    wayland_surface_fn: ash::khr::wayland_surface::Instance,
    supports_wayland_surface: bool,
    mode: BackendMode,
    wayland_probe: Option<(NonNull<c_void>, vk::SurfaceKHR)>,
) -> Result<Arc<SharedVulkanContext>, RenderError> {
    let mut cleanup = InitCleanupGuard {
        instance: Some(instance.clone()),
        surface_fn: surface_fn.clone(),
        wayland_surface: wayland_probe.map(|(_, s)| s),
        device: None,
        sampler: None,
    };
    let candidate = select_adapter_mode(mode, |use_sw| {
        select_physical_candidate(
            &instance,
            &surface_fn,
            &wayland_surface_fn,
            use_sw,
            wayland_probe,
        )
    })?;
    let phys = candidate.physical_device;
    let mem_props = unsafe { instance.get_physical_device_memory_properties(phys) };
    let queue_priorities = [1.0f32];
    let queue_infos = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(candidate.queue_family_index)
        .queue_priorities(&queue_priorities)];
    let enabled_dev_exts: Vec<*const i8> = candidate
        .supports_swapchain
        .then_some(ash::khr::swapchain::NAME.as_ptr())
        .into_iter()
        .collect();
    let mut features13 = vk::PhysicalDeviceVulkan13Features::default()
        .dynamic_rendering(true)
        .synchronization2(true);
    let mut enabled_features = vk::PhysicalDeviceFeatures::default();
    if candidate.supports_dual_src_blend {
        enabled_features.dual_src_blend = vk::TRUE;
    }
    let mut features2 = vk::PhysicalDeviceFeatures2::default()
        .features(enabled_features)
        .push_next(&mut features13);
    let dev_info = vk::DeviceCreateInfo::default()
        .push_next(&mut features2)
        .queue_create_infos(&queue_infos)
        .enabled_extension_names(&enabled_dev_exts);
    let device =
        unsafe { instance.create_device(phys, &dev_info, None) }.map_err(device_init_err)?;
    cleanup.device = Some(device.clone());
    let swapchain_fn = ash::khr::swapchain::Device::new(&instance, &device);
    let queue = unsafe { device.get_device_queue(candidate.queue_family_index, 0) };
    let sampler = create_linear_sampler(&device)?;
    cleanup.sampler = Some(sampler);
    let layouts = Arc::new(PipelineLayouts::new(device.clone())?);
    cleanup.sampler = None;
    cleanup.device = None;
    cleanup.wayland_surface = None;
    cleanup.instance = None;
    let has_unified_memory = detect_unified_memory(&mem_props, candidate.device_type);
    let backend_label = if candidate.device_type == vk::PhysicalDeviceType::CPU {
        "Vulkan(Software)"
    } else {
        "Vulkan(Hardware)"
    };
    let limits = &candidate.props.limits;
    let psos_cache_dir = default_pso_cache_dir();
    let ctx = Arc::new(SharedVulkanContext {
        entry,
        instance,
        surface_fn,
        wayland_surface_fn,
        physical_device: phys,
        mem_props,
        device,
        swapchain_fn,
        queue,
        queue_lock: Mutex::new(()),
        queue_family_index: candidate.queue_family_index,
        sampler,
        layouts: ManuallyDrop::new(layouts),
        pso_banks: Mutex::new(Vec::new()),
        psos_cache_dir,
        backend_label,
        has_unified_memory,
        timestamp_period_ns: limits.timestamp_period,
        timestamp_valid_bits: candidate.timestamp_valid_bits,
        min_ubo_offset_alignment: limits.min_uniform_buffer_offset_alignment.max(16),
        min_ssbo_offset_alignment: limits.min_storage_buffer_offset_alignment.max(16),
        optimal_buffer_copy_offset_alignment: limits.optimal_buffer_copy_offset_alignment.max(1),
        optimal_buffer_copy_row_pitch_alignment: limits
            .optimal_buffer_copy_row_pitch_alignment
            .max(1),
        adapter_key: [
            candidate.props.vendor_id,
            candidate.props.device_id,
            candidate.device_type.as_raw() as u32,
            0,
        ],
        driver_version: candidate.props.driver_version,
        pipeline_cache_uuid: candidate.props.pipeline_cache_uuid,
        supports_swapchain: candidate.supports_swapchain,
        supports_wayland_surface,
        supports_dual_src_blend: candidate.supports_dual_src_blend,
        alive: AtomicBool::new(true),
    });
    let _ = ctx.psos_for_format(default_headless_render_format())?;
    Ok(ctx)
}

pub(crate) fn create_context(mode: BackendMode) -> Result<Arc<SharedVulkanContext>, RenderError> {
    let entry = unsafe { ash::Entry::load() }.map_err(device_init_err)?;
    let (instance, surface_fn, wayland_surface_fn, supports_wayland_surface) =
        create_instance(&entry)?;
    build_context_from_parts(
        entry,
        instance,
        surface_fn,
        wayland_surface_fn,
        supports_wayland_surface,
        mode,
        None,
    )
}

pub(crate) fn acquire_context_slot(
    slot: &mut Option<Arc<SharedVulkanContext>>,
    is_alive: &mut dyn FnMut(&SharedVulkanContext) -> bool,
    init: &mut dyn FnMut() -> Result<Arc<SharedVulkanContext>, RenderError>,
) -> Result<Arc<SharedVulkanContext>, RenderError> {
    if let Some(ctx) = slot.as_ref() {
        if is_alive(ctx) {
            return Ok(Arc::clone(ctx));
        }
        *slot = None;
    }
    let ctx = init()?;
    *slot = Some(Arc::clone(&ctx));
    Ok(ctx)
}

pub(crate) fn evict_shared_context(ctx: &Arc<SharedVulkanContext>) {
    ctx.mark_device_lost();
    let mut guard = SHARED_CONTEXTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for slot in guard.iter_mut() {
        if let Some(cached) = slot.as_ref()
            && Arc::ptr_eq(cached, ctx)
        {
            *slot = None;
        }
    }
}

pub(crate) fn acquire_shared_context_direct(
    mode: BackendMode,
) -> Result<Arc<SharedVulkanContext>, RenderError> {
    let slot = mode as usize;
    let mut guard = SHARED_CONTEXTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    acquire_context_slot(&mut guard[slot], &mut |ctx| ctx.is_alive(), &mut || {
        create_context(mode)
    })
}

pub(crate) fn acquire_shared_context(
    mode: BackendMode,
) -> Result<Arc<SharedVulkanContext>, RenderError> {
    if mode == BackendMode::Auto {
        join_bootstrap_if_running();
    }
    acquire_shared_context_direct(mode)
}

pub(crate) fn create_wayland_vk_surface(
    wayland_surface_fn: &ash::khr::wayland_surface::Instance,
    supports_wayland_surface: bool,
    display_ptr: NonNull<c_void>,
    surface_ptr: NonNull<c_void>,
) -> Result<vk::SurfaceKHR, RenderError> {
    if !supports_wayland_surface {
        return Err(surface_err(
            "VK_KHR_wayland_surface instance extension not enabled",
        ));
    }
    let info = vk::WaylandSurfaceCreateInfoKHR::default()
        .display(display_ptr.as_ptr())
        .surface(surface_ptr.as_ptr());
    unsafe { wayland_surface_fn.create_wayland_surface(&info, None) }.map_err(surface_err)
}

pub(crate) fn acquire_shared_context_for_wayland(
    mode: BackendMode,
    display_ptr: NonNull<c_void>,
    surface_ptr: NonNull<c_void>,
) -> Result<(Arc<SharedVulkanContext>, vk::SurfaceKHR), RenderError> {
    let cached = acquire_shared_context(mode)?;
    if cached.supports_swapchain
        && cached.supports_wayland_surface
        && let Ok(surface) = create_wayland_vk_surface(
            &cached.wayland_surface_fn,
            cached.supports_wayland_surface,
            display_ptr,
            surface_ptr,
        )
    {
        let wl_ok = unsafe {
            cached
                .wayland_surface_fn
                .get_physical_device_wayland_presentation_support(
                    cached.physical_device,
                    cached.queue_family_index,
                    &mut *display_ptr.as_ptr(),
                )
        };
        let surf_ok = unsafe {
            cached.surface_fn.get_physical_device_surface_support(
                cached.physical_device,
                cached.queue_family_index,
                surface,
            )
        }
        .unwrap_or(false);
        if wl_ok && surf_ok {
            return Ok((cached, surface));
        }
        unsafe {
            cached.surface_fn.destroy_surface(surface, None);
        }
    }
    let entry = unsafe { ash::Entry::load() }.map_err(device_init_err)?;
    let (instance, surface_fn, wayland_surface_fn, supports_wayland_surface) =
        create_instance(&entry)?;
    let surface = match create_wayland_vk_surface(
        &wayland_surface_fn,
        supports_wayland_surface,
        display_ptr,
        surface_ptr,
    ) {
        Ok(s) => s,
        Err(e) => {
            unsafe {
                instance.destroy_instance(None);
            }
            return Err(e);
        }
    };
    let ctx = build_context_from_parts(
        entry,
        instance,
        surface_fn,
        wayland_surface_fn,
        supports_wayland_surface,
        mode,
        Some((display_ptr, surface)),
    )?;
    Ok((ctx, surface))
}
