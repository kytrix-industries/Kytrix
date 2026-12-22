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
        CompositionBitmapInterpolationMode, CompositionBrush, CompositionEffectSourceParameter,
        CompositionStretch, CompositionSurfaceBrush, Compositor, ContainerVisual,
        Desktop::DesktopWindowTarget, SpriteVisual, Visual,
    },
    Win32::{
        Foundation::{E_INVALIDARG, HWND, RPC_E_CHANGED_MODE},
        Graphics::{
            Direct2D::{
                CLSID_D2D1GaussianBlur,
                Common::{D2D1_BORDER_MODE_HARD, D2D1_BORDER_MODE_SOFT},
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
                    GRAPHICS_EFFECT_PROPERTY_MAPPING, GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                    IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
                    IGraphicsEffectD2D1Interop_Vtbl,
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

pub const FROSTED_BLUR_STD_DEV: f32 = 28.0;

pub fn resolve_win32_frosted_availability(
    is_remote_session: bool,
    dwm_enabled: bool,
    transparency_enabled: bool,
) -> bool {
    !is_remote_session && dwm_enabled && transparency_enabled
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

pub(crate) struct D2D1GaussianBlurEffect {
    name: Mutex<HSTRING>,
    blur_amount: f32,
    border_mode: u32,
    source: IGraphicsEffectSource,
}

impl D2D1GaussianBlurEffect {
    pub(crate) fn new(blur_amount: f32) -> windows::core::Result<Self> {
        let valid_blur = if blur_amount.is_finite() && blur_amount > 0.0 {
            blur_amount
        } else {
            FROSTED_BLUR_STD_DEV
        };
        let param = CompositionEffectSourceParameter::Create(&HSTRING::from("Backdrop"))?;
        let source: IGraphicsEffectSource = param.cast()?;
        let border_mode = if D2D1_BORDER_MODE_HARD.0 >= 0 {
            D2D1_BORDER_MODE_HARD.0 as u32
        } else {
            D2D1_BORDER_MODE_SOFT.0 as u32
        };
        Ok(Self {
            name: Mutex::new(HSTRING::from("FrostedBlur")),
            blur_amount: valid_blur,
            border_mode,
            source,
        })
    }

    pub(crate) const fn into_outer(self) -> D2D1GaussianBlurEffectImpl {
        D2D1GaussianBlurEffectImpl {
            identity: &D2D1GaussianBlurEffectImpl::VTABLE_IDENTITY,
            interface0: &D2D1GaussianBlurEffectImpl::VTABLE_EFFECT,
            interface1: &D2D1GaussianBlurEffectImpl::VTABLE_SOURCE,
            interface2: &D2D1GaussianBlurEffectImpl::VTABLE_INTEROP,
            this: self,
            count: WeakRefCount::new(),
        }
    }
}

#[repr(C)]
pub(crate) struct D2D1GaussianBlurEffectImpl {
    identity: &'static IInspectable_Vtbl,
    interface0: &'static IGraphicsEffect_Vtbl,
    interface1: &'static IGraphicsEffectSource_Vtbl,
    interface2: &'static IGraphicsEffectD2D1Interop_Vtbl,
    this: D2D1GaussianBlurEffect,
    count: WeakRefCount,
}

impl Deref for D2D1GaussianBlurEffectImpl {
    type Target = D2D1GaussianBlurEffect;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.this
    }
}

impl D2D1GaussianBlurEffectImpl {
    const VTABLE_IDENTITY: IInspectable_Vtbl = IInspectable_Vtbl::new::<Self, IGraphicsEffect, 0>();
    const VTABLE_EFFECT: IGraphicsEffect_Vtbl = IGraphicsEffect_Vtbl::new::<Self, -1>();
    const VTABLE_SOURCE: IGraphicsEffectSource_Vtbl = IGraphicsEffectSource_Vtbl::new::<Self, -2>();
    const VTABLE_INTEROP: IGraphicsEffectD2D1Interop_Vtbl =
        IGraphicsEffectD2D1Interop_Vtbl::new::<Self, -3>();
}

impl IUnknownImpl for D2D1GaussianBlurEffectImpl {
    type Impl = D2D1GaussianBlurEffect;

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

impl ComObjectInner for D2D1GaussianBlurEffect {
    type Outer = D2D1GaussianBlurEffectImpl;

    fn into_object(self) -> ComObject<Self> {
        let ptr = Box::into_raw(Box::new(self.into_outer()));
        unsafe { ComObject::from_raw(NonNull::new_unchecked(ptr)) }
    }
}

impl ComObjectInterface<IUnknown> for D2D1GaussianBlurEffectImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IUnknown> {
        unsafe { std::mem::transmute(&self.identity) }
    }
}

impl ComObjectInterface<IInspectable> for D2D1GaussianBlurEffectImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IInspectable> {
        unsafe { std::mem::transmute(&self.identity) }
    }
}

impl ComObjectInterface<IGraphicsEffect> for D2D1GaussianBlurEffectImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IGraphicsEffect> {
        unsafe { std::mem::transmute(&self.interface0) }
    }
}

impl ComObjectInterface<IGraphicsEffectSource> for D2D1GaussianBlurEffectImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IGraphicsEffectSource> {
        unsafe { std::mem::transmute(&self.interface1) }
    }
}

impl ComObjectInterface<IGraphicsEffectD2D1Interop> for D2D1GaussianBlurEffectImpl {
    #[inline(always)]
    fn as_interface_ref(&self) -> InterfaceRef<'_, IGraphicsEffectD2D1Interop> {
        unsafe { std::mem::transmute(&self.interface2) }
    }
}

impl From<D2D1GaussianBlurEffect> for IGraphicsEffect {
    #[inline(always)]
    fn from(this: D2D1GaussianBlurEffect) -> Self {
        ComObject::new(this).into_interface()
    }
}

impl IGraphicsEffect_Impl for D2D1GaussianBlurEffectImpl {
    fn Name(&self) -> windows::core::Result<HSTRING> {
        Ok(self.name.lock().clone())
    }

    fn SetName(&self, name: &HSTRING) -> windows::core::Result<()> {
        *self.name.lock() = name.clone();
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for D2D1GaussianBlurEffectImpl {}

impl IGraphicsEffectD2D1Interop_Impl for D2D1GaussianBlurEffectImpl {
    fn GetEffectId(&self) -> windows::core::Result<GUID> {
        Ok(CLSID_D2D1GaussianBlur)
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
        let prop_idx = match prop_name.as_str() {
            "BlurAmount" => D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
            "Optimization" => D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
            "BorderMode" => D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
            _ => return Err(E_INVALIDARG.into()),
        };
        unsafe {
            *index = prop_idx;
            *mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT;
        }
        Ok(())
    }

    fn GetPropertyCount(&self) -> windows::core::Result<u32> {
        Ok(3)
    }

    fn GetProperty(&self, index: u32) -> windows::core::Result<IPropertyValue> {
        match index {
            0 => PropertyValue::CreateSingle(self.blur_amount)?.cast(),
            1 => PropertyValue::CreateUInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32)?.cast(),
            2 => PropertyValue::CreateUInt32(self.border_mode)?.cast(),
            _ => Err(E_INVALIDARG.into()),
        }
    }

    fn GetSource(&self, index: u32) -> windows::core::Result<IGraphicsEffectSource> {
        if index == 0 {
            Ok(self.source.clone())
        } else {
            Err(E_INVALIDARG.into())
        }
    }

    fn GetSourceCount(&self) -> windows::core::Result<u32> {
        Ok(1)
    }
}

fn map_winrt<T>(res: windows::core::Result<T>, context: &str) -> Result<T, String> {
    res.map_err(|err| format!("{context} failed: {err}"))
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
    compositor: Compositor,
    dispatcher: Win32DispatcherGuard,
}

impl Win32FrostedComposition {
    pub(crate) fn new(hwnd: HWND, initially_visible: bool) -> Result<Self, String> {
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
        let blur_effect: IGraphicsEffect = map_winrt(
            D2D1GaussianBlurEffect::new(FROSTED_BLUR_STD_DEV),
            "D2D1GaussianBlurEffect::new",
        )?
        .into();
        let effect_factory = map_winrt(
            compositor.CreateEffectFactory(&blur_effect),
            "CreateEffectFactory",
        )?;
        let effect_brush = map_winrt(effect_factory.CreateBrush(), "CreateBrush")?;
        map_winrt(
            effect_brush.SetSourceParameter(&HSTRING::from("Backdrop"), &host_backdrop),
            "SetSourceParameter",
        )?;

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
            compositor,
            dispatcher,
        })
    }

    pub(crate) fn set_backdrop_visible(&self, visible: bool) {
        let _ = self.backdrop_visual.SetIsVisible(visible);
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
