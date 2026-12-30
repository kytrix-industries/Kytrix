use std::{
    mem::size_of,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use ash::vk;
use bytemuck::Pod;

use crate::{
    capacity::{MAX_IN_FLIGHT_FRAMES, surface_err},
    error::RenderError,
    linux::device::SharedVulkanContext,
    packet::{EffectQuad, GpuBrandLoader, GpuCanvasGlow, GpuCanvasVertex, GpuClipEntry, TexQuad},
};

pub(crate) const FRAME_RING_SLOTS: usize = MAX_IN_FLIGHT_FRAMES;
pub(crate) const INITIAL_UPLOAD_ARENA_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const MAX_SURFACE_DIM: u32 = 16384;
pub(crate) const TEXTURE_UPLOAD_ROW_ALIGNMENT: u64 = 256;
pub(crate) const MIN_BUFFER_BYTES: u64 = 64;
const FENCE_WAIT_TIMEOUT_NS: u64 = 5_000_000_000;
const PERSISTENT_POOL_MAX_SETS: u32 = 1024;
const TRANSIENT_POOL_MAX_SETS: u32 = 256;

pub(crate) fn fallback_rgba8_format() -> vk::Format {
    vk::Format::R8G8B8A8_UNORM
}

#[derive(Default)]
pub(crate) struct GpuMemoryTracker {
    committed_bytes: AtomicU64,
    alloc_count: AtomicU64,
    fail_on_op: AtomicU64,
}

impl GpuMemoryTracker {
    pub(crate) fn committed_bytes(&self) -> u64 {
        self.committed_bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn alloc_count(&self) -> u64 {
        self.alloc_count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_fail_on_op(&self, n: u64) {
        self.fail_on_op.store(n, Ordering::Relaxed);
    }

    pub(crate) fn maybe_fail(&self, msg: &'static str) -> Result<(), RenderError> {
        let cur = self.fail_on_op.load(Ordering::Relaxed);
        if cur > 0 {
            let next = cur - 1;
            self.fail_on_op.store(next, Ordering::Relaxed);
            if next == 0 {
                return Err(surface_err(msg));
            }
        }
        Ok(())
    }

    fn record_alloc(&self, bytes: u64) {
        self.committed_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.alloc_count.fetch_add(1, Ordering::Relaxed);
    }

    fn record_free(&self, bytes: u64) {
        self.committed_bytes.fetch_sub(bytes, Ordering::Relaxed);
    }
}

pub(crate) fn find_memory_type(
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    type_bits: u32,
    required: vk::MemoryPropertyFlags,
    preferred: vk::MemoryPropertyFlags,
) -> Option<u32> {
    let count = mem_props.memory_type_count as usize;
    let combined = required | preferred;
    for (idx, mt) in mem_props.memory_types[..count].iter().enumerate() {
        if (type_bits & (1u32 << idx)) != 0 && mt.property_flags.contains(combined) {
            return Some(idx as u32);
        }
    }
    for (idx, mt) in mem_props.memory_types[..count].iter().enumerate() {
        if (type_bits & (1u32 << idx)) != 0 && mt.property_flags.contains(required) {
            return Some(idx as u32);
        }
    }
    None
}

pub(crate) struct TrackedBuffer {
    pub buffer: vk::Buffer,
    pub memory: vk::DeviceMemory,
    pub mapped: Option<NonNull<u8>>,
    bytes: u64,
    tracker: Arc<GpuMemoryTracker>,
    device: ash::Device,
}

unsafe impl Send for TrackedBuffer {}
unsafe impl Sync for TrackedBuffer {}

impl Drop for TrackedBuffer {
    fn drop(&mut self) {
        unsafe {
            if self.mapped.is_some() {
                self.device.unmap_memory(self.memory);
            }
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
        self.tracker.record_free(self.bytes);
    }
}

struct ResourceCleanup<'a> {
    device: &'a ash::Device,
    buffer: Option<vk::Buffer>,
    image: Option<vk::Image>,
    view: Option<vk::ImageView>,
    memory: Option<vk::DeviceMemory>,
}

impl Drop for ResourceCleanup<'_> {
    fn drop(&mut self) {
        unsafe {
            if let Some(v) = self.view.take() {
                self.device.destroy_image_view(v, None);
            }
            if let Some(b) = self.buffer.take() {
                self.device.destroy_buffer(b, None);
            }
            if let Some(i) = self.image.take() {
                self.device.destroy_image(i, None);
            }
            if let Some(m) = self.memory.take() {
                self.device.free_memory(m, None);
            }
        }
    }
}

pub(crate) fn create_buffer(
    device: &ash::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    tracker: &Arc<GpuMemoryTracker>,
    size: u64,
    usage: vk::BufferUsageFlags,
    required_flags: vk::MemoryPropertyFlags,
    preferred_flags: vk::MemoryPropertyFlags,
) -> Result<TrackedBuffer, RenderError> {
    tracker.maybe_fail("injected vulkan buffer allocation fault")?;
    let cap = size.max(MIN_BUFFER_BYTES);
    let buf_info = vk::BufferCreateInfo::default()
        .size(cap)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let buffer = unsafe { device.create_buffer(&buf_info, None) }.map_err(surface_err)?;
    let mut guard = ResourceCleanup {
        device,
        buffer: Some(buffer),
        image: None,
        view: None,
        memory: None,
    };
    let req = unsafe { device.get_buffer_memory_requirements(buffer) };
    let mem_type = find_memory_type(
        mem_props,
        req.memory_type_bits,
        required_flags,
        preferred_flags,
    )
    .ok_or_else(|| surface_err("no compatible vulkan buffer memory type"))?;
    let alloc_info = vk::MemoryAllocateInfo::default()
        .allocation_size(req.size)
        .memory_type_index(mem_type);
    let memory = unsafe { device.allocate_memory(&alloc_info, None) }.map_err(surface_err)?;
    guard.memory = Some(memory);
    unsafe { device.bind_buffer_memory(buffer, memory, 0) }.map_err(surface_err)?;
    let mapped = if required_flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE) {
        let ptr = unsafe { device.map_memory(memory, 0, cap, vk::MemoryMapFlags::empty()) }
            .map_err(surface_err)?;
        NonNull::new(ptr.cast::<u8>())
    } else {
        None
    };
    guard.buffer = None;
    guard.memory = None;
    let bytes = req.size.max(cap);
    tracker.record_alloc(bytes);
    Ok(TrackedBuffer {
        buffer,
        memory,
        mapped,
        bytes,
        tracker: Arc::clone(tracker),
        device: device.clone(),
    })
}

pub(crate) struct TrackedImage {
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub memory: vk::DeviceMemory,
    pub format: vk::Format,
    bytes: u64,
    pub layout: vk::ImageLayout,
    tracker: Arc<GpuMemoryTracker>,
    device: ash::Device,
}

unsafe impl Send for TrackedImage {}
unsafe impl Sync for TrackedImage {}

impl Drop for TrackedImage {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
        self.tracker.record_free(self.bytes);
    }
}

pub(crate) fn create_image_2d(
    device: &ash::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    tracker: &Arc<GpuMemoryTracker>,
    width: u32,
    height: u32,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
) -> Result<TrackedImage, RenderError> {
    tracker.maybe_fail("injected vulkan image allocation fault")?;
    let w = width.clamp(1, MAX_SURFACE_DIM);
    let h = height.clamp(1, MAX_SURFACE_DIM);
    let img_info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D {
            width: w,
            height: h,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED);
    let image = unsafe { device.create_image(&img_info, None) }.map_err(surface_err)?;
    let mut guard = ResourceCleanup {
        device,
        buffer: None,
        image: Some(image),
        view: None,
        memory: None,
    };
    let req = unsafe { device.get_image_memory_requirements(image) };
    let mem_type = find_memory_type(
        mem_props,
        req.memory_type_bits,
        vk::MemoryPropertyFlags::DEVICE_LOCAL,
        vk::MemoryPropertyFlags::DEVICE_LOCAL,
    )
    .ok_or_else(|| surface_err("no compatible vulkan image memory type"))?;
    let alloc_info = vk::MemoryAllocateInfo::default()
        .allocation_size(req.size)
        .memory_type_index(mem_type);
    let memory = unsafe { device.allocate_memory(&alloc_info, None) }.map_err(surface_err)?;
    guard.memory = Some(memory);
    unsafe { device.bind_image_memory(image, memory, 0) }.map_err(surface_err)?;
    let view_info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    let view = unsafe { device.create_image_view(&view_info, None) }.map_err(surface_err)?;
    guard.image = None;
    guard.memory = None;
    let bytes = req.size;
    tracker.record_alloc(bytes);
    Ok(TrackedImage {
        image,
        view,
        memory,
        format,
        bytes,
        layout: vk::ImageLayout::UNDEFINED,
        tracker: Arc::clone(tracker),
        device: device.clone(),
    })
}

pub(crate) fn image_barrier2(
    image: vk::Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(src_stage)
        .src_access_mask(src_access)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
        .old_layout(old_layout)
        .new_layout(new_layout)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        })
}

pub(crate) fn layout_stage_access(
    layout: vk::ImageLayout,
) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
    match layout {
        vk::ImageLayout::UNDEFINED => (
            vk::PipelineStageFlags2::TOP_OF_PIPE,
            vk::AccessFlags2::empty(),
        ),
        vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
            vk::PipelineStageFlags2::TRANSFER,
            vk::AccessFlags2::TRANSFER_WRITE,
        ),
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
            vk::PipelineStageFlags2::TRANSFER,
            vk::AccessFlags2::TRANSFER_READ,
        ),
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE | vk::AccessFlags2::COLOR_ATTACHMENT_READ,
        ),
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => (
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        ),
        vk::ImageLayout::PRESENT_SRC_KHR => (
            vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
            vk::AccessFlags2::empty(),
        ),
        _ => (
            vk::PipelineStageFlags2::ALL_COMMANDS,
            vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
        ),
    }
}

pub(crate) fn transition_image(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    old_layout: &mut vk::ImageLayout,
    new_layout: vk::ImageLayout,
) {
    if *old_layout == new_layout {
        return;
    }
    let (src_stage, src_access) = layout_stage_access(*old_layout);
    let (dst_stage, dst_access) = layout_stage_access(new_layout);
    let barrier = image_barrier2(
        image,
        *old_layout,
        new_layout,
        src_stage,
        src_access,
        dst_stage,
        dst_access,
    );
    let barriers = [barrier];
    let dep = vk::DependencyInfo::default().image_memory_barriers(&barriers);
    unsafe {
        device.cmd_pipeline_barrier2(cmd, &dep);
    }
    *old_layout = new_layout;
}

pub(crate) fn checked_tex_upload_layout(
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
    pixel_len: usize,
    row_pitch_align: u64,
) -> Result<(u64, u32, u64), RenderError> {
    if width == 0 || height == 0 || bytes_per_pixel == 0 {
        return Err(surface_err("zero texture upload dimensions"));
    }
    if width > MAX_SURFACE_DIM || height > MAX_SURFACE_DIM {
        return Err(surface_err("texture upload exceeds max surface dimension"));
    }
    let row_bytes = u64::from(width)
        .checked_mul(bytes_per_pixel as u64)
        .ok_or_else(|| surface_err("texture upload row bytes overflow"))?;
    let align = row_pitch_align.max(1);
    let row_pitch = row_bytes
        .div_ceil(align)
        .checked_mul(align)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| surface_err("texture upload row pitch overflow"))?;
    let total = u64::from(row_pitch) * u64::from(height);
    let expected_len = row_bytes * u64::from(height);
    if (pixel_len as u64) != expected_len {
        return Err(surface_err("texture upload buffer length mismatch"));
    }
    Ok((row_bytes, row_pitch, total))
}

fn upload_buffer_usage() -> vk::BufferUsageFlags {
    vk::BufferUsageFlags::TRANSFER_SRC
        | vk::BufferUsageFlags::UNIFORM_BUFFER
        | vk::BufferUsageFlags::STORAGE_BUFFER
}

pub(crate) struct FrameUploadArena {
    buf: TrackedBuffer,
    ptr: *mut u8,
    cap: u64,
    cursor: u64,
    realloc_count: u64,
}

unsafe impl Send for FrameUploadArena {}

impl FrameUploadArena {
    pub(crate) fn new(
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        cap: u64,
    ) -> Result<Self, RenderError> {
        let cap = cap.max(INITIAL_UPLOAD_ARENA_BYTES);
        let buf = create_buffer(
            device,
            mem_props,
            tracker,
            cap,
            upload_buffer_usage(),
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )?;
        let ptr = buf
            .mapped
            .ok_or_else(|| surface_err("upload arena buffer not mapped"))?
            .as_ptr();
        Ok(Self {
            buf,
            ptr,
            cap,
            cursor: 0,
            realloc_count: 0,
        })
    }

    pub(crate) fn realloc_count(&self) -> u64 {
        self.realloc_count
    }

    pub(crate) fn reset(&mut self) {
        self.cursor = 0;
    }

    fn ensure_space(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        align: u64,
        bytes: u64,
    ) -> Result<u64, RenderError> {
        tracker.maybe_fail("injected vulkan upload arena fault")?;
        let align = align.max(1);
        let off = self.cursor.div_ceil(align) * align;
        if off.checked_add(bytes).is_some_and(|end| end <= self.cap) {
            self.cursor = off + bytes;
            return Ok(off);
        }
        let next_cap = bytes
            .max(self.cap.saturating_mul(2))
            .checked_next_power_of_two()
            .unwrap_or(bytes);
        let next_buf = create_buffer(
            device,
            mem_props,
            tracker,
            next_cap,
            upload_buffer_usage(),
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )?;
        let next_ptr = next_buf
            .mapped
            .ok_or_else(|| surface_err("grown upload arena buffer not mapped"))?
            .as_ptr();
        let old = std::mem::replace(&mut self.buf, next_buf);
        retired.push(old);
        self.ptr = next_ptr;
        self.cap = next_cap;
        self.cursor = bytes;
        self.realloc_count += 1;
        Ok(0)
    }

    pub(crate) fn write_bytes(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        align: u64,
        bytes: &[u8],
    ) -> Result<(vk::Buffer, u64, u64), RenderError> {
        let alloc_len = (bytes.len() as u64).max(MIN_BUFFER_BYTES);
        let off = self.ensure_space(device, mem_props, tracker, retired, align, alloc_len)?;
        unsafe {
            if bytes.is_empty() {
                std::ptr::write_bytes(self.ptr.add(off as usize), 0, alloc_len as usize);
            } else {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    self.ptr.add(off as usize),
                    bytes.len(),
                );
                if (bytes.len() as u64) < alloc_len {
                    std::ptr::write_bytes(
                        self.ptr.add(off as usize + bytes.len()),
                        0,
                        (alloc_len - bytes.len() as u64) as usize,
                    );
                }
            }
        }
        Ok((self.buf.buffer, off, alloc_len))
    }

    pub(crate) fn reserve_strided<T: Pod>(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        align: u64,
        count: usize,
    ) -> Result<(vk::Buffer, u64, *mut T, u64), RenderError> {
        let elem_align = align.max(16);
        let stride = (size_of::<T>() as u64).div_ceil(elem_align) * elem_align;
        let bytes = (count.max(1) as u64) * stride;
        let off = self.ensure_space(device, mem_props, tracker, retired, elem_align, bytes)?;
        let typed = unsafe { self.ptr.add(off as usize).cast::<T>() };
        Ok((self.buf.buffer, off, typed, stride))
    }

    pub(crate) fn alloc_tex_upload(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        retired: &mut Vec<TrackedBuffer>,
        width: u32,
        height: u32,
        bytes_per_pixel: usize,
        pixels: &[u8],
        offset_align: u64,
        row_pitch_align: u64,
    ) -> Result<(vk::Buffer, u64, u32, u64), RenderError> {
        let (row_bytes, row_pitch, total) = checked_tex_upload_layout(
            width,
            height,
            bytes_per_pixel,
            pixels.len(),
            row_pitch_align,
        )?;
        let off = self.ensure_space(
            device,
            mem_props,
            tracker,
            retired,
            offset_align.max(TEXTURE_UPLOAD_ROW_ALIGNMENT),
            total,
        )?;
        let (u, p) = (row_bytes as usize, row_pitch as usize);
        unsafe {
            let dst_base = self.ptr.add(off as usize);
            for row in 0..height as usize {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr().add(row * u),
                    dst_base.add(row * p),
                    u,
                );
            }
        }
        Ok((self.buf.buffer, off, row_pitch, total))
    }
}

pub(crate) struct PendingBufferCopy {
    pub src: vk::Buffer,
    pub src_offset: u64,
    pub dst: vk::Buffer,
    pub size: u64,
}

pub(crate) enum SceneBufferStorage {
    Uma {
        bufs: [TrackedBuffer; FRAME_RING_SLOTS],
        caps: [u64; FRAME_RING_SLOTS],
        bound_mask: [u8; FRAME_RING_SLOTS],
        active_slot: usize,
    },
    Discrete {
        buf: TrackedBuffer,
        cap: u64,
    },
}

pub(crate) struct SceneBuffer {
    storage: SceneBufferStorage,
    usage: vk::BufferUsageFlags,
}

impl SceneBuffer {
    pub(crate) fn new(
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        min_bytes: u64,
        usage: vk::BufferUsageFlags,
        has_unified_memory: bool,
    ) -> Result<Self, RenderError> {
        let cap = min_bytes.max(MIN_BUFFER_BYTES).next_power_of_two();
        if has_unified_memory {
            let mut vec = Vec::with_capacity(FRAME_RING_SLOTS);
            for _ in 0..FRAME_RING_SLOTS {
                vec.push(create_buffer(
                    device,
                    mem_props,
                    tracker,
                    cap,
                    usage,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL
                        | vk::MemoryPropertyFlags::HOST_VISIBLE
                        | vk::MemoryPropertyFlags::HOST_COHERENT,
                )?);
            }
            let mut iter = vec.into_iter();
            let bufs: [TrackedBuffer; FRAME_RING_SLOTS] =
                std::array::from_fn(|_| iter.next().expect("uma scene buffer slot"));
            Ok(Self {
                storage: SceneBufferStorage::Uma {
                    bufs,
                    caps: [cap; FRAME_RING_SLOTS],
                    bound_mask: [0; FRAME_RING_SLOTS],
                    active_slot: 0,
                },
                usage,
            })
        } else {
            let buf = create_buffer(
                device,
                mem_props,
                tracker,
                cap,
                usage | vk::BufferUsageFlags::TRANSFER_DST,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )?;
            Ok(Self {
                storage: SceneBufferStorage::Discrete { buf, cap },
                usage: usage | vk::BufferUsageFlags::TRANSFER_DST,
            })
        }
    }

    pub(crate) fn active_buffer(&self) -> vk::Buffer {
        match &self.storage {
            SceneBufferStorage::Uma {
                bufs, active_slot, ..
            } => bufs[*active_slot].buffer,
            SceneBufferStorage::Discrete { buf, .. } => buf.buffer,
        }
    }

    pub(crate) fn active_size(&self) -> u64 {
        match &self.storage {
            SceneBufferStorage::Uma {
                caps, active_slot, ..
            } => caps[*active_slot],
            SceneBufferStorage::Discrete { cap, .. } => *cap,
        }
    }

    pub(crate) fn mark_bound(&mut self, frame_slot: usize) {
        if let SceneBufferStorage::Uma {
            active_slot,
            bound_mask,
            ..
        } = &mut self.storage
        {
            bound_mask[*active_slot] |= 1u8 << frame_slot;
        }
    }

    pub(crate) fn clear_slot_bound(&mut self, frame_slot: usize) {
        if let SceneBufferStorage::Uma { bound_mask, .. } = &mut self.storage {
            let bit = !(1u8 << frame_slot);
            for m in bound_mask.iter_mut() {
                *m &= bit;
            }
        }
    }

    pub(crate) fn clear_all_bound(&mut self) {
        if let SceneBufferStorage::Uma { bound_mask, .. } = &mut self.storage {
            *bound_mask = [0; FRAME_RING_SLOTS];
        }
    }

    #[cfg(test)]
    pub(crate) fn upload_bytes(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        frame_slot: usize,
        arena: &mut FrameUploadArena,
        retired: &mut Vec<TrackedBuffer>,
        pending_copies: &mut Vec<PendingBufferCopy>,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        self.upload_bytes_sync(
            device,
            mem_props,
            tracker,
            frame_slot,
            None,
            arena,
            retired,
            pending_copies,
            bytes,
        )
    }

    pub(crate) fn upload_bytes_sync(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        frame_slot: usize,
        slot_fences: Option<&[vk::Fence; FRAME_RING_SLOTS]>,
        arena: &mut FrameUploadArena,
        retired: &mut Vec<TrackedBuffer>,
        pending_copies: &mut Vec<PendingBufferCopy>,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        let len = bytes.len() as u64;
        match &mut self.storage {
            SceneBufferStorage::Uma {
                bufs,
                caps,
                bound_mask,
                active_slot,
            } => {
                if bytes.is_empty() {
                    return Ok(());
                }
                let self_bit = 1u8 << frame_slot;
                let target = (0..FRAME_RING_SLOTS)
                    .map(|off| (frame_slot + off) % FRAME_RING_SLOTS)
                    .find(|&b| (bound_mask[b] & !self_bit) == 0)
                    .unwrap_or(frame_slot);
                let wait_mask = bound_mask[target] & !self_bit;
                if wait_mask != 0
                    && let Some(fences) = slot_fences
                {
                    for (k, &fence) in fences.iter().enumerate() {
                        let bit = 1u8 << k;
                        if (wait_mask & bit) != 0 {
                            unsafe {
                                device.wait_for_fences(&[fence], true, FENCE_WAIT_TIMEOUT_NS)
                            }
                            .map_err(surface_err)?;
                            for m in bound_mask.iter_mut() {
                                *m &= !bit;
                            }
                        }
                    }
                }
                bound_mask[target] &= !self_bit;
                if len > caps[target] {
                    let next_cap = len.max(MIN_BUFFER_BYTES).next_power_of_two();
                    let next_buf = create_buffer(
                        device,
                        mem_props,
                        tracker,
                        next_cap,
                        self.usage,
                        vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT,
                        vk::MemoryPropertyFlags::DEVICE_LOCAL
                            | vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT,
                    )?;
                    let old = std::mem::replace(&mut bufs[target], next_buf);
                    retired.push(old);
                    caps[target] = next_cap;
                }
                let ptr = bufs[target]
                    .mapped
                    .ok_or_else(|| surface_err("uma scene buffer not mapped"))?
                    .as_ptr();
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                }
                *active_slot = target;
                Ok(())
            }
            SceneBufferStorage::Discrete { buf, cap } => {
                if bytes.is_empty() {
                    return Ok(());
                }
                if len > *cap {
                    let next_cap = len.max(MIN_BUFFER_BYTES).next_power_of_two();
                    let next_buf = create_buffer(
                        device,
                        mem_props,
                        tracker,
                        next_cap,
                        self.usage,
                        vk::MemoryPropertyFlags::DEVICE_LOCAL,
                        vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    )?;
                    let old = std::mem::replace(buf, next_buf);
                    retired.push(old);
                    *cap = next_cap;
                }
                let (src, src_offset, _) =
                    arena.write_bytes(device, mem_props, tracker, retired, 16, bytes)?;
                pending_copies.push(PendingBufferCopy {
                    src,
                    src_offset,
                    dst: buf.buffer,
                    size: len,
                });
                Ok(())
            }
        }
    }
}

pub(crate) struct SceneGpuBuffers {
    pub clips: SceneBuffer,
    pub quads: SceneBuffer,
    pub tex_quads: SceneBuffer,
    pub standalone_canvas_vb: SceneBuffer,
    pub standalone_canvas_ib: SceneBuffer,
    pub micro_canvas_vb: SceneBuffer,
    pub micro_canvas_ib: SceneBuffer,
    pub canvas_metas: SceneBuffer,
    pub canvas_glows: SceneBuffer,
    pub brand_loaders: SceneBuffer,
}

impl SceneGpuBuffers {
    pub(crate) fn new(
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        tracker: &Arc<GpuMemoryTracker>,
        has_unified_memory: bool,
    ) -> Result<Self, RenderError> {
        let ssbo = vk::BufferUsageFlags::STORAGE_BUFFER;
        let specs = [
            (64 * size_of::<GpuClipEntry>() as u64, ssbo),
            (256 * size_of::<EffectQuad>() as u64, ssbo),
            (1024 * size_of::<TexQuad>() as u64, ssbo),
            (
                256 * size_of::<GpuCanvasVertex>() as u64,
                vk::BufferUsageFlags::VERTEX_BUFFER,
            ),
            (512 * 4, vk::BufferUsageFlags::INDEX_BUFFER),
            (
                256 * size_of::<GpuCanvasVertex>() as u64,
                vk::BufferUsageFlags::VERTEX_BUFFER,
            ),
            (512 * 4, vk::BufferUsageFlags::INDEX_BUFFER),
            (16 * 16, ssbo),
            (16 * size_of::<GpuCanvasGlow>() as u64, ssbo),
            (16 * size_of::<GpuBrandLoader>() as u64, ssbo),
        ];
        let mut bufs = Vec::with_capacity(specs.len());
        for (min_bytes, usage) in specs {
            bufs.push(SceneBuffer::new(
                device,
                mem_props,
                tracker,
                min_bytes,
                usage,
                has_unified_memory,
            )?);
        }
        let mut iter = bufs.into_iter();
        let mut next = || iter.next().expect("vulkan scene buffer");
        Ok(Self {
            clips: next(),
            quads: next(),
            tex_quads: next(),
            standalone_canvas_vb: next(),
            standalone_canvas_ib: next(),
            micro_canvas_vb: next(),
            micro_canvas_ib: next(),
            canvas_metas: next(),
            canvas_glows: next(),
            brand_loaders: next(),
        })
    }

    pub(crate) fn clear_slot_bound(&mut self, frame_slot: usize) {
        for buf in [
            &mut self.clips,
            &mut self.quads,
            &mut self.tex_quads,
            &mut self.standalone_canvas_vb,
            &mut self.standalone_canvas_ib,
            &mut self.micro_canvas_vb,
            &mut self.micro_canvas_ib,
            &mut self.canvas_metas,
            &mut self.canvas_glows,
            &mut self.brand_loaders,
        ] {
            buf.clear_slot_bound(frame_slot);
        }
    }

    pub(crate) fn clear_all_bound(&mut self) {
        for buf in [
            &mut self.clips,
            &mut self.quads,
            &mut self.tex_quads,
            &mut self.standalone_canvas_vb,
            &mut self.standalone_canvas_ib,
            &mut self.micro_canvas_vb,
            &mut self.micro_canvas_ib,
            &mut self.canvas_metas,
            &mut self.canvas_glows,
            &mut self.brand_loaders,
        ] {
            buf.clear_all_bound();
        }
    }
}

pub(crate) struct DescriptorPoolChain {
    device: ash::Device,
    pools: std::sync::Mutex<Vec<vk::DescriptorPool>>,
}

unsafe impl Send for DescriptorPoolChain {}
unsafe impl Sync for DescriptorPoolChain {}

impl DescriptorPoolChain {
    pub(crate) fn new(device: ash::Device) -> Self {
        Self {
            device,
            pools: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn create_pool(device: &ash::Device) -> Result<vk::DescriptorPool, RenderError> {
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                descriptor_count: PERSISTENT_POOL_MAX_SETS,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 256,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER,
                descriptor_count: 256,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC,
                descriptor_count: 256,
            },
        ];
        let info = vk::DescriptorPoolCreateInfo::default()
            .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
            .max_sets(PERSISTENT_POOL_MAX_SETS)
            .pool_sizes(&sizes);
        unsafe { device.create_descriptor_pool(&info, None) }.map_err(surface_err)
    }

    pub(crate) fn allocate_set(
        &self,
        layout: vk::DescriptorSetLayout,
    ) -> Result<(vk::DescriptorPool, vk::DescriptorSet), RenderError> {
        let mut pools = self
            .pools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let layouts = [layout];
        for &pool in pools.iter() {
            let alloc = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&layouts);
            match unsafe { self.device.allocate_descriptor_sets(&alloc) } {
                Ok(sets) => return Ok((pool, sets[0])),
                Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL) => {
                    continue;
                }
                Err(e) => return Err(surface_err(e)),
            }
        }
        let new_pool = Self::create_pool(&self.device)?;
        pools.push(new_pool);
        let alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(new_pool)
            .set_layouts(&layouts);
        let sets = unsafe { self.device.allocate_descriptor_sets(&alloc) }.map_err(surface_err)?;
        Ok((new_pool, sets[0]))
    }

    pub(crate) fn free_set(&self, pool: vk::DescriptorPool, set: vk::DescriptorSet) {
        let _guard = self
            .pools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sets = [set];
        unsafe {
            let _ = self.device.free_descriptor_sets(pool, &sets);
        }
    }
}

impl Drop for DescriptorPoolChain {
    fn drop(&mut self) {
        let mut pools = self
            .pools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pool in pools.drain(..) {
            unsafe {
                self.device.destroy_descriptor_pool(pool, None);
            }
        }
    }
}

pub(crate) struct TransientDescriptorPools {
    device: ash::Device,
    pools: Vec<vk::DescriptorPool>,
    active_idx: usize,
}

unsafe impl Send for TransientDescriptorPools {}

impl TransientDescriptorPools {
    pub(crate) fn new(device: ash::Device) -> Result<Self, RenderError> {
        let initial = Self::create_pool(&device)?;
        Ok(Self {
            device,
            pools: vec![initial],
            active_idx: 0,
        })
    }

    fn create_pool(device: &ash::Device) -> Result<vk::DescriptorPool, RenderError> {
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: TRANSIENT_POOL_MAX_SETS * 2,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER,
                descriptor_count: 64,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC,
                descriptor_count: 64,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                descriptor_count: TRANSIENT_POOL_MAX_SETS,
            },
        ];
        let info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(TRANSIENT_POOL_MAX_SETS)
            .pool_sizes(&sizes);
        unsafe { device.create_descriptor_pool(&info, None) }.map_err(surface_err)
    }

    pub(crate) fn allocate_set(
        &mut self,
        layout: vk::DescriptorSetLayout,
    ) -> Result<vk::DescriptorSet, RenderError> {
        let layouts = [layout];
        loop {
            let pool = self.pools[self.active_idx];
            let alloc = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&layouts);
            match unsafe { self.device.allocate_descriptor_sets(&alloc) } {
                Ok(sets) => return Ok(sets[0]),
                Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL) => {
                    if self.active_idx + 1 < self.pools.len() {
                        self.active_idx += 1;
                    } else {
                        let next = Self::create_pool(&self.device)?;
                        self.pools.push(next);
                        self.active_idx = self.pools.len() - 1;
                    }
                }
                Err(e) => return Err(surface_err(e)),
            }
        }
    }

    pub(crate) fn reset_all(&mut self) -> Result<(), RenderError> {
        for &pool in &self.pools {
            unsafe {
                self.device
                    .reset_descriptor_pool(pool, vk::DescriptorPoolResetFlags::empty())
            }
            .map_err(surface_err)?;
        }
        self.active_idx = 0;
        Ok(())
    }
}

impl Drop for TransientDescriptorPools {
    fn drop(&mut self) {
        for pool in self.pools.drain(..) {
            unsafe {
                self.device.destroy_descriptor_pool(pool, None);
            }
        }
    }
}

pub(crate) struct FrameSlot {
    pub command_pool: vk::CommandPool,
    pub command_buffer: vk::CommandBuffer,
    pub fence: vk::Fence,
    pub image_available: vk::Semaphore,
    pub query_pool: Option<vk::QueryPool>,
    pub has_timestamps: bool,
    pub fence_value: u64,
    pub upload: FrameUploadArena,
    pub transient_pools: TransientDescriptorPools,
    pub retired_buffers: Vec<TrackedBuffer>,
    pub retired_images: Vec<TrackedImage>,
    pub retired_persistent_sets: Vec<(vk::DescriptorPool, vk::DescriptorSet)>,
}

pub(crate) struct FrameRing {
    ctx: Arc<SharedVulkanContext>,
    pub slots: [FrameSlot; FRAME_RING_SLOTS],
    next_fence: u64,
    completed_fence: u64,
    current_slot: usize,
    max_observed_in_flight: usize,
    last_gpu_time_us: Option<f64>,
    fail_begin: bool,
    fail_submit: bool,
}

unsafe impl Send for FrameRing {}

struct SlotInitCleanup<'a> {
    device: &'a ash::Device,
    command_pool: Option<vk::CommandPool>,
    fence: Option<vk::Fence>,
    image_available: Option<vk::Semaphore>,
    query_pool: Option<vk::QueryPool>,
}

impl Drop for SlotInitCleanup<'_> {
    fn drop(&mut self) {
        unsafe {
            if let Some(qp) = self.query_pool.take() {
                self.device.destroy_query_pool(qp, None);
            }
            if let Some(sem) = self.image_available.take() {
                self.device.destroy_semaphore(sem, None);
            }
            if let Some(fence) = self.fence.take() {
                self.device.destroy_fence(fence, None);
            }
            if let Some(cp) = self.command_pool.take() {
                self.device.destroy_command_pool(cp, None);
            }
        }
    }
}

impl FrameRing {
    pub(crate) fn new(
        ctx: &Arc<SharedVulkanContext>,
        tracker: &Arc<GpuMemoryTracker>,
    ) -> Result<Self, RenderError> {
        let device = &ctx.device;
        let mut slot_vec = Vec::with_capacity(FRAME_RING_SLOTS);
        for _ in 0..FRAME_RING_SLOTS {
            let pool_info = vk::CommandPoolCreateInfo::default()
                .flags(vk::CommandPoolCreateFlags::TRANSIENT)
                .queue_family_index(ctx.queue_family_index);
            let command_pool =
                unsafe { device.create_command_pool(&pool_info, None) }.map_err(surface_err)?;
            let mut guard = SlotInitCleanup {
                device,
                command_pool: Some(command_pool),
                fence: None,
                image_available: None,
                query_pool: None,
            };
            let cmd_alloc = vk::CommandBufferAllocateInfo::default()
                .command_pool(command_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            let command_buffer =
                unsafe { device.allocate_command_buffers(&cmd_alloc) }.map_err(surface_err)?[0];
            let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
            let fence = unsafe { device.create_fence(&fence_info, None) }.map_err(surface_err)?;
            guard.fence = Some(fence);
            let sem_info = vk::SemaphoreCreateInfo::default();
            let image_available =
                unsafe { device.create_semaphore(&sem_info, None) }.map_err(surface_err)?;
            guard.image_available = Some(image_available);
            let query_pool = if ctx.timestamp_valid_bits > 0 && ctx.timestamp_period_ns > 0.0 {
                let qp_info = vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(2);
                unsafe { device.create_query_pool(&qp_info, None) }.ok()
            } else {
                None
            };
            guard.query_pool = query_pool;
            let upload =
                FrameUploadArena::new(device, &ctx.mem_props, tracker, INITIAL_UPLOAD_ARENA_BYTES)?;
            let transient_pools = TransientDescriptorPools::new(device.clone())?;
            guard.query_pool = None;
            guard.image_available = None;
            guard.fence = None;
            guard.command_pool = None;
            slot_vec.push(FrameSlot {
                command_pool,
                command_buffer,
                fence,
                image_available,
                query_pool,
                has_timestamps: false,
                fence_value: 0,
                upload,
                transient_pools,
                retired_buffers: Vec::new(),
                retired_images: Vec::new(),
                retired_persistent_sets: Vec::new(),
            });
        }
        let mut iter = slot_vec.into_iter();
        let slots: [FrameSlot; FRAME_RING_SLOTS] =
            std::array::from_fn(|_| iter.next().expect("vulkan frame slots"));
        Ok(Self {
            ctx: Arc::clone(ctx),
            slots,
            next_fence: 1,
            completed_fence: 0,
            current_slot: 0,
            max_observed_in_flight: 0,
            last_gpu_time_us: None,
            fail_begin: false,
            fail_submit: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn set_test_faults(&mut self, begin: bool, submit: bool) {
        self.fail_begin = begin;
        self.fail_submit = submit;
    }

    pub(crate) fn allocator_count(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn max_observed_in_flight(&self) -> usize {
        self.max_observed_in_flight
    }

    pub(crate) fn last_gpu_time_us_opt(&self) -> Option<f64> {
        self.last_gpu_time_us
    }

    pub(crate) fn last_gpu_time_us(&self) -> f64 {
        self.last_gpu_time_us.unwrap_or(0.0)
    }

    fn read_slot_timestamps(&mut self, slot_idx: usize) {
        let slot = &mut self.slots[slot_idx];
        if !slot.has_timestamps {
            return;
        }
        slot.has_timestamps = false;
        let Some(qp) = slot.query_pool else {
            return;
        };
        let period_ns = f64::from(self.ctx.timestamp_period_ns);
        if !(period_ns.is_finite() && period_ns > 0.0) {
            return;
        }
        let mut results = [0u64; 2];
        if unsafe {
            self.ctx.device.get_query_pool_results(
                qp,
                0,
                &mut results,
                vk::QueryResultFlags::TYPE_64,
            )
        }
        .is_ok()
            && let Some(delta) = results[1].checked_sub(results[0])
        {
            let us = (delta as f64) * period_ns / 1000.0;
            if us.is_finite() {
                self.last_gpu_time_us = Some(us);
            }
        }
    }

    pub(crate) fn upload_arena_realloc_count(&self) -> u64 {
        self.slots.iter().map(|s| s.upload.realloc_count()).sum()
    }

    pub(crate) fn completed_fence(&self) -> u64 {
        self.completed_fence
    }

    pub(crate) fn slot_fences(&self) -> [vk::Fence; FRAME_RING_SLOTS] {
        std::array::from_fn(|i| self.slots[i].fence)
    }

    pub(crate) fn reset_slot_acquire_semaphore(&mut self, slot_idx: usize) {
        let _ = self.ctx.device_wait_idle();
        let sem_info = vk::SemaphoreCreateInfo::default();
        if let Ok(new_sem) = unsafe { self.ctx.device.create_semaphore(&sem_info, None) } {
            let old = std::mem::replace(&mut self.slots[slot_idx].image_available, new_sem);
            unsafe {
                self.ctx.device.destroy_semaphore(old, None);
            }
        }
    }

    pub(crate) fn wait_current_slot(
        &mut self,
        persistent_pools: Option<&DescriptorPoolChain>,
    ) -> Result<(usize, vk::Semaphore), RenderError> {
        let slot_idx = self.current_slot;
        let fence = self.slots[slot_idx].fence;
        unsafe {
            self.ctx
                .device
                .wait_for_fences(&[fence], true, FENCE_WAIT_TIMEOUT_NS)
        }
        .map_err(surface_err)?;
        let fv = self.slots[slot_idx].fence_value;
        self.completed_fence = self.completed_fence.max(fv);
        self.read_slot_timestamps(slot_idx);
        let slot = &mut self.slots[slot_idx];
        slot.retired_buffers.clear();
        slot.retired_images.clear();
        if let Some(pools) = persistent_pools {
            for (pool, set) in slot.retired_persistent_sets.drain(..) {
                pools.free_set(pool, set);
            }
        }
        slot.upload.reset();
        slot.transient_pools.reset_all()?;
        Ok((slot_idx, slot.image_available))
    }

    pub(crate) fn begin_slot_commands(
        &mut self,
        slot_idx: usize,
    ) -> Result<vk::CommandBuffer, RenderError> {
        if self.fail_begin {
            return Err(surface_err("injected begin fault"));
        }
        let slot = &mut self.slots[slot_idx];
        unsafe {
            self.ctx
                .device
                .reset_command_pool(slot.command_pool, vk::CommandPoolResetFlags::empty())
        }
        .map_err(surface_err)?;
        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        unsafe {
            self.ctx
                .device
                .begin_command_buffer(slot.command_buffer, &begin_info)
        }
        .map_err(surface_err)?;
        if let Some(qp) = slot.query_pool {
            unsafe {
                self.ctx
                    .device
                    .cmd_reset_query_pool(slot.command_buffer, qp, 0, 2);
                self.ctx.device.cmd_write_timestamp2(
                    slot.command_buffer,
                    vk::PipelineStageFlags2::TOP_OF_PIPE,
                    qp,
                    0,
                );
            }
        }
        Ok(slot.command_buffer)
    }

    pub(crate) fn submit_slot(
        &mut self,
        slot_idx: usize,
        wait_sem: Option<(vk::Semaphore, vk::PipelineStageFlags2)>,
        signal_sem: Option<(vk::Semaphore, vk::PipelineStageFlags2)>,
    ) -> Result<u64, RenderError> {
        if self.fail_submit {
            return Err(surface_err("injected submit fault"));
        }
        let slot = &mut self.slots[slot_idx];
        if let Some(qp) = slot.query_pool {
            unsafe {
                self.ctx.device.cmd_write_timestamp2(
                    slot.command_buffer,
                    vk::PipelineStageFlags2::ALL_COMMANDS,
                    qp,
                    1,
                );
            }
            slot.has_timestamps = true;
        }
        unsafe { self.ctx.device.end_command_buffer(slot.command_buffer) }.map_err(surface_err)?;
        unsafe { self.ctx.device.reset_fences(&[slot.fence]) }.map_err(surface_err)?;
        let cmd_info = [vk::CommandBufferSubmitInfo::default().command_buffer(slot.command_buffer)];
        let wait_infos: [vk::SemaphoreSubmitInfo<'_>; 1];
        let wait_slice = if let Some((sem, stage)) = wait_sem {
            wait_infos = [vk::SemaphoreSubmitInfo::default()
                .semaphore(sem)
                .stage_mask(stage)];
            &wait_infos[..]
        } else {
            &[]
        };
        let signal_infos: [vk::SemaphoreSubmitInfo<'_>; 1];
        let signal_slice = if let Some((sem, stage)) = signal_sem {
            signal_infos = [vk::SemaphoreSubmitInfo::default()
                .semaphore(sem)
                .stage_mask(stage)];
            &signal_infos[..]
        } else {
            &[]
        };
        let submit = [vk::SubmitInfo2::default()
            .wait_semaphore_infos(wait_slice)
            .command_buffer_infos(&cmd_info)
            .signal_semaphore_infos(signal_slice)];
        self.ctx
            .queue_submit2(&submit, slot.fence)
            .map_err(surface_err)?;
        let fv = self.next_fence;
        self.next_fence += 1;
        slot.fence_value = fv;
        let mut in_flight = 0usize;
        for s in &self.slots {
            if s.fence_value > self.completed_fence
                && unsafe { self.ctx.device.get_fence_status(s.fence) } == Ok(false)
            {
                in_flight += 1;
            }
        }
        self.max_observed_in_flight = self.max_observed_in_flight.max(in_flight);
        self.current_slot = (slot_idx + 1) % FRAME_RING_SLOTS;
        Ok(fv)
    }

    pub(crate) fn drain(&mut self, persistent_pools: Option<&DescriptorPoolChain>) {
        let fences: [vk::Fence; FRAME_RING_SLOTS] = std::array::from_fn(|i| self.slots[i].fence);
        let _ = unsafe {
            self.ctx
                .device
                .wait_for_fences(&fences, true, FENCE_WAIT_TIMEOUT_NS)
        };
        let latest_timed = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.has_timestamps && s.fence_value > 0)
            .max_by_key(|(_, s)| s.fence_value)
            .map(|(i, _)| i);
        if let Some(idx) = latest_timed {
            self.read_slot_timestamps(idx);
        }
        for slot in &mut self.slots {
            slot.has_timestamps = false;
            self.completed_fence = self.completed_fence.max(slot.fence_value);
            slot.retired_buffers.clear();
            slot.retired_images.clear();
            if let Some(pools) = persistent_pools {
                for (pool, set) in slot.retired_persistent_sets.drain(..) {
                    pools.free_set(pool, set);
                }
            }
        }
    }
}

impl Drop for FrameRing {
    fn drop(&mut self) {
        self.drain(None);
        for slot in &mut self.slots {
            unsafe {
                if let Some(qp) = slot.query_pool {
                    self.ctx.device.destroy_query_pool(qp, None);
                }
                self.ctx
                    .device
                    .destroy_semaphore(slot.image_available, None);
                self.ctx.device.destroy_fence(slot.fence, None);
                self.ctx
                    .device
                    .destroy_command_pool(slot.command_pool, None);
            }
        }
    }
}
