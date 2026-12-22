use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, mpsc},
};

use windows::{
    Graphics::Effects::{IGraphicsEffect, IGraphicsEffectSource},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Direct2D::{
            CLSID_D2D1GaussianBlur, Common::D2D1_BORDER_MODE_HARD,
            D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE,
            D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
        },
        System::WinRT::{
            Graphics::Direct2D::{
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT, GRAPHICS_EFFECT_PROPERTY_MAPPING_UNKNOWN,
                IGraphicsEffectD2D1Interop,
            },
            RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
        },
        UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, SendMessageW, WM_ERASEBKGND, WM_KILLFOCUS,
            WS_EX_NOREDIRECTIONBITMAP,
        },
    },
    core::{
        ComObject, ComObjectInterface, DYNAMIC_CAST_IID, GUID, HSTRING, IInspectable, IUnknown,
        IUnknownImpl, Interface, PCWSTR,
        imp::{E_NOINTERFACE, E_POINTER, IMarshal},
    },
};

use super::{
    composition::{
        D2D1GaussianBlurEffect, FROSTED_BLUR_STD_DEV, Win32DispatcherGuard,
        Win32FrostedComposition, is_win32_frosted_blur_available, read_hkcu_enable_transparency,
        resolve_enable_transparency_reg, resolve_win32_frosted_availability,
    },
    event_loop::EventHandleSlot,
    stealth::Win32StealthGuard,
    window::{
        BindSwapChainPayload, HwndCommand, Win32Host, Win32SharedBridge, Win32Window,
        apply_frosted_blur_availability_change, dispatch_bind_swapchain_command, to_wide,
    },
};
use crate::types::{Dispatcher, SizeF, WindowConfig, WindowEvent};

fn frosted_cfg(frosted_backdrop: bool, borderless_chrome: bool) -> WindowConfig {
    WindowConfig {
        title: String::from("Kytrix Frosted Test"),
        size: SizeF::new(320.0, 240.0),
        min_size: Some(SizeF::new(160.0, 120.0)),
        max_size: None,
        resizable: true,
        borderless_chrome,
        dark_mode: true,
        frosted_backdrop,
    }
}

#[test]
fn win32_gaussian_blur_effect_com_interop_and_properties() {
    let effect: IGraphicsEffect = D2D1GaussianBlurEffect::new(FROSTED_BLUR_STD_DEV)
        .expect("blur effect")
        .into();
    assert_eq!(effect.Name().expect("default name"), "FrostedBlur");
    effect
        .SetName(&HSTRING::from("RenamedBlur"))
        .expect("set name");
    assert_eq!(effect.Name().expect("updated name"), "RenamedBlur");

    let interop: IGraphicsEffectD2D1Interop = effect.cast().expect("interop cast");
    unsafe {
        assert_eq!(
            interop.GetEffectId().expect("effect id"),
            CLSID_D2D1GaussianBlur
        );
        assert_eq!(interop.GetPropertyCount().expect("prop count"), 3);

        let p0 = interop.GetProperty(0).expect("prop 0");
        assert!(
            (p0.GetSingle().expect("blur amount") - FROSTED_BLUR_STD_DEV).abs() <= f32::EPSILON
        );
        let p1 = interop.GetProperty(1).expect("prop 1");
        assert_eq!(
            p1.GetUInt32().expect("optimization"),
            D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32
        );
        let p2 = interop.GetProperty(2).expect("prop 2");
        assert_eq!(
            p2.GetUInt32().expect("border mode"),
            D2D1_BORDER_MODE_HARD.0 as u32
        );
        assert!(interop.GetProperty(3).is_err());

        let mut idx = u32::MAX;
        let mut mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_UNKNOWN;
        for (name, expected_idx) in [
            (
                "BlurAmount",
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
            ),
            ("Optimization", D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32),
            ("BorderMode", D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32),
        ] {
            let w = to_wide(name);
            interop
                .GetNamedPropertyMapping(PCWSTR(w.as_ptr()), &mut idx, &mut mapping)
                .expect("mapping");
            assert_eq!(idx, expected_idx);
            assert_eq!(mapping, GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT);
        }

        let bad_w = to_wide("UnknownProp");
        assert!(
            interop
                .GetNamedPropertyMapping(PCWSTR(bad_w.as_ptr()), &mut idx, &mut mapping)
                .is_err()
        );
        assert!(
            interop
                .GetNamedPropertyMapping(PCWSTR::null(), &mut idx, &mut mapping)
                .is_err()
        );
        assert!(
            interop
                .GetNamedPropertyMapping(PCWSTR(bad_w.as_ptr()), std::ptr::null_mut(), &mut mapping)
                .is_err()
        );

        assert_eq!(interop.GetSourceCount().expect("source count"), 1);
        assert!(interop.GetSource(0).is_ok());
        assert!(interop.GetSource(1).is_err());
    }

    let fallback: IGraphicsEffect = D2D1GaussianBlurEffect::new(f32::NAN)
        .expect("nan fallback")
        .into();
    let fallback_interop: IGraphicsEffectD2D1Interop = fallback.cast().expect("fallback interop");
    let p0 = unsafe { fallback_interop.GetProperty(0).expect("fallback prop 0") };
    assert!((p0.GetSingle().expect("fallback blur") - FROSTED_BLUR_STD_DEV).abs() <= f32::EPSILON);

    let obj = ComObject::new(D2D1GaussianBlurEffect::new(FROSTED_BLUR_STD_DEV).expect("com obj"));
    assert!(obj.is_reference_count_one());
    let _ = obj.get_impl();
    let mut outer = D2D1GaussianBlurEffect::new(FROSTED_BLUR_STD_DEV)
        .expect("outer")
        .into_outer();
    let _ = outer.get_impl_mut();
    let obj_copy = obj.to_object();
    assert!(!obj.is_reference_count_one());
    drop(obj_copy);
    assert!(obj.is_reference_count_one());

    let _: windows::core::InterfaceRef<'_, IUnknown> = obj.as_interface_ref();
    let _: windows::core::InterfaceRef<'_, IInspectable> = obj.as_interface_ref();
    let _: windows::core::InterfaceRef<'_, IGraphicsEffect> = obj.as_interface_ref();
    let _: windows::core::InterfaceRef<'_, IGraphicsEffectSource> = obj.as_interface_ref();
    let _: windows::core::InterfaceRef<'_, IGraphicsEffectD2D1Interop> = obj.as_interface_ref();

    let mut trust = -1i32;
    unsafe {
        assert_eq!(obj.GetTrustLevel(std::ptr::null_mut()), E_POINTER);
        assert_eq!(obj.GetTrustLevel(&raw mut trust), windows::core::HRESULT(0));
        assert_eq!(trust, 0);

        let mut out_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            obj.QueryInterface(std::ptr::null(), &raw mut out_ptr),
            E_POINTER
        );
        assert_eq!(
            obj.QueryInterface(&<IMarshal as Interface>::IID, &raw mut out_ptr),
            windows::core::HRESULT(0)
        );
        assert!(!out_ptr.is_null());
        drop(IUnknown::from_raw(out_ptr));

        let mut any_ptr: *const dyn std::any::Any = std::ptr::null::<()>();
        assert_eq!(
            obj.QueryInterface(&DYNAMIC_CAST_IID, (&raw mut any_ptr).cast::<*mut c_void>(),),
            windows::core::HRESULT(0)
        );

        let unknown_iid = GUID::from_u128(0xDEAD_BEEF_1234_5678_9ABC_DEF0_1234_5678);
        assert_eq!(
            obj.QueryInterface(&unknown_iid, &raw mut out_ptr),
            E_NOINTERFACE
        );
        assert!(out_ptr.is_null());
    }
    assert!(obj.take().is_ok());
}

#[test]
fn win32_frosted_availability_truth_table() {
    for is_remote in [false, true] {
        for dwm_enabled in [false, true] {
            for transparency_enabled in [false, true] {
                let expected = !is_remote && dwm_enabled && transparency_enabled;
                assert_eq!(
                    resolve_win32_frosted_availability(
                        is_remote,
                        dwm_enabled,
                        transparency_enabled,
                    ),
                    expected
                );
            }
        }
    }
    assert!(resolve_enable_transparency_reg(false, 0));
    assert!(!resolve_enable_transparency_reg(true, 0));
    assert!(resolve_enable_transparency_reg(true, 1));
    let _ = read_hkcu_enable_transparency();
    let _ = is_win32_frosted_blur_available();
}

#[test]
fn win32_frosted_window_ex_style_visual_tree_and_focus_invariance() {
    let _stealth = Win32StealthGuard::enter();

    let plain_win =
        Win32Window::create_hidden(&frosted_cfg(false, true), Dispatcher::new()).expect("plain");
    let plain_ex = unsafe { GetWindowLongPtrW(plain_win.hwnd(), GWL_EXSTYLE) } as u32;
    assert_eq!(plain_ex & WS_EX_NOREDIRECTIONBITMAP.0, 0);
    assert!(!plain_win.backdrop_blur_available());
    assert!(!plain_win.has_frosted_composition());
    drop(plain_win);

    std::thread::spawn(|| {
        let win = Win32Window::create_hidden(&frosted_cfg(true, true), Dispatcher::new())
            .expect("frosted win");
        let frosted_ex = unsafe { GetWindowLongPtrW(win.hwnd(), GWL_EXSTYLE) } as u32;
        assert_ne!(frosted_ex & WS_EX_NOREDIRECTIONBITMAP.0, 0);
        assert_eq!(
            unsafe { SendMessageW(win.hwnd(), WM_ERASEBKGND, Some(WPARAM(0)), Some(LPARAM(0)),) },
            LRESULT(1)
        );
        let expected_avail = is_win32_frosted_blur_available();
        assert_eq!(win.backdrop_blur_available(), expected_avail);
        assert!(win.has_frosted_composition());

        unsafe {
            let _ = SendMessageW(win.hwnd(), WM_KILLFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(win.backdrop_blur_available(), expected_avail);

        let non_borderless =
            Win32Window::create_hidden(&frosted_cfg(true, false), Dispatcher::new())
                .expect("non-borderless frosted");
        assert!(!non_borderless.backdrop_blur_available());
        drop(non_borderless);
        drop(win);
    })
    .join()
    .expect("frosted composition thread");

    std::thread::spawn(|| {
        let win = Win32Window::create_hidden(&frosted_cfg(false, false), Dispatcher::new())
            .expect("comp target win");
        let comp = Win32FrostedComposition::new(win.hwnd(), true).expect("direct composition");
        assert!(comp.is_backdrop_visible());
        comp.set_backdrop_visible(false);
        assert!(!comp.is_backdrop_visible());
        comp.set_backdrop_visible(true);
        assert!(comp.is_backdrop_visible());
        comp.bind_swapchain(None).expect("unbind none");

        let dummy_effect: IGraphicsEffect = D2D1GaussianBlurEffect::new(FROSTED_BLUR_STD_DEV)
            .expect("dummy effect")
            .into();
        let dummy_unk: IUnknown = dummy_effect.cast().expect("dummy unk");
        assert!(comp.bind_swapchain(Some(&dummy_unk)).is_err());

        let test_brush = comp
            .compositor()
            .CreateSurfaceBrush()
            .expect("test surface brush");
        comp.apply_swapchain_surface_brush(&test_brush)
            .expect("apply surface brush config");
        comp.bind_swapchain(None).expect("reset brush");

        let bridge = Win32SharedBridge::new(
            SizeF::new(100.0, 100.0),
            1.0,
            Arc::new(EventHandleSlot::empty()),
            Arc::new(EventHandleSlot::empty()),
        );
        assert!(apply_frosted_blur_availability_change(
            &bridge,
            Some(&comp),
            true
        ));
        assert!(!apply_frosted_blur_availability_change(
            &bridge,
            Some(&comp),
            true
        ));
        assert!(apply_frosted_blur_availability_change(
            &bridge,
            Some(&comp),
            false
        ));
        assert!(!apply_frosted_blur_availability_change(&bridge, None, true));

        let evs = bridge.drain_pending_inputs();
        assert_eq!(
            evs,
            vec![
                WindowEvent::BackdropBlurAvailabilityChanged(true),
                WindowEvent::BackdropBlurAvailabilityChanged(false),
            ]
        );

        drop(comp);
        drop(win);
    })
    .join()
    .expect("direct composition thread");
}

#[test]
fn win32_frosted_host_bind_swapchain_dead_bridge_and_destroy_drain() {
    let _stealth = Win32StealthGuard::enter();

    let host = Win32Host::create(&frosted_cfg(true, true), false).expect("frosted host");
    let handle = host.surface_handle();
    let bind_fn = handle
        .bind_frosted_swapchain
        .expect("frosted host exposes bind_frosted_swapchain");
    assert_eq!(
        host.backdrop_blur_available(),
        is_win32_frosted_blur_available()
    );
    bind_fn(None).expect("unbind none on live frosted host");

    let dummy_effect: IGraphicsEffect = D2D1GaussianBlurEffect::new(FROSTED_BLUR_STD_DEV)
        .expect("dummy effect")
        .into();
    let dummy_insp: IInspectable = dummy_effect.cast().expect("inspectable");
    let dummy_ptr = NonNull::new(dummy_insp.as_raw()).expect("non-null");
    assert!(bind_fn(Some(dummy_ptr)).is_err());

    drop(host);
    assert!(bind_fn(None).is_err());
    assert!(bind_fn(Some(dummy_ptr)).is_err());

    let bridge = Win32SharedBridge::new(
        SizeF::new(100.0, 100.0),
        1.0,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    assert!(dispatch_bind_swapchain_command(HWND::default(), &bridge, Some(dummy_ptr)).is_err());
    assert!(
        dispatch_bind_swapchain_command(HWND(0xDEADusize as *mut c_void), &bridge, Some(dummy_ptr))
            .is_err()
    );
    bridge.mark_dead_for_test();
    assert!(dispatch_bind_swapchain_command(HWND::default(), &bridge, Some(dummy_ptr)).is_err());

    let (tx, rx) = mpsc::sync_channel(1);
    let owned_clone: IUnknown = dummy_insp.cast().expect("unk");
    let raw_clone = owned_clone.as_raw() as usize;
    std::mem::forget(owned_clone);
    let payload = BindSwapChainPayload::new(Some(raw_clone), tx);
    drop(payload);
    assert!(rx.recv().expect("abort reply").is_err());

    let (tx_no_comp, rx_no_comp) = mpsc::sync_channel(1);
    let payload_no_comp = BindSwapChainPayload::new(None, tx_no_comp);
    payload_no_comp.execute(None);
    assert!(rx_no_comp.recv().expect("no-comp reply").is_err());

    let plain_win =
        Win32Window::create_hidden(&frosted_cfg(false, false), Dispatcher::new()).expect("plain");
    let queued_bridge = Arc::new(Win32SharedBridge::new(
        SizeF::new(100.0, 100.0),
        1.0,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    ));
    let (tx_q, rx_q) = mpsc::sync_channel(1);
    let q_clone: IUnknown = dummy_insp.cast().expect("unk");
    let q_raw = q_clone.as_raw() as usize;
    std::mem::forget(q_clone);
    assert!(queued_bridge.post_command_checked(
        plain_win.hwnd(),
        HwndCommand::BindSwapChain(BindSwapChainPayload::new(Some(q_raw), tx_q)),
    ));
    queued_bridge.drain_pending_commands();
    assert!(rx_q.recv().expect("drained reply").is_err());
    drop(plain_win);
}

#[test]
fn win32_bind_swapchain_null_pointer_and_invalid_hwnd() {
    let bridge = Win32SharedBridge::new(
        SizeF::new(64.0, 64.0),
        1.0,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    let dangling = NonNull::new(std::ptr::dangling_mut::<c_void>()).expect("non-null sentinel");
    let _ = &dangling;
    assert!(dispatch_bind_swapchain_command(HWND::default(), &bridge, None).is_err());

    std::thread::spawn(|| {
        let mta_ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
        let guard = Win32DispatcherGuard::enter().expect("mta dispatcher guard");
        assert!(Win32DispatcherGuard::enter().is_err());
        drop(guard);
        if mta_ok {
            unsafe { RoUninitialize() };
        }
    })
    .join()
    .expect("mta guard thread");
}

#[test]
fn win32_frosted_bind_swapchain_concurrent_teardown_never_deadlocks() {
    let _stealth = Win32StealthGuard::enter();
    for _ in 0..300 {
        let host = Win32Host::create(&frosted_cfg(true, true), false).expect("frosted host");
        let handle = host.surface_handle();
        let bind_fn = handle
            .bind_frosted_swapchain
            .expect("frosted host exposes bind_frosted_swapchain");
        let start = Arc::new(std::sync::Barrier::new(3));
        let mut joins = Vec::new();
        let (done_tx, done_rx) = mpsc::channel();
        for _ in 0..2 {
            let start_b = Arc::clone(&start);
            let bind_fn_b = Arc::clone(&bind_fn);
            let tx = done_tx.clone();
            joins.push(std::thread::spawn(move || {
                start_b.wait();
                for _ in 0..5000 {
                    if bind_fn_b(None).is_err() {
                        break;
                    }
                }
                let _ = tx.send(());
            }));
        }
        start.wait();
        std::thread::yield_now();
        drop(host);
        for _ in 0..2 {
            if done_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .is_err()
            {
                panic!("bind_frosted_swapchain deadlocked during concurrent host teardown");
            }
        }
        for join in joins {
            join.join().expect("bind worker");
        }
    }
}
