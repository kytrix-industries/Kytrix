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
            CLSID_D2D1ColorMatrix, CLSID_D2D1Flood, CLSID_D2D1GammaTransfer,
            CLSID_D2D1GaussianBlur,
            Common::{D2D1_BORDER_MODE_HARD, D2D1_COLORMATRIX_ALPHA_MODE_PREMULTIPLIED},
            D2D1_COLORMATRIX_PROP_ALPHA_MODE, D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT,
            D2D1_COLORMATRIX_PROP_COLOR_MATRIX, D2D1_FLOOD_PROP_COLOR,
            D2D1_GAMMATRANSFER_PROP_ALPHA_AMPLITUDE, D2D1_GAMMATRANSFER_PROP_ALPHA_DISABLE,
            D2D1_GAMMATRANSFER_PROP_ALPHA_EXPONENT, D2D1_GAMMATRANSFER_PROP_ALPHA_OFFSET,
            D2D1_GAMMATRANSFER_PROP_BLUE_AMPLITUDE, D2D1_GAMMATRANSFER_PROP_BLUE_DISABLE,
            D2D1_GAMMATRANSFER_PROP_BLUE_EXPONENT, D2D1_GAMMATRANSFER_PROP_BLUE_OFFSET,
            D2D1_GAMMATRANSFER_PROP_CLAMP_OUTPUT, D2D1_GAMMATRANSFER_PROP_GREEN_AMPLITUDE,
            D2D1_GAMMATRANSFER_PROP_GREEN_DISABLE, D2D1_GAMMATRANSFER_PROP_GREEN_EXPONENT,
            D2D1_GAMMATRANSFER_PROP_GREEN_OFFSET, D2D1_GAMMATRANSFER_PROP_RED_AMPLITUDE,
            D2D1_GAMMATRANSFER_PROP_RED_DISABLE, D2D1_GAMMATRANSFER_PROP_RED_EXPONENT,
            D2D1_GAMMATRANSFER_PROP_RED_OFFSET, D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED,
            D2D1_GAUSSIANBLUR_PROP_BORDER_MODE, D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION,
            D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
        },
        System::WinRT::{
            Graphics::Direct2D::{
                GRAPHICS_EFFECT_PROPERTY_MAPPING_COLORMATRIX_ALPHA_MODE,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT, GRAPHICS_EFFECT_PROPERTY_MAPPING_UNKNOWN,
                IGraphicsEffectD2D1Interop,
            },
            RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
        },
        UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, WINDOWPOS,
            WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_KILLFOCUS, WM_SETFOCUS, WM_WINDOWPOSCHANGED,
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
        D2D1EffectNode, D2D1EffectProp, D2D1PropValue, DEFAULT_SDR_WHITE_LEVEL,
        DisplayColorProfile, FROSTED_BLUR_STD_DEV, FROSTED_GAMMA_AMPLITUDE_HDR,
        FROSTED_GAMMA_AMPLITUDE_SDR, FROSTED_GAMMA_EXPONENT_HDR, FROSTED_GAMMA_EXPONENT_SDR,
        Win32DispatcherGuard, Win32FrostedComposition, build_dark_glass_effect_graph,
        build_saturation_matrix_5x4, compute_dark_glass_params, is_win32_frosted_blur_available,
        read_hkcu_enable_transparency, resolve_enable_transparency_reg,
        resolve_win32_backdrop_mode, resolve_win32_frosted_availability, sanitize_non_negative_f32,
        sanitize_positive_f32,
    },
    event_loop::EventHandleSlot,
    perf::bench_win32_dark_glass_profile_switch_us,
    stealth::Win32StealthGuard,
    window::{
        BindSwapChainPayload, HwndCommand, Win32Host, Win32SharedBridge, Win32Window,
        apply_frosted_backdrop_mode_change, dispatch_bind_swapchain_command,
        should_sync_monitor_change, to_wide,
    },
};
use crate::types::{CanvasBackdropMode, Dispatcher, SizeF, WindowConfig, WindowEvent};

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

fn eval_srgb_u8_to_linear(v: u8) -> f32 {
    let x = f32::from(v) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn eval_linear_to_srgb_u8(lin: f32) -> u8 {
    let x = lin.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

fn apply_color_matrix_5x4(rgb: [f32; 3], m: &[f32; 20], clamp_output: bool) -> [f32; 3] {
    let out = [
        rgb[0] * m[0] + rgb[1] * m[4] + rgb[2] * m[8] + m[16],
        rgb[0] * m[1] + rgb[1] * m[5] + rgb[2] * m[9] + m[17],
        rgb[0] * m[2] + rgb[1] * m[6] + rgb[2] * m[10] + m[18],
    ];
    if clamp_output {
        out.map(|v| v.clamp(0.0, 1.0))
    } else {
        out
    }
}

fn eval_sdr_dark_glass(
    rgb_u8: [u8; 3],
    params: &super::composition::DarkGlassEffectParams,
) -> [u8; 3] {
    let shoulder = rgb_u8.map(|c| {
        let u = f32::from(c) / 255.0;
        (params.gamma_amplitude * u.powf(params.gamma_exponent)).clamp(0.0, 1.0)
    });
    let out = apply_color_matrix_5x4(
        shoulder,
        &params.vibrancy_matrix,
        params.clamp_vibrancy_output,
    );
    out.map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8)
}

fn eval_hdr_dark_glass(
    lin_cccs: [f32; 3],
    mult: f32,
    params: &super::composition::DarkGlassEffectParams,
) -> [u8; 3] {
    let norm_m = params.hdr_normalize_matrix.expect("hdr normalize matrix");
    let norm = apply_color_matrix_5x4(lin_cccs, &norm_m, true);
    let shoulder =
        norm.map(|u| (params.gamma_amplitude * u.powf(params.gamma_exponent)).clamp(0.0, 1.0));
    let out = apply_color_matrix_5x4(
        shoulder,
        &params.vibrancy_matrix,
        params.clamp_vibrancy_output,
    );
    out.map(|v| eval_linear_to_srgb_u8(v / mult))
}

#[test]
fn win32_dark_glass_color_calibration_sdr_and_hdr_acm() {
    assert_eq!(
        DisplayColorProfile::default(),
        DisplayColorProfile::from_raw(None)
    );
    assert_eq!(
        DisplayColorProfile::from_raw(Some((false, 0))),
        DisplayColorProfile {
            advanced_color_enabled: false,
            sdr_white_level: DEFAULT_SDR_WHITE_LEVEL,
        }
    );
    assert_eq!(
        DisplayColorProfile::from_raw(Some((true, 3000))),
        DisplayColorProfile {
            advanced_color_enabled: true,
            sdr_white_level: 3000,
        }
    );
    assert!(
        (DisplayColorProfile {
            advanced_color_enabled: true,
            sdr_white_level: 0,
        }
        .sdr_white_multiplier()
            - 1.0)
            .abs()
            <= 1e-6
    );
    assert!(
        (DisplayColorProfile {
            advanced_color_enabled: true,
            sdr_white_level: 100,
        }
        .sdr_white_multiplier()
            - 0.5)
            .abs()
            <= 1e-6
    );
    assert!(
        (DisplayColorProfile {
            advanced_color_enabled: true,
            sdr_white_level: 50_000,
        }
        .sdr_white_multiplier()
            - 12.5)
            .abs()
            <= 1e-6
    );

    assert_eq!(sanitize_positive_f32(f32::NAN, 20.0), 20.0);
    assert_eq!(sanitize_positive_f32(-5.0, 20.0), 20.0);
    assert_eq!(sanitize_positive_f32(0.0, 20.0), 20.0);
    assert_eq!(sanitize_positive_f32(f32::INFINITY, 20.0), 20.0);
    assert_eq!(sanitize_positive_f32(24.0, 20.0), 24.0);
    assert_eq!(sanitize_non_negative_f32(f32::NAN, 1.0), 1.0);
    assert_eq!(sanitize_non_negative_f32(-0.1, 1.0), 1.0);
    assert_eq!(sanitize_non_negative_f32(0.0, 1.0), 0.0);
    assert_eq!(sanitize_non_negative_f32(2.0, 1.0), 2.0);

    let bad_sat = build_saturation_matrix_5x4(f32::NAN, -1.0, f32::INFINITY);
    assert_eq!(
        apply_color_matrix_5x4([0.3, 0.5, 0.7], &bad_sat, true),
        [0.3, 0.5, 0.7]
    );
    let sat_2x = build_saturation_matrix_5x4(2.0, 1.0, 0.08);
    let neutral_out = apply_color_matrix_5x4([0.2, 0.2, 0.2], &sat_2x, false);
    for ch in neutral_out {
        assert!((ch - 0.28).abs() <= 1e-5);
    }
    let chroma_in = [0.22, 0.14, 0.10];
    let chroma_out = apply_color_matrix_5x4(chroma_in, &sat_2x, false);
    let luma_in = 0.2126 * chroma_in[0] + 0.7152 * chroma_in[1] + 0.0722 * chroma_in[2];
    let luma_out = 0.2126 * chroma_out[0] + 0.7152 * chroma_out[1] + 0.0722 * chroma_out[2];
    assert!((luma_out - (luma_in + 0.08)).abs() <= 1e-5);

    let sdr = compute_dark_glass_params(DisplayColorProfile::default());
    assert_eq!(sdr.blur_std_dev, FROSTED_BLUR_STD_DEV);
    assert_eq!(FROSTED_BLUR_STD_DEV, 20.0);
    assert!(sdr.hdr_normalize_matrix.is_none());
    assert_eq!(sdr.gamma_amplitude, FROSTED_GAMMA_AMPLITUDE_SDR);
    assert_eq!(sdr.gamma_exponent, FROSTED_GAMMA_EXPONENT_SDR);
    assert!(sdr.clamp_vibrancy_output);

    assert_eq!(eval_sdr_dark_glass([0, 0, 0], &sdr), [0x16, 0x16, 0x16]);
    assert_eq!(
        eval_sdr_dark_glass([255, 255, 255], &sdr),
        [0x46, 0x46, 0x46]
    );

    let olive = eval_sdr_dark_glass([75, 91, 21], &sdr);
    let olive_luma =
        0.2126 * f32::from(olive[0]) + 0.7152 * f32::from(olive[1]) + 0.0722 * f32::from(olive[2]);
    let olive_chroma = olive[0].max(olive[1]).max(olive[2]) - olive[0].min(olive[1]).min(olive[2]);
    assert!(olive_luma >= 49.0, "olive luma too dark: {olive:?}");
    assert!(olive_chroma >= 27, "olive chroma too muted: {olive:?}");

    let sunset = eval_sdr_dark_glass([197, 101, 90], &sdr);
    let sunset_luma = 0.2126 * f32::from(sunset[0])
        + 0.7152 * f32::from(sunset[1])
        + 0.0722 * f32::from(sunset[2]);
    let sunset_chroma =
        sunset[0].max(sunset[1]).max(sunset[2]) - sunset[0].min(sunset[1]).min(sunset[2]);
    assert!(sunset_luma >= 55.0, "sunset luma too dark: {sunset:?}");
    assert!(sunset_chroma >= 20, "sunset chroma too muted: {sunset:?}");

    let natural_patches: [[u8; 3]; 9] = [
        [0, 0, 0],
        [55, 62, 75],
        [75, 91, 21],
        [88, 109, 18],
        [154, 71, 72],
        [197, 101, 90],
        [149, 159, 181],
        [128, 128, 128],
        [255, 255, 255],
    ];

    for (level, expected_mult) in [
        (1000u32, 1.0f32),
        (2000, 2.0),
        (3000, 3.0),
        (5000, 5.0),
        (12_500, 12.5),
    ] {
        let profile = DisplayColorProfile {
            advanced_color_enabled: true,
            sdr_white_level: level,
        };
        assert!((profile.sdr_white_multiplier() - expected_mult).abs() <= 1e-6);
        let hdr = compute_dark_glass_params(profile);
        assert!(hdr.hdr_normalize_matrix.is_some());
        assert_eq!(hdr.gamma_amplitude, FROSTED_GAMMA_AMPLITUDE_HDR);
        assert_eq!(hdr.gamma_exponent, FROSTED_GAMMA_EXPONENT_HDR);
        assert!(!hdr.clamp_vibrancy_output);

        for patch in natural_patches {
            let sdr_out = eval_sdr_dark_glass(patch, &sdr);
            let lin_cccs = patch.map(|c| eval_srgb_u8_to_linear(c) * expected_mult);
            let hdr_out = eval_hdr_dark_glass(lin_cccs, expected_mult, &hdr);
            for ch in 0..3 {
                assert!(
                    sdr_out[ch].abs_diff(hdr_out[ch]) <= 2,
                    "SDR/HDR mismatch on {patch:?} at level {level}: sdr={sdr_out:?} hdr={hdr_out:?}"
                );
            }
        }
        assert_eq!(
            eval_hdr_dark_glass([0.0; 3], expected_mult, &hdr),
            [0x16, 0x16, 0x16]
        );
        assert_eq!(
            eval_hdr_dark_glass([expected_mult; 3], expected_mult, &hdr),
            [0x46, 0x46, 0x46]
        );
        assert_eq!(
            eval_hdr_dark_glass([12.5 * expected_mult; 3], expected_mult, &hdr),
            [0x46, 0x46, 0x46]
        );
        assert_eq!(
            eval_hdr_dark_glass([-0.5 * expected_mult; 3], expected_mult, &hdr),
            [0x16, 0x16, 0x16]
        );
    }
}

#[test]
fn win32_dark_glass_effect_graph_com_interop_and_properties() {
    let mut sdr_params = compute_dark_glass_params(DisplayColorProfile::default());
    sdr_params.blur_std_dev = f32::NAN;
    sdr_params.gamma_amplitude = -1.0;
    sdr_params.gamma_exponent = 0.0;
    let sdr_effect: IGraphicsEffect =
        build_dark_glass_effect_graph(sdr_params).expect("sdr dark glass graph");
    assert_eq!(sdr_effect.Name().expect("vib name"), "DarkGlassVibrancy");
    sdr_effect
        .SetName(&HSTRING::from("RenamedVibrancy"))
        .expect("set name");
    assert_eq!(sdr_effect.Name().expect("updated name"), "RenamedVibrancy");

    let vib_interop: IGraphicsEffectD2D1Interop = sdr_effect.cast().expect("vib interop");
    unsafe {
        assert_eq!(
            vib_interop.GetEffectId().expect("vib id"),
            CLSID_D2D1ColorMatrix
        );
        assert_eq!(vib_interop.GetPropertyCount().expect("vib props"), 3);
        let mut mat_arr = windows::core::Array::new();
        vib_interop
            .GetProperty(0)
            .expect("vib matrix")
            .GetSingleArray(&mut mat_arr)
            .expect("vib array");
        assert_eq!(mat_arr.len(), 20);
        assert_eq!(
            vib_interop
                .GetProperty(1)
                .expect("alpha mode")
                .GetUInt32()
                .expect("premul"),
            D2D1_COLORMATRIX_ALPHA_MODE_PREMULTIPLIED.0 as u32
        );
        assert!(
            vib_interop
                .GetProperty(2)
                .expect("clamp")
                .GetBoolean()
                .expect("bool")
        );
        assert!(vib_interop.GetProperty(3).is_err());
        assert_eq!(vib_interop.GetSourceCount().expect("vib sources"), 1);
        assert!(vib_interop.GetSource(1).is_err());

        let mut idx = u32::MAX;
        let mut mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_UNKNOWN;
        for (name, exp_idx, exp_map) in [
            (
                "ColorMatrix",
                D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
            ),
            (
                "AlphaMode",
                D2D1_COLORMATRIX_PROP_ALPHA_MODE.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_COLORMATRIX_ALPHA_MODE,
            ),
            (
                "ClampOutput",
                D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
            ),
        ] {
            let w = to_wide(name);
            vib_interop
                .GetNamedPropertyMapping(PCWSTR(w.as_ptr()), &mut idx, &mut mapping)
                .expect("vib mapping");
            assert_eq!(idx, exp_idx);
            assert_eq!(mapping, exp_map);
        }

        let bad_w = to_wide("UnknownProp");
        assert!(
            vib_interop
                .GetNamedPropertyMapping(PCWSTR(bad_w.as_ptr()), &mut idx, &mut mapping)
                .is_err()
        );
        assert!(
            vib_interop
                .GetNamedPropertyMapping(PCWSTR::null(), &mut idx, &mut mapping)
                .is_err()
        );
        assert!(
            vib_interop
                .GetNamedPropertyMapping(PCWSTR(bad_w.as_ptr()), std::ptr::null_mut(), &mut mapping)
                .is_err()
        );

        let shoulder_src = vib_interop.GetSource(0).expect("shoulder src");
        let shoulder_interop: IGraphicsEffectD2D1Interop =
            shoulder_src.cast().expect("shoulder interop");
        assert_eq!(
            shoulder_interop.GetEffectId().expect("gamma id"),
            CLSID_D2D1GammaTransfer
        );
        assert_eq!(
            shoulder_interop.GetPropertyCount().expect("gamma props"),
            17
        );
        assert!(
            (shoulder_interop
                .GetProperty(0)
                .expect("red amp")
                .GetSingle()
                .expect("f32")
                - FROSTED_GAMMA_AMPLITUDE_SDR)
                .abs()
                <= 1e-6
        );
        assert!(
            (shoulder_interop
                .GetProperty(1)
                .expect("red exp")
                .GetSingle()
                .expect("f32")
                - FROSTED_GAMMA_EXPONENT_SDR)
                .abs()
                <= 1e-6
        );
        assert!(
            shoulder_interop
                .GetProperty(15)
                .expect("alpha disable")
                .GetBoolean()
                .expect("bool")
        );
        assert!(
            shoulder_interop
                .GetProperty(16)
                .expect("clamp output")
                .GetBoolean()
                .expect("bool")
        );
        for (name, exp_idx) in [
            (
                "RedAmplitude",
                D2D1_GAMMATRANSFER_PROP_RED_AMPLITUDE.0 as u32,
            ),
            ("RedExponent", D2D1_GAMMATRANSFER_PROP_RED_EXPONENT.0 as u32),
            ("RedOffset", D2D1_GAMMATRANSFER_PROP_RED_OFFSET.0 as u32),
            ("RedDisable", D2D1_GAMMATRANSFER_PROP_RED_DISABLE.0 as u32),
            (
                "GreenAmplitude",
                D2D1_GAMMATRANSFER_PROP_GREEN_AMPLITUDE.0 as u32,
            ),
            (
                "GreenExponent",
                D2D1_GAMMATRANSFER_PROP_GREEN_EXPONENT.0 as u32,
            ),
            ("GreenOffset", D2D1_GAMMATRANSFER_PROP_GREEN_OFFSET.0 as u32),
            (
                "GreenDisable",
                D2D1_GAMMATRANSFER_PROP_GREEN_DISABLE.0 as u32,
            ),
            (
                "BlueAmplitude",
                D2D1_GAMMATRANSFER_PROP_BLUE_AMPLITUDE.0 as u32,
            ),
            (
                "BlueExponent",
                D2D1_GAMMATRANSFER_PROP_BLUE_EXPONENT.0 as u32,
            ),
            ("BlueOffset", D2D1_GAMMATRANSFER_PROP_BLUE_OFFSET.0 as u32),
            ("BlueDisable", D2D1_GAMMATRANSFER_PROP_BLUE_DISABLE.0 as u32),
            (
                "AlphaAmplitude",
                D2D1_GAMMATRANSFER_PROP_ALPHA_AMPLITUDE.0 as u32,
            ),
            (
                "AlphaExponent",
                D2D1_GAMMATRANSFER_PROP_ALPHA_EXPONENT.0 as u32,
            ),
            ("AlphaOffset", D2D1_GAMMATRANSFER_PROP_ALPHA_OFFSET.0 as u32),
            (
                "AlphaDisable",
                D2D1_GAMMATRANSFER_PROP_ALPHA_DISABLE.0 as u32,
            ),
            ("ClampOutput", D2D1_GAMMATRANSFER_PROP_CLAMP_OUTPUT.0 as u32),
        ] {
            let w = to_wide(name);
            shoulder_interop
                .GetNamedPropertyMapping(PCWSTR(w.as_ptr()), &mut idx, &mut mapping)
                .expect("gamma mapping");
            assert_eq!(idx, exp_idx);
            assert_eq!(mapping, GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT);
        }

        let blur_src = shoulder_interop.GetSource(0).expect("sdr blur src");
        let blur_interop: IGraphicsEffectD2D1Interop = blur_src.cast().expect("blur interop");
        assert_eq!(
            blur_interop.GetEffectId().expect("blur id"),
            CLSID_D2D1GaussianBlur
        );
        assert_eq!(blur_interop.GetPropertyCount().expect("blur props"), 3);
        assert!(
            (blur_interop
                .GetProperty(0)
                .expect("blur std")
                .GetSingle()
                .expect("std")
                - FROSTED_BLUR_STD_DEV)
                .abs()
                <= 1e-6
        );
        assert_eq!(
            blur_interop
                .GetProperty(1)
                .expect("opt")
                .GetUInt32()
                .expect("speed"),
            D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32
        );
        assert_eq!(
            blur_interop
                .GetProperty(2)
                .expect("border")
                .GetUInt32()
                .expect("hard"),
            D2D1_BORDER_MODE_HARD.0 as u32
        );
        for (name, exp_idx) in [
            (
                "BlurAmount",
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
            ),
            ("Optimization", D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32),
            ("BorderMode", D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32),
        ] {
            let w = to_wide(name);
            blur_interop
                .GetNamedPropertyMapping(PCWSTR(w.as_ptr()), &mut idx, &mut mapping)
                .expect("blur mapping");
            assert_eq!(idx, exp_idx);
            assert_eq!(mapping, GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT);
        }
        assert_eq!(blur_interop.GetSourceCount().expect("blur sources"), 1);
        assert!(blur_interop.GetSource(0).is_ok());

        let hdr_effect: IGraphicsEffect =
            build_dark_glass_effect_graph(compute_dark_glass_params(DisplayColorProfile {
                advanced_color_enabled: true,
                sdr_white_level: 3000,
            }))
            .expect("hdr dark glass graph");
        let hdr_vib: IGraphicsEffectD2D1Interop = hdr_effect.cast().expect("hdr vib");
        assert!(
            !hdr_vib
                .GetProperty(2)
                .expect("hdr clamp")
                .GetBoolean()
                .expect("bool")
        );
        let hdr_shoulder: IGraphicsEffectD2D1Interop = hdr_vib
            .GetSource(0)
            .expect("hdr shoulder")
            .cast()
            .expect("hdr shoulder interop");
        assert_eq!(
            hdr_shoulder.GetEffectId().expect("hdr gamma"),
            CLSID_D2D1GammaTransfer
        );
        let hdr_norm: IGraphicsEffectD2D1Interop = hdr_shoulder
            .GetSource(0)
            .expect("hdr norm")
            .cast()
            .expect("hdr norm interop");
        assert_eq!(
            hdr_norm.GetEffectId().expect("hdr norm matrix"),
            CLSID_D2D1ColorMatrix
        );
        assert!(
            hdr_norm
                .GetProperty(2)
                .expect("norm clamp")
                .GetBoolean()
                .expect("bool")
        );
        let hdr_blur: IGraphicsEffectD2D1Interop = hdr_norm
            .GetSource(0)
            .expect("hdr blur")
            .cast()
            .expect("hdr blur interop");
        assert_eq!(
            hdr_blur.GetEffectId().expect("hdr blur id"),
            CLSID_D2D1GaussianBlur
        );
    }

    let make_node = || {
        D2D1EffectNode::new(
            "TestNode",
            CLSID_D2D1Flood,
            vec![D2D1EffectProp::new(
                "Color",
                D2D1_FLOOD_PROP_COLOR.0 as u32,
                GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                D2D1PropValue::SingleArray(vec![0.1, 0.1, 0.1, 1.0]),
            )],
            Vec::new(),
        )
    };
    let obj = ComObject::new(make_node());
    assert!(obj.is_reference_count_one());
    let _ = obj.get_impl();
    let mut outer = make_node().into_outer();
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
            obj.QueryInterface(&DYNAMIC_CAST_IID, (&raw mut any_ptr).cast::<*mut c_void>()),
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
fn win32_frosted_availability_backdrop_mode_and_monitor_debounce() {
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
    for requested in [false, true] {
        for comp_active in [false, true] {
            for transparency in [false, true] {
                let expected = if requested && comp_active && transparency {
                    CanvasBackdropMode::PreTintedMaterial
                } else {
                    CanvasBackdropMode::Opaque
                };
                assert_eq!(
                    resolve_win32_backdrop_mode(requested, comp_active, transparency),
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

    let mut last_mon = 0isize;
    assert!(!should_sync_monitor_change(&mut last_mon, 0));
    assert!(should_sync_monitor_change(&mut last_mon, 100));
    assert_eq!(last_mon, 100);
    assert!(!should_sync_monitor_change(&mut last_mon, 100));
    assert!(!should_sync_monitor_change(&mut last_mon, 0));
    assert!(should_sync_monitor_change(&mut last_mon, 200));
    assert_eq!(last_mon, 200);
}

#[test]
fn win32_frosted_window_ex_style_visual_tree_profile_and_focus_invariance() {
    let _stealth = Win32StealthGuard::enter();

    let plain_win =
        Win32Window::create_hidden(&frosted_cfg(false, true), Dispatcher::new()).expect("plain");
    let plain_ex = unsafe { GetWindowLongPtrW(plain_win.hwnd(), GWL_EXSTYLE) } as u32;
    assert_eq!(plain_ex & WS_EX_NOREDIRECTIONBITMAP.0, 0);
    assert_eq!(plain_win.canvas_backdrop_mode(), CanvasBackdropMode::Opaque);
    assert!(!plain_win.has_frosted_composition());
    assert!(plain_win.frosted_color_profile().is_none());
    drop(plain_win);

    std::thread::spawn(|| {
        let win = Win32Window::create_hidden(&frosted_cfg(true, true), Dispatcher::new())
            .expect("frosted win");
        let frosted_ex = unsafe { GetWindowLongPtrW(win.hwnd(), GWL_EXSTYLE) } as u32;
        assert_ne!(frosted_ex & WS_EX_NOREDIRECTIONBITMAP.0, 0);
        assert_eq!(
            unsafe { SendMessageW(win.hwnd(), WM_ERASEBKGND, Some(WPARAM(0)), Some(LPARAM(0))) },
            LRESULT(1)
        );
        let expected_mode =
            resolve_win32_backdrop_mode(true, true, is_win32_frosted_blur_available());
        assert_eq!(win.canvas_backdrop_mode(), expected_mode);
        assert!(win.has_frosted_composition());
        assert!(win.frosted_color_profile().is_some());
        let initial_mon = win.last_monitor_raw();
        assert_ne!(initial_mon, 0);

        unsafe {
            let _ = SendMessageW(win.hwnd(), WM_KILLFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
            let _ = SendMessageW(win.hwnd(), WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(win.canvas_backdrop_mode(), expected_mode);

        let wp = WINDOWPOS {
            hwnd: win.hwnd(),
            hwndInsertAfter: HWND::default(),
            x: -32000,
            y: -32000,
            cx: 320,
            cy: 240,
            flags: SWP_NOACTIVATE | SWP_NOZORDER,
        };
        unsafe {
            let _ = SendMessageW(
                win.hwnd(),
                WM_WINDOWPOSCHANGED,
                Some(WPARAM(0)),
                Some(LPARAM(&raw const wp as isize)),
            );
            win.reset_last_monitor_for_test();
            let _ = SendMessageW(
                win.hwnd(),
                WM_WINDOWPOSCHANGED,
                Some(WPARAM(0)),
                Some(LPARAM(&raw const wp as isize)),
            );
            let _ = SendMessageW(
                win.hwnd(),
                WM_DISPLAYCHANGE,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
        assert_eq!(win.last_monitor_raw(), initial_mon);
        assert_eq!(win.canvas_backdrop_mode(), expected_mode);

        let non_borderless =
            Win32Window::create_hidden(&frosted_cfg(true, false), Dispatcher::new())
                .expect("non-borderless frosted");
        assert_eq!(
            non_borderless.canvas_backdrop_mode(),
            CanvasBackdropMode::Opaque
        );
        drop(non_borderless);
        drop(win);
    })
    .join()
    .expect("frosted composition thread");

    std::thread::spawn(|| {
        let win = Win32Window::create_hidden(&frosted_cfg(false, false), Dispatcher::new())
            .expect("comp target win");
        let mut comp =
            Win32FrostedComposition::new(win.hwnd(), true, DisplayColorProfile::default())
                .expect("direct composition");
        assert!(comp.is_backdrop_visible());
        assert_eq!(comp.color_profile(), DisplayColorProfile::default());
        assert!(
            !comp
                .apply_color_profile(DisplayColorProfile::default())
                .expect("dedup sdr")
        );
        let hdr_240 = DisplayColorProfile {
            advanced_color_enabled: true,
            sdr_white_level: 3000,
        };
        assert!(comp.apply_color_profile(hdr_240).expect("switch hdr 240"));
        assert_eq!(comp.color_profile(), hdr_240);
        assert!(!comp.apply_color_profile(hdr_240).expect("dedup hdr 240"));
        assert!(
            comp.apply_color_profile(DisplayColorProfile::default())
                .expect("switch back sdr")
        );

        comp.set_backdrop_visible(false);
        assert!(!comp.is_backdrop_visible());
        comp.set_backdrop_visible(true);
        assert!(comp.is_backdrop_visible());
        comp.bind_swapchain(None).expect("unbind none");

        let dummy_effect = build_dark_glass_effect_graph(compute_dark_glass_params(
            DisplayColorProfile::default(),
        ))
        .expect("dummy effect");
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
        assert!(apply_frosted_backdrop_mode_change(
            &bridge,
            Some(&comp),
            true,
            true,
        ));
        assert!(!apply_frosted_backdrop_mode_change(
            &bridge,
            Some(&comp),
            true,
            true,
        ));
        assert!(apply_frosted_backdrop_mode_change(
            &bridge,
            Some(&comp),
            true,
            false,
        ));
        assert!(!apply_frosted_backdrop_mode_change(
            &bridge, None, true, true,
        ));

        let evs = bridge.drain_pending_inputs();
        assert_eq!(
            evs,
            vec![
                WindowEvent::CanvasBackdropModeChanged(CanvasBackdropMode::PreTintedMaterial),
                WindowEvent::CanvasBackdropModeChanged(CanvasBackdropMode::Opaque),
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
        host.canvas_backdrop_mode(),
        resolve_win32_backdrop_mode(true, true, is_win32_frosted_blur_available())
    );
    bind_fn(None).expect("unbind none on live frosted host");

    let dummy_effect =
        build_dark_glass_effect_graph(compute_dark_glass_params(DisplayColorProfile::default()))
            .expect("dummy effect");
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

    let switch_us = bench_win32_dark_glass_profile_switch_us(2);
    assert!(switch_us.is_finite() && switch_us >= 0.0);
}
