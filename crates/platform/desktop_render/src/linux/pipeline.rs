use std::{
    ffi::CStr,
    fs,
    mem::size_of,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

use ash::vk;
use bytemuck::{Pod, Zeroable};
use sha2::{Digest, Sha256};

use crate::{capacity::device_init_err, error::RenderError, packet::GpuCanvasVertex};

pub(crate) const P_QUAD: usize = 0;
pub(crate) const P_TEX: usize = 1;
pub(crate) const P_CANVAS: usize = 2;
pub(crate) const P_CANVAS_GLOW: usize = 3;
pub(crate) const P_LAYER: usize = 4;
pub(crate) const P_KAWASE_DOWN: usize = 5;
pub(crate) const P_BD_COMP: usize = 6;
pub(crate) const P_BRAND_LOADER: usize = 7;

pub(crate) const PSO_COUNT: usize = 8;
pub(crate) const TIER_A_PSOS: [usize; 4] = [P_QUAD, P_TEX, P_KAWASE_DOWN, P_BD_COMP];
pub(crate) const TIER_B_PSOS: [usize; 4] = [P_CANVAS, P_CANVAS_GLOW, P_LAYER, P_BRAND_LOADER];

const PSO_CACHE_MAGIC: &[u8; 8] = b"KXVKPSO1";
const PSO_CACHE_VERSION: u32 = 3;
const PSO_CACHE_HEADER_LEN: usize = 8 + 32;

const VS_QUAD: &[u8] = include_bytes!("shaders/vs_quad.spv");
const FS_QUAD: &[u8] = include_bytes!("shaders/fs_quad.spv");
const VS_TEX: &[u8] = include_bytes!("shaders/vs_tex.spv");
const FS_TEX: &[u8] = include_bytes!("shaders/fs_tex.spv");
const VS_CANVAS: &[u8] = include_bytes!("shaders/vs_canvas.spv");
const FS_CANVAS: &[u8] = include_bytes!("shaders/fs_canvas.spv");
const VS_CANVAS_GLOW: &[u8] = include_bytes!("shaders/vs_canvas_glow.spv");
const FS_CANVAS_GLOW: &[u8] = include_bytes!("shaders/fs_canvas_glow.spv");
const VS_FULLSCREEN: &[u8] = include_bytes!("shaders/vs_fullscreen.spv");
const FS_LAYER: &[u8] = include_bytes!("shaders/fs_layer.spv");
const FS_KAWASE_DOWN: &[u8] = include_bytes!("shaders/fs_kawase_down.spv");
const VS_BACKDROP_COMPOSITE: &[u8] = include_bytes!("shaders/vs_backdrop_composite.spv");
const FS_BACKDROP_COMPOSITE: &[u8] = include_bytes!("shaders/fs_backdrop_composite.spv");
const VS_BRAND_LOADER: &[u8] = include_bytes!("shaders/vs_brand_loader.spv");
const FS_BRAND_LOADER: &[u8] = include_bytes!("shaders/fs_brand_loader.spv");

#[derive(Clone, Copy)]
pub(crate) enum LayoutKind {
    Data,
    Tex,
    Layer,
}

#[derive(Clone, Copy)]
enum BlendKind {
    Opaque,
    PremulOver,
    DualSourceReplace,
}

const PSO_SPECS: [(LayoutKind, &[u8], &[u8], bool, BlendKind); PSO_COUNT] = [
    (
        LayoutKind::Data,
        VS_QUAD,
        FS_QUAD,
        false,
        BlendKind::PremulOver,
    ),
    (
        LayoutKind::Tex,
        VS_TEX,
        FS_TEX,
        false,
        BlendKind::PremulOver,
    ),
    (
        LayoutKind::Data,
        VS_CANVAS,
        FS_CANVAS,
        true,
        BlendKind::PremulOver,
    ),
    (
        LayoutKind::Data,
        VS_CANVAS_GLOW,
        FS_CANVAS_GLOW,
        false,
        BlendKind::PremulOver,
    ),
    (
        LayoutKind::Layer,
        VS_FULLSCREEN,
        FS_LAYER,
        false,
        BlendKind::PremulOver,
    ),
    (
        LayoutKind::Layer,
        VS_FULLSCREEN,
        FS_KAWASE_DOWN,
        false,
        BlendKind::Opaque,
    ),
    (
        LayoutKind::Layer,
        VS_BACKDROP_COMPOSITE,
        FS_BACKDROP_COMPOSITE,
        false,
        BlendKind::DualSourceReplace,
    ),
    (
        LayoutKind::Data,
        VS_BRAND_LOADER,
        FS_BRAND_LOADER,
        false,
        BlendKind::PremulOver,
    ),
];

const ALL_SPVS: [&[u8]; 15] = [
    VS_QUAD,
    FS_QUAD,
    VS_TEX,
    FS_TEX,
    VS_CANVAS,
    FS_CANVAS,
    VS_CANVAS_GLOW,
    FS_CANVAS_GLOW,
    VS_FULLSCREEN,
    FS_LAYER,
    FS_KAWASE_DOWN,
    VS_BACKDROP_COMPOSITE,
    FS_BACKDROP_COMPOSITE,
    VS_BRAND_LOADER,
    FS_BRAND_LOADER,
];

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct PushConstants {
    pub viewport: [f32; 2],
    pub inv_viewport: [f32; 2],
    pub base_instance: u32,
    pub extra_idx: u32,
    pub pad0: u32,
    pub pad1: u32,
}

const _: () = assert!(size_of::<PushConstants>() == 32);

pub(crate) struct PipelineLayouts {
    device: ash::Device,
    pub bgl_frame: vk::DescriptorSetLayout,
    pub bgl_data: vk::DescriptorSetLayout,
    pub bgl_layer: vk::DescriptorSetLayout,
    pub bgl_tex: vk::DescriptorSetLayout,
    pub pl_data: vk::PipelineLayout,
    pub pl_tex: vk::PipelineLayout,
    pub pl_layer: vk::PipelineLayout,
}

unsafe impl Send for PipelineLayouts {}
unsafe impl Sync for PipelineLayouts {}

impl PipelineLayouts {
    pub(crate) fn new(device: ash::Device) -> Result<Self, RenderError> {
        let mk_dsl = |bindings: &[vk::DescriptorSetLayoutBinding<'_>]| {
            let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(bindings);
            unsafe { device.create_descriptor_set_layout(&info, None) }.map_err(device_init_err)
        };
        let vf = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
        let bgl_frame = mk_dsl(&[
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vf),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vf),
        ])?;
        let bgl_data = mk_dsl(&[vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(vf)])?;
        let bgl_layer = mk_dsl(&[
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC)
                .descriptor_count(1)
                .stage_flags(vf),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ])?;
        let bgl_tex = mk_dsl(&[vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)])?;
        let push_ranges = [vk::PushConstantRange::default()
            .stage_flags(vf)
            .offset(0)
            .size(size_of::<PushConstants>() as u32)];
        let mk_pl = |set_layouts: &[vk::DescriptorSetLayout]| {
            let info = vk::PipelineLayoutCreateInfo::default()
                .set_layouts(set_layouts)
                .push_constant_ranges(&push_ranges);
            unsafe { device.create_pipeline_layout(&info, None) }.map_err(device_init_err)
        };
        let pl_data = mk_pl(&[bgl_frame, bgl_data])?;
        let pl_tex = mk_pl(&[bgl_frame, bgl_data, bgl_tex])?;
        let pl_layer = mk_pl(&[bgl_frame, bgl_layer])?;
        Ok(Self {
            device,
            bgl_frame,
            bgl_data,
            bgl_layer,
            bgl_tex,
            pl_data,
            pl_tex,
            pl_layer,
        })
    }

    pub(crate) fn for_kind(&self, kind: LayoutKind) -> vk::PipelineLayout {
        match kind {
            LayoutKind::Data => self.pl_data,
            LayoutKind::Tex => self.pl_tex,
            LayoutKind::Layer => self.pl_layer,
        }
    }
}

impl Drop for PipelineLayouts {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline_layout(self.pl_data, None);
            self.device.destroy_pipeline_layout(self.pl_tex, None);
            self.device.destroy_pipeline_layout(self.pl_layer, None);
            self.device
                .destroy_descriptor_set_layout(self.bgl_frame, None);
            self.device
                .destroy_descriptor_set_layout(self.bgl_data, None);
            self.device
                .destroy_descriptor_set_layout(self.bgl_layer, None);
            self.device
                .destroy_descriptor_set_layout(self.bgl_tex, None);
        }
    }
}

pub(crate) struct PsoSlotCell(OnceLock<vk::Pipeline>);

unsafe impl Send for PsoSlotCell {}
unsafe impl Sync for PsoSlotCell {}

impl PsoSlotCell {
    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }

    fn get(&self) -> Option<vk::Pipeline> {
        self.0.get().copied()
    }

    pub(crate) fn set(&self, pso: vk::Pipeline) {
        let _ = self.0.set(pso);
    }
}

pub(crate) struct PsoBank {
    device: ash::Device,
    pipeline_cache: vk::PipelineCache,
    layouts: Arc<PipelineLayouts>,
    slots: Arc<[PsoSlotCell; PSO_COUNT]>,
    bg_join: Mutex<Option<JoinHandle<Result<(), RenderError>>>>,
    bg_err: Mutex<Option<RenderError>>,
    #[cfg(test)]
    cache_hit: bool,
}

unsafe impl Send for PsoBank {}
unsafe impl Sync for PsoBank {}

impl PsoBank {
    pub(crate) fn from_split(
        device: ash::Device,
        pipeline_cache: vk::PipelineCache,
        layouts: Arc<PipelineLayouts>,
        slots: Arc<[PsoSlotCell; PSO_COUNT]>,
        bg_handle: JoinHandle<Result<(), RenderError>>,
        cache_hit: bool,
    ) -> Self {
        #[cfg(not(test))]
        let _ = cache_hit;
        Self {
            device,
            pipeline_cache,
            layouts,
            slots,
            bg_join: Mutex::new(Some(bg_handle)),
            bg_err: Mutex::new(None),
            #[cfg(test)]
            cache_hit,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_ready(
        device: ash::Device,
        pipeline_cache: vk::PipelineCache,
        layouts: Arc<PipelineLayouts>,
        psos: [vk::Pipeline; PSO_COUNT],
        cache_hit: bool,
    ) -> Self {
        let slots: Arc<[PsoSlotCell; PSO_COUNT]> =
            Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
        for (idx, pso) in psos.into_iter().enumerate() {
            slots[idx].set(pso);
        }
        Self {
            device,
            pipeline_cache,
            layouts,
            slots,
            bg_join: Mutex::new(None),
            bg_err: Mutex::new(None),
            cache_hit,
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_hit(&self) -> bool {
        self.cache_hit
    }

    #[cfg(test)]
    pub(crate) fn is_ready(&self, idx: usize) -> bool {
        self.slots[idx].get().is_some()
    }

    pub(crate) fn wait_all_ready(&self) -> Result<(), RenderError> {
        let mut join_guard = self
            .bg_join
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(h) = join_guard.take() {
            let res = h.join().expect("vulkan pso worker thread");
            if let Err(err) = res {
                let mut err_slot = self
                    .bg_err
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *err_slot = Some(err);
            }
        }
        drop(join_guard);
        let err_slot = self
            .bg_err
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(err) = err_slot.as_ref() {
            return Err(RenderError::DeviceInit(err.to_string().into()));
        }
        Ok(())
    }

    pub(crate) fn try_get(&self, idx: usize) -> Result<vk::Pipeline, RenderError> {
        if let Some(pso) = self.slots[idx].get() {
            return Ok(pso);
        }
        self.wait_all_ready()?;
        self.slots[idx]
            .get()
            .ok_or_else(|| RenderError::DeviceInit("missing compiled vulkan pipeline".into()))
    }
}

impl Drop for PsoBank {
    fn drop(&mut self) {
        let _ = self.wait_all_ready();
        for cell in self.slots.iter() {
            if let Some(pso) = cell.get() {
                unsafe {
                    self.device.destroy_pipeline(pso, None);
                }
            }
        }
        if self.pipeline_cache != vk::PipelineCache::null() {
            unsafe {
                self.device
                    .destroy_pipeline_cache(self.pipeline_cache, None);
            }
        }
        std::hint::black_box(&self.layouts);
    }
}

pub(crate) fn spv_bytes_to_words(bytes: &[u8]) -> Result<Vec<u32>, RenderError> {
    if !bytes.len().is_multiple_of(4) || bytes.len() < 20 {
        return Err(device_init_err("invalid SPIR-V bytecode length"));
    }
    let words: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect();
    if words[0] != 0x0723_0203 {
        return Err(device_init_err("invalid SPIR-V magic number"));
    }
    Ok(words)
}

fn create_shader_module(
    device: &ash::Device,
    bytes: &[u8],
) -> Result<vk::ShaderModule, RenderError> {
    let words = spv_bytes_to_words(bytes)?;
    let info = vk::ShaderModuleCreateInfo::default().code(&words);
    unsafe { device.create_shader_module(&info, None) }.map_err(device_init_err)
}

pub(crate) fn compile_graphics_pipeline(
    device: &ash::Device,
    pipeline_cache: vk::PipelineCache,
    layouts: &PipelineLayouts,
    render_format: vk::Format,
    supports_dual_src_blend: bool,
    idx: usize,
) -> Result<vk::Pipeline, RenderError> {
    let (layout_kind, vs_bytes, fs_bytes, has_vb, blend) = PSO_SPECS[idx];
    let vs_mod = create_shader_module(device, vs_bytes)?;
    let fs_mod = match create_shader_module(device, fs_bytes) {
        Ok(m) => m,
        Err(e) => {
            unsafe {
                device.destroy_shader_module(vs_mod, None);
            }
            return Err(e);
        }
    };
    let entry_name: &CStr = c"main";
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vs_mod)
            .name(entry_name),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(fs_mod)
            .name(entry_name),
    ];
    const _: () = assert!(size_of::<GpuCanvasVertex>() == 36);
    let canvas_bindings = [vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(size_of::<GpuCanvasVertex>() as u32)
        .input_rate(vk::VertexInputRate::VERTEX)];
    let canvas_attrs = [
        vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(0),
        vk::VertexInputAttributeDescription::default()
            .location(1)
            .binding(0)
            .format(vk::Format::R32G32B32A32_SFLOAT)
            .offset(8),
        vk::VertexInputAttributeDescription::default()
            .location(2)
            .binding(0)
            .format(vk::Format::R32_SFLOAT)
            .offset(24),
        vk::VertexInputAttributeDescription::default()
            .location(3)
            .binding(0)
            .format(vk::Format::R32_SFLOAT)
            .offset(28),
        vk::VertexInputAttributeDescription::default()
            .location(4)
            .binding(0)
            .format(vk::Format::R32_UINT)
            .offset(32),
    ];
    let vertex_input = if has_vb {
        vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&canvas_bindings)
            .vertex_attribute_descriptions(&canvas_attrs)
    } else {
        vk::PipelineVertexInputStateCreateInfo::default()
    };
    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST)
        .primitive_restart_enable(false);
    let viewport_state = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let rasterizer = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let blend_attachment = [match blend {
        BlendKind::Opaque => vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::RGBA),
        BlendKind::PremulOver => vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA),
        BlendKind::DualSourceReplace => {
            let dst_factor = if supports_dual_src_blend {
                vk::BlendFactor::ONE_MINUS_SRC1_ALPHA
            } else {
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA
            };
            vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(dst_factor)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(dst_factor)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA)
        }
    }];
    let color_blend =
        vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachment);
    let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic_state =
        vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
    let color_formats = [render_format];
    let mut rendering_info =
        vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&color_formats);
    let gp_info = [vk::GraphicsPipelineCreateInfo::default()
        .push_next(&mut rendering_info)
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&input_assembly)
        .viewport_state(&viewport_state)
        .rasterization_state(&rasterizer)
        .multisample_state(&multisample)
        .color_blend_state(&color_blend)
        .dynamic_state(&dynamic_state)
        .layout(layouts.for_kind(layout_kind))];
    let res = unsafe { device.create_graphics_pipelines(pipeline_cache, &gp_info, None) };
    unsafe {
        device.destroy_shader_module(vs_mod, None);
        device.destroy_shader_module(fs_mod, None);
    }
    match res {
        Ok(pipes) => Ok(pipes[0]),
        Err((pipes, err)) => {
            for p in pipes {
                if p != vk::Pipeline::null() {
                    unsafe {
                        device.destroy_pipeline(p, None);
                    }
                }
            }
            Err(device_init_err(err))
        }
    }
}

pub(crate) fn compute_pso_cache_digest_with_dual_src(
    render_format: vk::Format,
    adapter_key: [u32; 4],
    driver_version: u32,
    pipeline_cache_uuid: [u8; vk::UUID_SIZE],
    supports_dual_src_blend: bool,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PSO_CACHE_VERSION.to_le_bytes());
    hasher.update(render_format.as_raw().to_le_bytes());
    hasher.update([u8::from(supports_dual_src_blend)]);
    for word in adapter_key {
        hasher.update(word.to_le_bytes());
    }
    hasher.update(driver_version.to_le_bytes());
    hasher.update(pipeline_cache_uuid);
    for spv in ALL_SPVS {
        hasher.update((spv.len() as u64).to_le_bytes());
        hasher.update(spv);
    }
    hasher.finalize().into()
}

pub(crate) fn hex_digest(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

pub(crate) fn encode_pso_cache_file(digest: &[u8; 32], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PSO_CACHE_HEADER_LEN + payload.len());
    out.extend_from_slice(PSO_CACHE_MAGIC);
    out.extend_from_slice(digest);
    out.extend_from_slice(payload);
    out
}

pub(crate) fn decode_pso_cache_file<'a>(
    raw: &'a [u8],
    expected_digest: &[u8; 32],
) -> Option<&'a [u8]> {
    if raw.len() <= PSO_CACHE_HEADER_LEN {
        return None;
    }
    if &raw[..8] != PSO_CACHE_MAGIC || &raw[8..PSO_CACHE_HEADER_LEN] != expected_digest {
        return None;
    }
    Some(&raw[PSO_CACHE_HEADER_LEN..])
}

pub(crate) fn default_pso_cache_dir() -> Option<PathBuf> {
    pso_cache_dir_from_env(
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

pub(crate) fn pso_cache_dir_from_env(
    xdg_cache_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    xdg_cache_home
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| home.map(|h| h.join(".cache")))
        .map(|base| base.join("kytrix"))
}

pub(crate) fn pso_cache_file_path(
    cache_dir: Option<&Path>,
    render_format: vk::Format,
    digest: &[u8; 32],
) -> Option<PathBuf> {
    cache_dir.map(|dir| {
        dir.join(format!(
            "vulkan_pso_v1_{}_{}.bin",
            render_format.as_raw(),
            hex_digest(digest)
        ))
    })
}

static PSO_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write_pso_cache_atomic_with(
    path: &Path,
    bytes: &[u8],
    mkdir: &mut dyn FnMut(&Path) -> std::io::Result<()>,
    write: &mut dyn FnMut(&Path, &[u8]) -> std::io::Result<()>,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        mkdir(parent)?;
    }
    let seq = PSO_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    write(&tmp, bytes)?;
    rename(&tmp, path)
}

pub(crate) fn write_pso_cache_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_pso_cache_atomic_with(
        path,
        bytes,
        &mut |p| fs::create_dir_all(p),
        &mut |p, b| fs::write(p, b),
        &mut |a, b| fs::rename(a, b),
    )
}

pub(crate) fn compile_indices_parallel_with(
    indices: &[usize],
    compile_one: &(dyn Fn(usize) -> Result<vk::Pipeline, RenderError> + Sync),
) -> Result<Vec<(usize, vk::Pipeline)>, RenderError> {
    let results: Vec<Result<(usize, vk::Pipeline), RenderError>> = thread::scope(|scope| {
        let handles: Vec<_> = indices
            .iter()
            .map(|&idx| scope.spawn(move || compile_one(idx).map(|pso| (idx, pso))))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("vulkan pso compile thread"))
            .collect()
    });
    let mut out = Vec::with_capacity(indices.len());
    for item in results {
        out.push(item?);
    }
    Ok(out)
}

fn create_pipeline_cache_with_payload(
    device: &ash::Device,
    payload: Option<&[u8]>,
) -> Result<(vk::PipelineCache, bool), RenderError> {
    if let Some(bytes) = payload {
        let info = vk::PipelineCacheCreateInfo::default().initial_data(bytes);
        if let Ok(cache) = unsafe { device.create_pipeline_cache(&info, None) } {
            return Ok((cache, true));
        }
    }
    let info = vk::PipelineCacheCreateInfo::default();
    let cache = unsafe { device.create_pipeline_cache(&info, None) }.map_err(device_init_err)?;
    Ok((cache, false))
}

pub(crate) fn create_pso_bank_with_cache(
    device: &ash::Device,
    layouts: Arc<PipelineLayouts>,
    render_format: vk::Format,
    adapter_key: [u32; 4],
    driver_version: u32,
    pipeline_cache_uuid: [u8; vk::UUID_SIZE],
    cache_path: Option<PathBuf>,
) -> Result<PsoBank, RenderError> {
    create_pso_bank_with_cache_dual_src(
        device,
        layouts,
        render_format,
        adapter_key,
        driver_version,
        pipeline_cache_uuid,
        false,
        cache_path,
    )
}

pub(crate) fn create_pso_bank_with_cache_dual_src(
    device: &ash::Device,
    layouts: Arc<PipelineLayouts>,
    render_format: vk::Format,
    adapter_key: [u32; 4],
    driver_version: u32,
    pipeline_cache_uuid: [u8; vk::UUID_SIZE],
    supports_dual_src_blend: bool,
    cache_path: Option<PathBuf>,
) -> Result<PsoBank, RenderError> {
    let digest = compute_pso_cache_digest_with_dual_src(
        render_format,
        adapter_key,
        driver_version,
        pipeline_cache_uuid,
        supports_dual_src_blend,
    );
    let raw_cache = cache_path.as_deref().and_then(|p| fs::read(p).ok());
    let payload = raw_cache
        .as_deref()
        .and_then(|raw| decode_pso_cache_file(raw, &digest));
    let (pipeline_cache, cache_hit) = create_pipeline_cache_with_payload(device, payload)?;

    let slots: Arc<[PsoSlotCell; PSO_COUNT]> =
        Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    let tier_a = compile_indices_parallel_with(&TIER_A_PSOS, &|idx| {
        compile_graphics_pipeline(
            device,
            pipeline_cache,
            &layouts,
            render_format,
            supports_dual_src_blend,
            idx,
        )
    });
    let tier_a = match tier_a {
        Ok(v) => v,
        Err(e) => {
            unsafe {
                device.destroy_pipeline_cache(pipeline_cache, None);
            }
            return Err(e);
        }
    };
    for (idx, pso) in tier_a {
        slots[idx].set(pso);
    }

    let bg_device = device.clone();
    let bg_layouts = Arc::clone(&layouts);
    let bg_slots = Arc::clone(&slots);
    let bg_handle = thread::Builder::new()
        .name(String::from("kytrix-vulkan-pso-bg"))
        .spawn(move || {
            let compiled = compile_indices_parallel_with(&TIER_B_PSOS, &|idx| {
                compile_graphics_pipeline(
                    &bg_device,
                    pipeline_cache,
                    &bg_layouts,
                    render_format,
                    supports_dual_src_blend,
                    idx,
                )
            })?;
            for (idx, pso) in compiled {
                bg_slots[idx].set(pso);
            }
            if !cache_hit
                && let Some(path) = cache_path.as_deref()
                && let Ok(data) = unsafe { bg_device.get_pipeline_cache_data(pipeline_cache) }
                && !data.is_empty()
            {
                let file_bytes = encode_pso_cache_file(&digest, &data);
                let _ = write_pso_cache_atomic(path, &file_bytes);
            }
            Ok(())
        })
        .expect("spawn vulkan pso background compiler");

    Ok(PsoBank::from_split(
        device.clone(),
        pipeline_cache,
        layouts,
        slots,
        bg_handle,
        cache_hit,
    ))
}
