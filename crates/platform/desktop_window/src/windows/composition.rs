use std::{ffi::c_void, ops::Deref, ptr::NonNull};

use parking_lot::Mutex;
use windows::{
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::{
        IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffect_Vtbl, IGraphicsEffectSource,
        IGraphicsEffectSource_Impl, IGraphicsEffectSource_Vtbl,
    },
    System::DispatcherQueueController,
    UI::Composition::{
        CompositionBackdropBrush, CompositionBitmapInterpolationMode, CompositionBrush,
        CompositionEffectBrush, CompositionEffectSourceParameter, CompositionStretch,
        CompositionSurfaceBrush, Compositor, ContainerVisual, Desktop::DesktopWindowTarget,
        SpriteVisual, Visual,
    },
    Win32::{
        Foundation::{E_INVALIDARG, HWND, RPC_E_CHANGED_MODE},
        Graphics::{
            Direct2D::{
                CLSID_D2D1ColorMatrix, CLSID_D2D1GammaTransfer, CLSID_D2D1GaussianBlur,
                Common::{D2D1_BORDER_MODE_HARD, D2D1_COLORMATRIX_ALPHA_MODE_PREMULTIPLIED},
                D2D1_COLORMATRIX_PROP_ALPHA_MODE, D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT,
                D2D1_COLORMATRIX_PROP_COLOR_MATRIX, D2D1_GAMMATRANSFER_PROP_ALPHA_AMPLITUDE,
                D2D1_GAMMATRANSFER_PROP_ALPHA_DISABLE, D2D1_GAMMATRANSFER_PROP_ALPHA_EXPONENT,
                D2D1_GAMMATRANSFER_PROP_ALPHA_OFFSET, D2D1_GAMMATRANSFER_PROP_BLUE_AMPLITUDE,
                D2D1_GAMMATRANSFER_PROP_BLUE_DISABLE, D2D1_GAMMATRANSFER_PROP_BLUE_EXPONENT,
                D2D1_GAMMATRANSFER_PROP_BLUE_OFFSET, D2D1_GAMMATRANSFER_PROP_CLAMP_OUTPUT,
                D2D1_GAMMATRANSFER_PROP_GREEN_AMPLITUDE, D2D1_GAMMATRANSFER_PROP_GREEN_DISABLE,
                D2D1_GAMMATRANSFER_PROP_GREEN_EXPONENT, D2D1_GAMMATRANSFER_PROP_GREEN_OFFSET,
                D2D1_GAMMATRANSFER_PROP_RED_AMPLITUDE, D2D1_GAMMATRANSFER_PROP_RED_DISABLE,
                D2D1_GAMMATRANSFER_PROP_RED_EXPONENT, D2D1_GAMMATRANSFER_PROP_RED_OFFSET,
                D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE,
                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
            },
            Dwm::DwmIsCompositionEnabled,
        },
        System::{
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
            WinRT::{
                Composition::{ICompositorDesktopInterop, ICompositorInterop},
                CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
                DispatcherQueueOptions,
                Graphics::Direct2D::{
                    GRAPHICS_EFFECT_PROPERTY_MAPPING,
                    GRAPHICS_EFFECT_PROPERTY_MAPPING_COLORMATRIX_ALPHA_MODE,
                    GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT, IGraphicsEffectD2D1Interop,
                    IGraphicsEffectD2D1Interop_Impl, IGraphicsEffectD2D1Interop_Vtbl,
                },
                RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize,
            },
        },
        UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION},
    },
    core::{
        ComObject, ComObjectInner, ComObjectInterface, DYNAMIC_CAST_IID, GUID, HRESULT, HSTRING,
        IInspectable, IInspectable_Vtbl, IUnknown, IUnknownImpl, Interface, InterfaceRef, PCWSTR,
        imp::{E_NOINTERFACE, E_POINTER, IAgileObject, IMarshal, WeakRefCount, marshaler},
    },
};

use super::window::to_wide;
use crate::types::CanvasBackdropMode;

pub const FROSTED_BLUR_STD_DEV: f32 = 20.0;
pub const FROSTED_SATURATION_SDR: f32 = 2.00;
pub const FROSTED_SATURATION_HDR: f32 = 1.90;
pub const FROSTED_GAMMA_AMPLITUDE_SDR: f32 = 48.0 / 255.0;
pub const FROSTED_GAMMA_EXPONENT_SDR: f32 = 0.44;
pub const FROSTED_FLOOR_SDR: f32 = 22.0 / 255.0;
pub const FROSTED_GAMMA_AMPLITUDE_HDR: f32 = 0.053_222_9;
pub const FROSTED_GAMMA_EXPONENT_HDR: f32 = 0.27;
pub const FROSTED_FLOOR_HDR: f32 = 0.008_023_2;
pub const DEFAULT_SDR_WHITE_LEVEL: u32 = 1000;

const REC709_LUMA_R: f32 = 0.2126;
const REC709_LUMA_G: f32 = 0.7152;
const REC709_LUMA_B: f32 = 0.0722;

pub fn resolve_win32_frosted_availability(
    is_remote_session: bool,
    dwm_enabled: bool,
    transparency_enabled: bool,
) -> bool {
    !is_remote_session && dwm_enabled && transparency_enabled
}

pub const fn resolve_win32_backdrop_mode(
    requested: bool,
    composition_active: bool,
    transparency_enabled: bool,
) -> CanvasBackdropMode {
    if requested && composition_active && transparency_enabled {
        CanvasBackdropMode::PreTintedMaterial
    } else {
        CanvasBackdropMode::Opaque
    }
}

pub(crate) fn resolve_enable_transparency_reg(reg_ok: bool, dword: u32) -> bool {
    !reg_ok || dword != 0
}

pub(crate) fn read_hkcu_enable_transparency() -> bool {
    let sub = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let val = to_wide("EnableTransparency");
    let mut data = 1u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&raw mut len),
        )
        .is_ok()
    };
    resolve_enable_transparency_reg(ok, data)
}

pub fn is_win32_frosted_blur_available() -> bool {
    let is_remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
    let dwm_enabled = unsafe { DwmIsCompositionEnabled() }.is_ok_and(|b| b.as_bool());
    let transparency = read_hkcu_enable_transparency();
    resolve_win32_frosted_availability(is_remote, dwm_enabled, transparency)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayColorProfile {
    pub advanced_color_enabled: bool,
    pub sdr_white_level: u32,
}

impl Default for DisplayColorProfile {
    fn default() -> Self {
        Self {
            advanced_color_enabled: false,
            sdr_white_level: DEFAULT_SDR_WHITE_LEVEL,
        }
    }
}

impl DisplayColorProfile {
    pub const fn from_raw(raw: Option<(bool, u32)>) -> Self {
        match raw {
            Some((advanced_color_enabled, level)) => Self {
                advanced_color_enabled,
                sdr_white_level: if level > 0 {
                    level
                } else {
                    DEFAULT_SDR_WHITE_LEVEL
                },
            },
            None => Self {
                advanced_color_enabled: false,
                sdr_white_level: DEFAULT_SDR_WHITE_LEVEL,
            },
        }
    }

    pub fn sdr_white_multiplier(self) -> f32 {
        if self.sdr_white_level == 0 {
            1.0
        } else {
            (self.sdr_white_level as f32 / 1000.0).clamp(0.5, 12.5)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DarkGlassEffectParams {
    pub blur_std_dev: f32,
    pub hdr_normalize_matrix: Option<[f32; 20]>,
    pub gamma_amplitude: f32,
    pub gamma_exponent: f32,
    pub vibrancy_matrix: [f32; 20],
    pub clamp_vibrancy_output: bool,
}

pub(crate) fn sanitize_positive_f32(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

pub(crate) fn sanitize_non_negative_f32(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

pub fn build_saturation_matrix_5x4(saturation: f32, scale: f32, neutral_offset: f32) -> [f32; 20] {
    let s = sanitize_non_negative_f32(saturation, 1.0);
    let k = sanitize_positive_f32(scale, 1.0);
    let o = sanitize_non_negative_f32(neutral_offset, 0.0);
    let oms = 1.0 - s;
    let r = k * oms * REC709_LUMA_R;
    let g = k * oms * REC709_LUMA_G;
    let b = k * oms * REC709_LUMA_B;
    let ks = k * s;
    [
        r + ks,
        r,
        r,
        0.0,
        g,
        g + ks,
        g,
        0.0,
        b,
        b,
        b + ks,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        o,
        o,
        o,
        1.0,
    ]
}

fn build_scale_matrix_5x4(scale: f32) -> [f32; 20] {
    let k = sanitize_positive_f32(scale, 1.0);
    [
        k, 0.0, 0.0, 0.0, 0.0, k, 0.0, 0.0, 0.0, 0.0, k, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        1.0,
    ]
}

pub fn compute_dark_glass_params(profile: DisplayColorProfile) -> DarkGlassEffectParams {
    if profile.advanced_color_enabled {
        let m = profile.sdr_white_multiplier();
        DarkGlassEffectParams {
            blur_std_dev: FROSTED_BLUR_STD_DEV,
            hdr_normalize_matrix: Some(build_scale_matrix_5x4(1.0 / m)),
            gamma_amplitude: FROSTED_GAMMA_AMPLITUDE_HDR,
            gamma_exponent: FROSTED_GAMMA_EXPONENT_HDR,
            vibrancy_matrix: build_saturation_matrix_5x4(
                FROSTED_SATURATION_HDR,
                m,
                FROSTED_FLOOR_HDR * m,
            ),
            clamp_vibrancy_output: false,
        }
    } else {
        DarkGlassEffectParams {
            blur_std_dev: FROSTED_BLUR_STD_DEV,
            hdr_normalize_matrix: None,
            gamma_amplitude: FROSTED_GAMMA_AMPLITUDE_SDR,
            gamma_exponent: FROSTED_GAMMA_EXPONENT_SDR,
            vibrancy_matrix: build_saturation_matrix_5x4(
                FROSTED_SATURATION_SDR,
                1.0,
                FROSTED_FLOOR_SDR,
            ),
            clamp_vibrancy_output: true,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum D2D1PropValue {
    Single(f32),
    UInt32(u32),
    Bool(bool),
    SingleArray(Vec<f32>),
}

#[derive(Clone, Debug)]
pub(crate) struct D2D1EffectProp {
    name: &'static str,
    d2d_index: u32,
    mapping: GRAPHICS_EFFECT_PROPERTY_MAPPING,
    value: D2D1PropValue,
}

impl D2D1EffectProp {
    pub(crate) const fn new(
        name: &'static str,
        d2d_index: u32,
        mapping: GRAPHICS_EFFECT_PROPERTY_MAPPING,
        value: D2D1PropValue,
    ) -> Self {
        Self {
            name,
            d2d_index,
            mapping,
            value,
        }
    }
}

pub(crate) struct D2D1EffectNode {
    name: Mutex<HSTRING>,
    effect_id: GUID,
    props: Vec<D2D1EffectProp>,
    sources: Vec<IGraphicsEffectSource>,
}

impl D2D1EffectNode {
    pub(crate) fn new(
        name: &str,
        effect_id: GUID,
        props: Vec<D2D1EffectProp>,
        sources: Vec<IGraphicsEffectSource>,
    ) -> Self {
        Self {
            name: Mutex::new(HSTRING::from(name)),
            effect_id,
            props,
            sources,
        }
    }

    pub(crate) const fn into_outer(self) -> D2D1EffectNodeImpl {
        D2D1EffectNodeImpl {
            identity: &D2D1EffectNodeImpl::VTABLE_IDENTITY,
            interface0: &D2D1EffectNodeImpl::VTABLE_EFFECT,
            interface1: &D2D1EffectNodeImpl::VTABLE_SOURCE,
            interface2: &D2D1EffectNodeImpl::VTABLE_INTEROP,
            this: self,
            count: WeakRefCount::new(),
        }
    }
}

#[repr(C)]
pub(crate) struct D2D1EffectNodeImpl {
    identity: &'static IInspectable_Vtbl,
    interface0: &'static IGraphicsEffect_Vtbl,
    interface1: &'static IGraphicsEffectSource_Vtbl,
    interface2: &'static IGraphicsEffectD2D1Interop_Vtbl,
    this: D2D1EffectNode,
    count: WeakRefCount,
}

impl Deref for D2D1EffectNodeImpl {
    type Target = D2D1EffectNode;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.this
    }
}

impl D2D1EffectNodeImpl {
    const VTABLE_IDENTITY: IInspectable_Vtbl = IInspectable_Vtbl::new::<Self, IGraphicsEffect, 0>();
    const VTABLE_EFFECT: IGraphicsEffect_Vtbl = IGraphicsEffect_Vtbl::new::<Self, -1>();
    const VTABLE_SOURCE: IGraphicsEffectSource_Vtbl = IGraphicsEffectSource_Vtbl::new::<Self, -2>();
    const VTABLE_INTEROP: IGraphicsEffectD2D1Interop_Vtbl =
        IGraphicsEffectD2D1Interop_Vtbl::new::<Self, -3>();
}

impl IUnknownImpl for D2D1EffectNodeImpl {
    type Impl = D2D1EffectNode;

    #[inline(always)]
    fn get_impl(&self) -> &Self::Impl {
        &self.this
    }

    #[inline(always)]
    fn get_impl_mut(&mut self) -> &mut Self::Impl {
        &mut self.this
    }

    #[inline(always)]
    fn into_inner(self) -> Self::Impl {
        self.this
    }

    #[inline(always)]
    fn AddRef(&self) -> u32 {
        self.count.add_ref()
    }

    #[inline(always)]
    unsafe fn Release(self_: *mut Self) -> u32 {
        let remaining = unsafe { (*self_).count.release() };
        if remaining == 0 {
            drop(unsafe { Box::from_raw(self_) });
        }
        remaining
    }

    #[inline(always)]
    fn is_reference_count_one(&self) -> bool {
        self.count.is_one()
    }

    unsafe fn GetTrustLevel(&self, value: *mut i32) -> HRESULT {
        if value.is_null() {
            return E_POINTER;
        }
        unsafe { *value = 0 };
        HRESULT(0)
    }

    fn to_object(&self) -> ComObject<Self::Impl> {
        self.count.add_ref();
        unsafe { ComObject::from_raw(NonNull::new_unchecked((self as *const Self).cast_mut())) }
    }

    unsafe fn QueryInterface(&self, iid: *const GUID, interface: *mut *mut c_void) -> HRESULT {
        if iid.is_null() || interface.is_null() {
            return E_POINTER;
        }
        let iid = unsafe { *iid };
        let interface_ptr: *const c_void = 'found: {
            if iid == <IUnknown as Interface>::IID
                || iid == <IInspectable as Interface>::IID
                || iid == <IAgileObject as Interface>::IID
            {
                break 'found (&raw const self.identity).cast();
            }
            if IGraphicsEffect_Vtbl::matches(&iid) {
                break 'found (&raw const self.interface0).cast();
            }
            if IGraphicsEffectSource_Vtbl::matches(&iid) {
                break 'found (&raw const self.interface1).cast();
            }
            if IGraphicsEffectD2D1Interop_Vtbl::matches(&iid) {
                break 'found (&raw const self.interface2).cast();
            }
            if iid == <IMarshal as Interface>::IID {
                return unsafe { marshaler(self.to_interface(), interface) };
            }
            if iid == DYNAMIC_CAST_IID {
                unsafe {
                    interface
                        .cast::<*const dyn std::any::Any>()
                        .write(self as &dyn std::any::Any);
                }
                return HRESULT(0);
            }
            let tear_off = unsafe {
                self.count
                    .query(&iid, (&raw const self.identity).cast_mut().cast())
            };
            if !tear_off.is_null() {
                unsafe { *interface = tear_off };
                return HRESULT(0);
            }
            unsafe { *interface = std::ptr::null_mut() };
            return E_NOINTERFACE;
        };
        unsafe { *interface = interface_ptr.cast_mut() };
        self.count.add_ref();
        HRESULT(0)
    }
}

impl ComObjectInner for D2D1EffectNode {
    type Outer = D2D1EffectNodeImpl;

    fn into_object(self) -> ComObject<Self> {
        let ptr = Box::into_raw(Box::new(self.into_outer()));
        unsafe { ComObject::from_raw(NonNull::new_unchecked(ptr)) }
    }
}

impl ComObjectInterface<IUnknown> for D2D1EffectNodeImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IUnknown> {
        unsafe { std::mem::transmute(&self.identity) }
    }
}

impl ComObjectInterface<IInspectable> for D2D1EffectNodeImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IInspectable> {
        unsafe { std::mem::transmute(&self.identity) }
    }
}

impl ComObjectInterface<IGraphicsEffect> for D2D1EffectNodeImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IGraphicsEffect> {
        unsafe { std::mem::transmute(&self.interface0) }
    }
}

impl ComObjectInterface<IGraphicsEffectSource> for D2D1EffectNodeImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IGraphicsEffectSource> {
        unsafe { std::mem::transmute(&self.interface1) }
    }
}

impl ComObjectInterface<IGraphicsEffectD2D1Interop> for D2D1EffectNodeImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IGraphicsEffectD2D1Interop> {
        unsafe { std::mem::transmute(&self.interface2) }
    }
}

impl From<D2D1EffectNode> for IGraphicsEffect {
    #[inline(always)]
    fn from(this: D2D1EffectNode) -> Self {
        ComObject::new(this).into_interface()
    }
}

impl From<D2D1EffectNode> for IGraphicsEffectSource {
    #[inline(always)]
    fn from(this: D2D1EffectNode) -> Self {
        ComObject::new(this).into_interface()
    }
}

impl IGraphicsEffect_Impl for D2D1EffectNodeImpl {
    fn Name(&self) -> windows::core::Result<HSTRING> {
        Ok(self.name.lock().clone())
    }

    fn SetName(&self, name: &HSTRING) -> windows::core::Result<()> {
        *self.name.lock() = name.clone();
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for D2D1EffectNodeImpl {}

impl IGraphicsEffectD2D1Interop_Impl for D2D1EffectNodeImpl {
    fn GetEffectId(&self) -> windows::core::Result<GUID> {
        Ok(self.effect_id)
    }

    fn GetNamedPropertyMapping(
        &self,
        name: &PCWSTR,
        index: *mut u32,
        mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> windows::core::Result<()> {
        if name.is_null() || index.is_null() || mapping.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let prop_name =
            unsafe { name.to_string() }.map_err(|_| windows::core::Error::from(E_INVALIDARG))?;
        let prop = self
            .props
            .iter()
            .find(|p| p.name == prop_name)
            .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
        unsafe {
            *index = prop.d2d_index;
            *mapping = prop.mapping;
        }
        Ok(())
    }

    fn GetPropertyCount(&self) -> windows::core::Result<u32> {
        Ok(self.props.len() as u32)
    }

    fn GetProperty(&self, index: u32) -> windows::core::Result<IPropertyValue> {
        let prop = self
            .props
            .get(index as usize)
            .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
        match &prop.value {
            D2D1PropValue::Single(v) => PropertyValue::CreateSingle(*v)?.cast(),
            D2D1PropValue::UInt32(v) => PropertyValue::CreateUInt32(*v)?.cast(),
            D2D1PropValue::Bool(v) => PropertyValue::CreateBoolean(*v)?.cast(),
            D2D1PropValue::SingleArray(v) => PropertyValue::CreateSingleArray(v)?.cast(),
        }
    }

    fn GetSource(&self, index: u32) -> windows::core::Result<IGraphicsEffectSource> {
        self.sources
            .get(index as usize)
            .cloned()
            .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))
    }

    fn GetSourceCount(&self) -> windows::core::Result<u32> {
        Ok(self.sources.len() as u32)
    }
}

fn build_color_matrix_node(
    name: &str,
    matrix_5x4: [f32; 20],
    clamp_output: bool,
    source: IGraphicsEffectSource,
) -> D2D1EffectNode {
    D2D1EffectNode::new(
        name,
        CLSID_D2D1ColorMatrix,
        vec![
            D2D1EffectProp::new(
                "ColorMatrix",
                D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::SingleArray(matrix_5x4.to_vec()),
            ),
            D2D1EffectProp::new(
                "AlphaMode",
                D2D1_COLORMATRIX_PROP_ALPHA_MODE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_COLORMATRIX_ALPHA_MODE,
                D2D1PropValue::UInt32(D2D1_COLORMATRIX_ALPHA_MODE_PREMULTIPLIED.0 as u32),
            ),
            D2D1EffectProp::new(
                "ClampOutput",
                D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Bool(clamp_output),
            ),
        ],
        vec![source],
    )
}

pub(crate) fn build_dark_glass_effect_graph(
    params: DarkGlassEffectParams,
) -> windows::core::Result<IGraphicsEffect> {
    let blur_std_dev = sanitize_positive_f32(params.blur_std_dev, FROSTED_BLUR_STD_DEV);
    let gamma_amplitude =
        sanitize_positive_f32(params.gamma_amplitude, FROSTED_GAMMA_AMPLITUDE_SDR);
    let gamma_exponent = sanitize_positive_f32(params.gamma_exponent, FROSTED_GAMMA_EXPONENT_SDR);
    let backdrop_param = CompositionEffectSourceParameter::Create(&HSTRING::from("Backdrop"))?;
    let backdrop_source: IGraphicsEffectSource = backdrop_param.cast()?;

    let blur_source: IGraphicsEffectSource = D2D1EffectNode::new(
        "DarkGlassBlur",
        CLSID_D2D1GaussianBlur,
        vec![
            D2D1EffectProp::new(
                "BlurAmount",
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(blur_std_dev),
            ),
            D2D1EffectProp::new(
                "Optimization",
                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::UInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32),
            ),
            D2D1EffectProp::new(
                "BorderMode",
                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::UInt32(D2D1_BORDER_MODE_HARD.0 as u32),
            ),
        ],
        vec![backdrop_source],
    )
    .into();

    let shoulder_input: IGraphicsEffectSource = match params.hdr_normalize_matrix {
        Some(hdr_norm) => {
            build_color_matrix_node("DarkGlassHdrNormalize", hdr_norm, true, blur_source).into()
        }
        None => blur_source,
    };

    let shoulder_source: IGraphicsEffectSource = D2D1EffectNode::new(
        "DarkGlassShoulder",
        CLSID_D2D1GammaTransfer,
        vec![
            D2D1EffectProp::new(
                "RedAmplitude",
                D2D1_GAMMATRANSFER_PROP_RED_AMPLITUDE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(gamma_amplitude),
            ),
            D2D1EffectProp::new(
                "RedExponent",
                D2D1_GAMMATRANSFER_PROP_RED_EXPONENT.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(gamma_exponent),
            ),
            D2D1EffectProp::new(
                "RedOffset",
                D2D1_GAMMATRANSFER_PROP_RED_OFFSET.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(0.0),
            ),
            D2D1EffectProp::new(
                "RedDisable",
                D2D1_GAMMATRANSFER_PROP_RED_DISABLE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Bool(false),
            ),
            D2D1EffectProp::new(
                "GreenAmplitude",
                D2D1_GAMMATRANSFER_PROP_GREEN_AMPLITUDE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(gamma_amplitude),
            ),
            D2D1EffectProp::new(
                "GreenExponent",
                D2D1_GAMMATRANSFER_PROP_GREEN_EXPONENT.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(gamma_exponent),
            ),
            D2D1EffectProp::new(
                "GreenOffset",
                D2D1_GAMMATRANSFER_PROP_GREEN_OFFSET.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(0.0),
            ),
            D2D1EffectProp::new(
                "GreenDisable",
                D2D1_GAMMATRANSFER_PROP_GREEN_DISABLE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Bool(false),
            ),
            D2D1EffectProp::new(
                "BlueAmplitude",
                D2D1_GAMMATRANSFER_PROP_BLUE_AMPLITUDE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(gamma_amplitude),
            ),
            D2D1EffectProp::new(
                "BlueExponent",
                D2D1_GAMMATRANSFER_PROP_BLUE_EXPONENT.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(gamma_exponent),
            ),
            D2D1EffectProp::new(
                "BlueOffset",
                D2D1_GAMMATRANSFER_PROP_BLUE_OFFSET.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(0.0),
            ),
            D2D1EffectProp::new(
                "BlueDisable",
                D2D1_GAMMATRANSFER_PROP_BLUE_DISABLE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Bool(false),
            ),
            D2D1EffectProp::new(
                "AlphaAmplitude",
                D2D1_GAMMATRANSFER_PROP_ALPHA_AMPLITUDE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(1.0),
            ),
            D2D1EffectProp::new(
                "AlphaExponent",
                D2D1_GAMMATRANSFER_PROP_ALPHA_EXPONENT.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(1.0),
            ),
            D2D1EffectProp::new(
                "AlphaOffset",
                D2D1_GAMMATRANSFER_PROP_ALPHA_OFFSET.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Single(0.0),
            ),
            D2D1EffectProp::new(
                "AlphaDisable",
                D2D1_GAMMATRANSFER_PROP_ALPHA_DISABLE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Bool(true),
            ),
            D2D1EffectProp::new(
                "ClampOutput",
                D2D1_GAMMATRANSFER_PROP_CLAMP_OUTPUT.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::Bool(true),
            ),
        ],
        vec![shoulder_input],
    )
    .into();

    let vibrancy_effect: IGraphicsEffect = build_color_matrix_node(
        "DarkGlassVibrancy",
        params.vibrancy_matrix,
        params.clamp_vibrancy_output,
        shoulder_source,
    )
    .into();

    Ok(vibrancy_effect)
}

fn map_winrt<T>(res: windows::core::Result<T>, context: &str) -> Result<T, String> {
    res.map_err(|err| format!("{context} failed: {err}"))
}

fn build_dark_glass_brush(
    compositor: &Compositor,
    host_backdrop: &CompositionBackdropBrush,
    profile: DisplayColorProfile,
) -> Result<CompositionEffectBrush, String> {
    let params = compute_dark_glass_params(profile);
    let effect = map_winrt(
        build_dark_glass_effect_graph(params),
        "build_dark_glass_effect_graph",
    )?;
    let effect_factory = map_winrt(
        compositor.CreateEffectFactory(&effect),
        "CreateEffectFactory",
    )?;
    let effect_brush = map_winrt(effect_factory.CreateBrush(), "CreateBrush")?;
    map_winrt(
        effect_brush.SetSourceParameter(&HSTRING::from("Backdrop"), host_backdrop),
        "SetSourceParameter",
    )?;
    Ok(effect_brush)
}

pub(crate) struct Win32DispatcherGuard {
    controller: Option<DispatcherQueueController>,
    ro_uninit: bool,
}

impl Win32DispatcherGuard {
    pub(crate) fn enter() -> Result<Self, String> {
        let ro_res = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
        let ro_uninit = match ro_res {
            Ok(()) => true,
            Err(err) if err.code() == RPC_E_CHANGED_MODE => false,
            Err(err) => return Err(format!("RoInitialize failed: {err}")),
        };
        let opts = DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        };
        let controller = match unsafe { CreateDispatcherQueueController(opts) } {
            Ok(controller) => controller,
            Err(err) => {
                if ro_uninit {
                    unsafe { RoUninitialize() };
                }
                return Err(format!("CreateDispatcherQueueController failed: {err}"));
            }
        };
        Ok(Self {
            controller: Some(controller),
            ro_uninit,
        })
    }
}

impl Drop for Win32DispatcherGuard {
    fn drop(&mut self) {
        if let Some(controller) = self.controller.take() {
            let _ = controller.ShutdownQueueAsync();
        }
        if self.ro_uninit {
            unsafe { RoUninitialize() };
        }
    }
}

fn set_full_relative_size_sprite(visual: &SpriteVisual) -> windows::core::Result<()> {
    let mut rel = visual.RelativeSizeAdjustment()?;
    rel.X = 1.0;
    rel.Y = 1.0;
    visual.SetRelativeSizeAdjustment(rel)
}

fn set_full_relative_size_container(visual: &ContainerVisual) -> windows::core::Result<()> {
    let mut rel = visual.RelativeSizeAdjustment()?;
    rel.X = 1.0;
    rel.Y = 1.0;
    visual.SetRelativeSizeAdjustment(rel)
}

pub(crate) struct Win32FrostedComposition {
    backdrop_visual: SpriteVisual,
    swapchain_visual: SpriteVisual,
    root_container: ContainerVisual,
    target: DesktopWindowTarget,
    host_backdrop: CompositionBackdropBrush,
    color_profile: DisplayColorProfile,
    compositor: Compositor,
    dispatcher: Win32DispatcherGuard,
}

impl Win32FrostedComposition {
    pub(crate) fn new(
        hwnd: HWND,
        initially_visible: bool,
        initial_profile: DisplayColorProfile,
    ) -> Result<Self, String> {
        let dispatcher = Win32DispatcherGuard::enter()?;
        let compositor = map_winrt(Compositor::new(), "Compositor::new")?;
        let desktop_interop: ICompositorDesktopInterop =
            map_winrt(compositor.cast(), "ICompositorDesktopInterop cast")?;
        let target = map_winrt(
            unsafe { desktop_interop.CreateDesktopWindowTarget(hwnd, false) },
            "CreateDesktopWindowTarget",
        )?;
        let root_container =
            map_winrt(compositor.CreateContainerVisual(), "CreateContainerVisual")?;
        map_winrt(
            set_full_relative_size_container(&root_container),
            "root SetRelativeSizeAdjustment",
        )?;

        let host_backdrop = map_winrt(
            compositor.CreateHostBackdropBrush(),
            "CreateHostBackdropBrush",
        )?;
        let effect_brush = build_dark_glass_brush(&compositor, &host_backdrop, initial_profile)?;

        let backdrop_visual = map_winrt(
            compositor.CreateSpriteVisual(),
            "CreateSpriteVisual(backdrop)",
        )?;
        map_winrt(
            set_full_relative_size_sprite(&backdrop_visual),
            "backdrop SetRelativeSizeAdjustment",
        )?;
        map_winrt(backdrop_visual.SetBrush(&effect_brush), "backdrop SetBrush")?;
        map_winrt(
            backdrop_visual.SetIsVisible(initially_visible),
            "backdrop SetIsVisible",
        )?;

        let swapchain_visual = map_winrt(
            compositor.CreateSpriteVisual(),
            "CreateSpriteVisual(swapchain)",
        )?;
        map_winrt(
            set_full_relative_size_sprite(&swapchain_visual),
            "swapchain SetRelativeSizeAdjustment",
        )?;

        let children = map_winrt(root_container.Children(), "root Children")?;
        map_winrt(children.InsertAtBottom(&backdrop_visual), "InsertAtBottom")?;
        map_winrt(children.InsertAtTop(&swapchain_visual), "InsertAtTop")?;
        map_winrt(target.SetRoot(&root_container), "target SetRoot")?;

        Ok(Self {
            backdrop_visual,
            swapchain_visual,
            root_container,
            target,
            host_backdrop,
            color_profile: initial_profile,
            compositor,
            dispatcher,
        })
    }

    pub(crate) fn apply_color_profile(
        &mut self,
        profile: DisplayColorProfile,
    ) -> Result<bool, String> {
        if self.color_profile == profile {
            return Ok(false);
        }
        let effect_brush = build_dark_glass_brush(&self.compositor, &self.host_backdrop, profile)?;
        map_winrt(
            self.backdrop_visual.SetBrush(&effect_brush),
            "backdrop SetBrush",
        )?;
        self.color_profile = profile;
        Ok(true)
    }

    pub(crate) fn set_backdrop_visible(&self, visible: bool) {
        let _ = self.backdrop_visual.SetIsVisible(visible);
    }

    #[cfg(test)]
    pub(crate) fn color_profile(&self) -> DisplayColorProfile {
        self.color_profile
    }

    #[cfg(test)]
    pub(crate) fn is_backdrop_visible(&self) -> bool {
        self.backdrop_visual.IsVisible().unwrap_or(false)
    }

    #[cfg(test)]
    pub(crate) fn compositor(&self) -> &Compositor {
        &self.compositor
    }

    pub(crate) fn apply_swapchain_surface_brush(
        &self,
        brush: &CompositionSurfaceBrush,
    ) -> Result<(), String> {
        map_winrt(brush.SetStretch(CompositionStretch::None), "SetStretch")?;
        map_winrt(
            brush.SetHorizontalAlignmentRatio(0.0),
            "SetHorizontalAlignmentRatio",
        )?;
        map_winrt(
            brush.SetVerticalAlignmentRatio(0.0),
            "SetVerticalAlignmentRatio",
        )?;
        map_winrt(
            brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::NearestNeighbor),
            "SetBitmapInterpolationMode",
        )?;
        map_winrt(
            self.swapchain_visual.SetBrush(brush),
            "swapchain_visual SetBrush",
        )
    }

    pub(crate) fn bind_swapchain(&self, swapchain_unk: Option<&IUnknown>) -> Result<(), String> {
        let Some(unk) = swapchain_unk else {
            return map_winrt(
                self.swapchain_visual.SetBrush(None::<&CompositionBrush>),
                "swapchain_visual SetBrush(None)",
            );
        };
        let interop: ICompositorInterop =
            map_winrt(self.compositor.cast(), "ICompositorInterop cast")?;
        let surface = map_winrt(
            unsafe { interop.CreateCompositionSurfaceForSwapChain(unk) },
            "CreateCompositionSurfaceForSwapChain",
        )?;
        let brush = map_winrt(
            self.compositor.CreateSurfaceBrushWithSurface(&surface),
            "CreateSurfaceBrushWithSurface",
        )?;
        self.apply_swapchain_surface_brush(&brush)
    }
}

impl Drop for Win32FrostedComposition {
    fn drop(&mut self) {
        let _ = self.swapchain_visual.SetBrush(None::<&CompositionBrush>);
        let _ = self.backdrop_visual.SetBrush(None::<&CompositionBrush>);
        let _ = self.root_container.Children().and_then(|c| c.RemoveAll());
        let _ = self.target.SetRoot(None::<&Visual>);
        let _ = self.target.Close();
        let _ = self.compositor.Close();
        let _ = &self.dispatcher;
    }
}
