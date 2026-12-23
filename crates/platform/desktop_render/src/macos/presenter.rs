use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceLinearSRGB};
use objc2_metal::{MTLCommandBuffer, MTLDrawable, MTLPixelFormat, MTLTexture};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use crate::{
    capacity::surface_err,
    error::RenderError,
    macos::{device::SharedMetalContext, memory::MAX_SURFACE_DIM},
};

pub type RawDrawableTakeFn = Arc<dyn Fn() -> Option<(NonNull<c_void>, f64)> + Send + Sync>;

pub(crate) struct QueuedMetalDrawable {
    pub drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>,
}

unsafe impl Send for QueuedMetalDrawable {}
unsafe impl Sync for QueuedMetalDrawable {}

pub(crate) struct MetalPresenter {
    layer: Retained<CAMetalLayer>,
    display_link_attached: Option<Arc<AtomicBool>>,
    take_drawable: Option<RawDrawableTakeFn>,
    active: (u32, u32),
    frosted_backdrop: bool,
    in_modal_loop: bool,
    framebuffer_only: bool,
    current_drawable: Option<QueuedMetalDrawable>,
    resize_buffers_count: u64,
}

unsafe impl Send for MetalPresenter {}

impl MetalPresenter {
    pub(crate) fn new(
        ctx: &SharedMetalContext,
        layer: Retained<CAMetalLayer>,
        width: u32,
        height: u32,
        scale: f32,
        display_link_attached: Option<Arc<AtomicBool>>,
        take_drawable: Option<RawDrawableTakeFn>,
        frosted_backdrop: bool,
        initial_opaque: bool,
    ) -> Result<Self, RenderError> {
        Self::new_with_colorspace(
            ctx,
            layer,
            width,
            height,
            scale,
            display_link_attached,
            take_drawable,
            frosted_backdrop,
            initial_opaque,
            &mut || CGColorSpace::with_name(Some(unsafe { kCGColorSpaceLinearSRGB })),
        )
    }

    pub(crate) fn new_with_colorspace(
        ctx: &SharedMetalContext,
        layer: Retained<CAMetalLayer>,
        width: u32,
        height: u32,
        scale: f32,
        display_link_attached: Option<Arc<AtomicBool>>,
        take_drawable: Option<RawDrawableTakeFn>,
        frosted_backdrop: bool,
        initial_opaque: bool,
        make_cs: &mut dyn FnMut() -> Option<CFRetained<CGColorSpace>>,
    ) -> Result<Self, RenderError> {
        let active = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        Self::new_with(
            layer,
            active,
            display_link_attached,
            take_drawable,
            frosted_backdrop,
            &mut |l| {
                l.setDevice(Some(&ctx.device));
                l.setPixelFormat(MTLPixelFormat::RGBA16Float);
                let cs = make_cs()
                    .ok_or_else(|| surface_err("failed to create linear sRGB CGColorSpace"))?;
                l.setColorspace(Some(&cs));
                l.setWantsExtendedDynamicRangeContent(false);
                if l.maximumDrawableCount() != 3 {
                    l.setMaximumDrawableCount(3);
                }
                l.setOpaque(initial_opaque);
                l.setDisplaySyncEnabled(true);
                l.setFramebufferOnly(true);
                l.setPresentsWithTransaction(false);
                l.setContentsScale(f64::from(scale.max(1.0)));
                l.setDrawableSize(CGSize::new(f64::from(active.0), f64::from(active.1)));
                Ok(())
            },
        )
    }

    pub(crate) fn new_with(
        layer: Retained<CAMetalLayer>,
        active: (u32, u32),
        display_link_attached: Option<Arc<AtomicBool>>,
        take_drawable: Option<RawDrawableTakeFn>,
        frosted_backdrop: bool,
        configure: &mut dyn FnMut(&CAMetalLayer) -> Result<(), RenderError>,
    ) -> Result<Self, RenderError> {
        configure(&layer)?;
        Ok(Self {
            layer,
            display_link_attached,
            take_drawable,
            active,
            frosted_backdrop,
            in_modal_loop: false,
            framebuffer_only: true,
            current_drawable: None,
            resize_buffers_count: 0,
        })
    }

    pub(crate) fn is_translucent(&self) -> bool {
        self.frosted_backdrop
    }

    pub(crate) fn active_dimensions(&self) -> (u32, u32) {
        self.active
    }

    pub(crate) fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        next != self.active
    }

    pub(crate) fn set_in_modal_loop(&mut self, in_modal: bool) {
        if self.in_modal_loop != in_modal {
            self.in_modal_loop = in_modal;
            self.layer.setPresentsWithTransaction(in_modal);
        }
    }

    pub(crate) fn set_needs_backdrop_read(&mut self, needs_read: bool) {
        let fb_only = !needs_read;
        if self.framebuffer_only != fb_only {
            self.framebuffer_only = fb_only;
            self.layer.setFramebufferOnly(fb_only);
        }
    }

    pub(crate) fn resize(&mut self, width: u32, height: u32) -> bool {
        let next = (
            width.clamp(1, MAX_SURFACE_DIM),
            height.clamp(1, MAX_SURFACE_DIM),
        );
        if next != self.active {
            self.active = next;
            self.layer
                .setDrawableSize(CGSize::new(f64::from(next.0), f64::from(next.1)));
            if let Some(take) = &self.take_drawable {
                while let Some((raw_ptr, _)) = take() {
                    drop(unsafe {
                        Retained::from_raw(
                            raw_ptr
                                .cast::<ProtocolObject<dyn CAMetalDrawable>>()
                                .as_ptr(),
                        )
                    });
                }
            }
            self.resize_buffers_count += 1;
            true
        } else {
            false
        }
    }

    pub(crate) fn acquire_with(
        &mut self,
        next_drawable: &mut dyn FnMut(
            &CAMetalLayer,
        )
            -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>>,
    ) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        if let Some(take) = &self.take_drawable
            && let Some((raw_ptr, _)) = take()
            && let Some(drawable) = unsafe {
                Retained::from_raw(
                    raw_ptr
                        .cast::<ProtocolObject<dyn CAMetalDrawable>>()
                        .as_ptr(),
                )
            }
        {
            let tex = drawable.texture();
            let size_ok =
                tex.width() == self.active.0 as usize && tex.height() == self.active.1 as usize;
            let usage_ok = self.framebuffer_only || !tex.isFramebufferOnly();
            if size_ok && usage_ok {
                self.current_drawable = Some(QueuedMetalDrawable { drawable });
                return Some(tex);
            }
        }
        if self
            .display_link_attached
            .as_ref()
            .is_some_and(|a| a.load(Ordering::Acquire))
        {
            return None;
        }
        let drawable = next_drawable(&self.layer)?;
        let tex = drawable.texture();
        self.current_drawable = Some(QueuedMetalDrawable { drawable });
        Some(tex)
    }

    pub(crate) fn acquire(&mut self) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        self.acquire_with(&mut |l| l.nextDrawable())
    }

    pub(crate) fn commit_and_present(&mut self, cmd_buf: &ProtocolObject<dyn MTLCommandBuffer>) {
        let queued = self.current_drawable.take();
        commit_and_present_with(
            self.in_modal_loop,
            queued,
            &mut || cmd_buf.commit(),
            &mut || cmd_buf.waitUntilScheduled(),
            &mut |drawable| {
                let mtl_drawable: &ProtocolObject<dyn MTLDrawable> =
                    ProtocolObject::from_ref(drawable);
                cmd_buf.presentDrawable(mtl_drawable);
            },
            &mut |drawable| {
                let mtl_drawable: &ProtocolObject<dyn MTLDrawable> =
                    ProtocolObject::from_ref(drawable);
                mtl_drawable.present();
            },
        );
    }

    pub(crate) fn resize_buffers_count(&self) -> u64 {
        self.resize_buffers_count
    }

    pub(crate) fn current_max_latency(&self) -> u32 {
        if self.in_modal_loop { 2 } else { 1 }
    }
}

pub(crate) fn commit_and_present_with(
    in_modal_loop: bool,
    queued: Option<QueuedMetalDrawable>,
    commit: &mut dyn FnMut(),
    wait_scheduled: &mut dyn FnMut(),
    schedule_present: &mut dyn FnMut(&ProtocolObject<dyn CAMetalDrawable>),
    present_now: &mut dyn FnMut(&ProtocolObject<dyn CAMetalDrawable>),
) {
    match queued {
        Some(q) if in_modal_loop => {
            commit();
            wait_scheduled();
            present_now(&q.drawable);
        }
        Some(q) => {
            schedule_present(&q.drawable);
            commit();
        }
        None => {
            commit();
        }
    }
}
