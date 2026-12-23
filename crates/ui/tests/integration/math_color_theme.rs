use std::sync::Arc;

use ui::{
    app::App,
    color::Color,
    event::CanvasBackdropMode,
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price, format_signed_delta},
    },
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    style::{FontFamilyRole, VisualStyle},
    theme::{
        CANVAS_RAW_BLUR_ALPHA, ControlSize, FLOATING_BACKDROP_BLUR_PX, IconSize,
        MODAL_BACKDROP_BLUR_PX, MarketColorScheme, SurfaceRole, TextRole, Theme, ThemeConfig,
        ThemeSignal, blend_over, relative_luminance, wcag_contrast_ratio,
    },
};

#[test]
fn graphite_titanium_wcag_contrast_and_decoupled_semantics() {
    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        let theme = Theme::from_config(ThemeConfig {
            market_scheme: scheme,
            reduce_motion: false,
        });
        let p = &theme.palette;
        let eff_panel = blend_over(p.glass_panel, p.canvas);
        let eff_card = blend_over(p.section_card, eff_panel);
        let eff_input = blend_over(p.input_well, eff_panel);
        let eff_control = blend_over(p.control, eff_panel);
        let glass_floating = blend_over(p.glass_floating, p.canvas);
        let glass_modal = blend_over(p.glass_modal, p.canvas);

        assert!(wcag_contrast_ratio(p.text_primary, eff_panel) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, eff_card) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, eff_input) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, eff_control) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, glass_floating) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, glass_modal) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_secondary, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.market_up, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.market_down, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.on_accent, p.accent) >= 7.0);
        assert!(wcag_contrast_ratio(p.accent, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.success, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.danger, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.warning, eff_panel) >= 4.5);

        for (i, group) in p.follow_groups.iter().enumerate() {
            assert!(
                wcag_contrast_ratio(group.foreground, eff_panel) >= 4.5,
                "follow_groups[{i}] contrast below 4.5"
            );
        }
    }

    let intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: false,
    });
    let asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });
    assert_eq!(intl.palette.success, asia.palette.success);
    assert_eq!(intl.palette.danger, asia.palette.danger);
    assert_eq!(intl.palette.market_up, asia.palette.market_down);
    assert_eq!(intl.palette.market_down, asia.palette.market_up);
}

#[test]
fn theme_surface_roles_radii_chrome_and_frosted_palettes() {
    let theme = Theme::dark();
    let p = &theme.palette;
    assert_eq!(p.chart_series.len(), 6);
    assert_eq!(p.sentiment_scale.len(), 5);
    assert_eq!(p.severity_scale.len(), 4);

    assert_eq!(CANVAS_RAW_BLUR_ALPHA, 0.76);
    assert_eq!(p.canvas, Color::hex(0x141418));
    assert_eq!(
        p.canvas_raw_blur,
        Color::rgb8(20, 20, 24).with_opacity(CANVAS_RAW_BLUR_ALPHA)
    );
    assert_eq!(
        theme.resolved_canvas_color(CanvasBackdropMode::Opaque),
        p.canvas
    );
    assert_eq!(
        theme.resolved_canvas_color(CanvasBackdropMode::RawBlur),
        p.canvas_raw_blur
    );
    assert_eq!(
        theme.resolved_canvas_color(CanvasBackdropMode::PreTintedMaterial),
        Color::TRANSPARENT
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::Canvas),
        VisualStyle::default()
    );
    let panel_vis = theme.surface_visual(SurfaceRole::GlassPanel);
    assert_eq!(panel_vis.backdrop_blur.0, 0.0);
    assert_eq!(panel_vis.background, p.glass_panel);
    assert_eq!(panel_vis.corner_radius, CornerRadii::all(theme.radius.base));
    assert_eq!(panel_vis.border.width.0, 1.0);
    assert_eq!(panel_vis.border.color, p.border_glass_rim);
    let chrome_vis = theme.surface_visual(SurfaceRole::ChromeWell);
    assert_eq!(chrome_vis.backdrop_blur.0, 0.0);
    assert_eq!(chrome_vis.background, p.chrome_well);
    assert_eq!(
        chrome_vis.corner_radius,
        CornerRadii::all(theme.radius.base)
    );
    assert_eq!(chrome_vis.border.width.0, 1.0);
    assert_eq!(chrome_vis.border.color, p.border_glass_rim);
    assert_eq!(
        theme
            .surface_visual(SurfaceRole::SectionCard)
            .border
            .width
            .0,
        0.0
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::InputWell).border.width.0,
        0.0
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::Control).border.width.0,
        0.0
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::FlatRow).border.width.0,
        0.0
    );
    assert_eq!(FLOATING_BACKDROP_BLUR_PX, 32.0);
    assert_eq!(MODAL_BACKDROP_BLUR_PX, 36.0);
    let tip = theme.tooltip_style();
    assert_eq!(tip.backdrop_blur.0, FLOATING_BACKDROP_BLUR_PX);
    assert_eq!(tip.border_color, p.border_glass_rim_floating);
    assert_eq!(p.chart_contrast_ink, Color::hex(0x101216));
    assert_eq!(
        theme
            .surface_visual(SurfaceRole::SectionCard)
            .backdrop_blur
            .0,
        0.0
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::Control).backdrop_blur.0,
        0.0
    );

    assert_eq!(theme.radius.none.0, 0.0);
    assert_eq!(theme.radius.base.0, 4.0);
    assert!(theme.radius.pill.0 >= 999.0);

    assert_eq!(ControlSize::Xs.height().0, 24.0);
    assert_eq!(ControlSize::Sm.height().0, 28.0);
    assert_eq!(ControlSize::Md.height().0, 32.0);
    assert_eq!(IconSize::Xs.px().0, 12.0);
    assert_eq!(IconSize::Sm.px().0, 16.0);
    assert_eq!(IconSize::Md.px().0, 20.0);
    assert_eq!(IconSize::Lg.px().0, 24.0);

    assert_eq!(theme.chrome.titlebar.0 % 4.0, 0.0);
    assert_eq!(theme.chrome.row_height.0 % 4.0, 0.0);
}

#[test]
fn text_roles_spec_and_theme_signal_swap() {
    let theme = Theme::dark();
    let roles = [
        (
            TextRole::DisplayKpi,
            20.0,
            600,
            1.2,
            FontFamilyRole::Mono,
            true,
        ),
        (
            TextRole::ModalTitle,
            15.0,
            600,
            1.3,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::SectionTitle,
            13.0,
            600,
            1.3,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::PanelTitle,
            12.0,
            600,
            1.25,
            FontFamilyRole::Sans,
            false,
        ),
        (TextRole::Body, 12.0, 400, 1.4, FontFamilyRole::Sans, false),
        (
            TextRole::ControlLabel,
            12.0,
            500,
            1.25,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::CompactLabel,
            11.0,
            500,
            1.25,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::Numeric,
            12.0,
            400,
            1.25,
            FontFamilyRole::Mono,
            true,
        ),
        (
            TextRole::NumericCompact,
            11.0,
            400,
            1.2,
            FontFamilyRole::Mono,
            true,
        ),
        (TextRole::Meta, 11.0, 400, 1.3, FontFamilyRole::Sans, false),
        (TextRole::Code, 12.0, 400, 1.35, FontFamilyRole::Mono, true),
        (
            TextRole::DisplayStage,
            32.0,
            600,
            1.15,
            FontFamilyRole::Sans,
            true,
        ),
    ];
    for (role, size, weight, lh, family_role, tabular) in roles {
        let spec = theme.text_style(role, theme.palette.text_primary);
        assert_eq!(spec.font_size.0, size, "role {role:?} size");
        assert_eq!(spec.font_weight, weight, "role {role:?} weight");
        assert!(
            (spec.line_height - lh).abs() < 0.05,
            "role {role:?} line_height"
        );
        assert_eq!(spec.family_role, family_role, "role {role:?} family_role");
        assert_eq!(spec.tabular_nums, tabular, "role {role:?} tabular");
    }

    let mut app = App::new();
    let wid = app.create_window(
        "theme-sig",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let mut rt = ReactiveRuntime::new();
    let sig = ThemeSignal::new(&mut rt, ThemeConfig::default());
    assert_eq!(
        sig.get_untracked(&rt).config.market_scheme,
        MarketColorScheme::International
    );
    sig.toggle_market_scheme(&mut rt);
    let w = app.window_mut(wid).expect("win");
    rt.flush(w);
    assert_eq!(
        sig.get_untracked(&rt).config.market_scheme,
        MarketColorScheme::Asia
    );
    let ctx_theme: Arc<Theme> = Theme::dark();
    let ctx = UiContext::new(w, Arc::clone(&ctx_theme));
    assert_eq!(ctx.theme.palette.canvas, ctx_theme.palette.canvas);
}

#[test]
fn kit_formatters_and_color_math_edge_cases() {
    assert_eq!(format_price(98432.5, 2), "98,432.50");
    assert_eq!(format_price(-0.0, 2), "0.00");
    assert_eq!(format_price(f64::NAN, 2), "--");
    assert_eq!(format_price(f64::INFINITY, 2), "--");

    assert_eq!(format_compact_volume(1_500_000_000.0), "1.50B");
    assert_eq!(format_compact_volume(2_340_000.0), "2.34M");
    assert_eq!(format_compact_volume(-0.0), "0.00");
    assert_eq!(format_compact_volume(f64::NAN), "--");
    assert_eq!(format_compact_volume(f64::NEG_INFINITY), "--");

    assert_eq!(format_percent(12.345, 2, false), "12.35%");
    assert_eq!(format_percent(3.5, 2, true), "+3.50%");
    assert_eq!(format_percent(-3.5, 2, true), "-3.50%");
    assert_eq!(format_percent(-0.0, 2, true), "0.00%");
    assert_eq!(format_percent(f64::NAN, 2, false), "--");

    assert_eq!(format_signed_delta(1234.5, 2), "+1,234.50");
    assert_eq!(format_signed_delta(f64::NAN, 2), "--");

    let c = Color::rgba8(120, 180, 240, 200);
    assert_eq!(c.lerp(c, 0.5).to_srgb_u8(), c.to_srgb_u8());
    assert!(relative_luminance(Color::WHITE) > 0.99);
    assert!(relative_luminance(Color::BLACK) < 0.01);

    let r = LogicalRect::new(px(10.0), px(20.0), px(30.0), px(40.0));
    assert_eq!(r.origin, LogicalPoint::new(px(10.0), px(20.0)));
    assert_eq!(r.size, LogicalSize::new(px(30.0), px(40.0)));
    let _ = LogicalEdges::all(px(4.0));
    let _ = CornerRadii::all(px(8.0));
}

fn srgb_encode_channel(lin: f32) -> f32 {
    let c = lin.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_over(fg: Color, bg: Color) -> Color {
    let f = fg.to_srgb_u8();
    let b = bg.to_srgb_u8();
    let a = fg.alpha().clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Color::srgb(
        (f32::from(f[0]) / 255.0) * a + (f32::from(b[0]) / 255.0) * inv,
        (f32::from(f[1]) / 255.0) * a + (f32::from(b[1]) / 255.0) * inv,
        (f32::from(f[2]) / 255.0) * a + (f32::from(b[2]) / 255.0) * inv,
        1.0,
    )
}

fn apca_lc_dark_bg(text: Color, bg: Color) -> f32 {
    let yt = relative_luminance(text);
    let yb = relative_luminance(bg);
    let y_txt = if yt < 0.022 {
        yt + (0.022 - yt).powf(1.414)
    } else {
        yt
    };
    let y_bg = if yb < 0.022 {
        yb + (0.022 - yb).powf(1.414)
    } else {
        yb
    };
    let sapc = (y_bg.powf(0.65) - y_txt.powf(0.62)) * 1.14;
    if sapc.abs() < 0.1 {
        0.0
    } else {
        (sapc + 0.027) * 100.0
    }
}

#[test]
fn glass_native_dual_bound_contrast_and_premul_invariants() {
    let theme = Theme::dark();
    let p = &theme.palette;

    let compressed_white = Color::hex(0x464646);
    let compressed_black = Color::hex(0x161616);
    let raw_blur_white = srgb_over(p.canvas_raw_blur, Color::WHITE);
    let opaque_canvas = p.canvas;

    let backdrops = [
        ("compressed_white", compressed_white, 3.60_f32, 4.20_f32),
        ("compressed_black", compressed_black, 6.50_f32, 7.00_f32),
        ("raw_blur_white", raw_blur_white, 3.20_f32, 3.85_f32),
        ("opaque_canvas", opaque_canvas, 6.50_f32, 7.00_f32),
    ];

    for (name, bg, min_canvas_muted, min_cw_muted) in backdrops {
        let eff_cw = blend_over(p.chrome_well, bg);
        let eff_gp = blend_over(p.glass_panel, bg);
        let eff_iw = blend_over(p.input_well, eff_gp);
        let eff_float = blend_over(p.glass_floating, bg);
        let eff_modal = blend_over(p.glass_modal, bg);

        for (surf_name, surf) in [
            ("glass_panel", eff_gp),
            ("glass_floating", eff_float),
            ("glass_modal", eff_modal),
        ] {
            assert!(
                wcag_contrast_ratio(p.text_primary, surf) >= 10.5,
                "{name}/{surf_name} text_primary WCAG < 10.5"
            );
            assert!(
                apca_lc_dark_bg(p.text_primary, surf).abs() >= 90.0,
                "{name}/{surf_name} text_primary APCA |Lc| < 90"
            );
            assert!(
                wcag_contrast_ratio(p.text_secondary, surf) >= 6.8,
                "{name}/{surf_name} text_secondary WCAG < 6.8"
            );
            assert!(
                apca_lc_dark_bg(p.text_secondary, surf).abs() >= 62.0,
                "{name}/{surf_name} text_secondary APCA |Lc| < 62"
            );
            assert!(
                wcag_contrast_ratio(p.text_muted, surf) >= 4.5,
                "{name}/{surf_name} text_muted WCAG < 4.5"
            );
        }

        for (surf_name, surf) in [("chrome_well", eff_cw), ("input_well", eff_iw)] {
            assert!(
                wcag_contrast_ratio(p.text_primary, surf) >= 9.0,
                "{name}/{surf_name} text_primary WCAG < 9.0"
            );
            assert!(
                apca_lc_dark_bg(p.text_primary, surf).abs() >= 87.0,
                "{name}/{surf_name} text_primary APCA |Lc| < 87"
            );
            assert!(
                wcag_contrast_ratio(p.text_secondary, surf) >= 5.8,
                "{name}/{surf_name} text_secondary WCAG < 5.8"
            );
            assert!(
                apca_lc_dark_bg(p.text_secondary, surf).abs() >= 59.0,
                "{name}/{surf_name} text_secondary APCA |Lc| < 59"
            );
        }

        assert!(
            wcag_contrast_ratio(p.text_primary, bg) >= 7.7,
            "{name}/canvas text_primary WCAG < 7.7"
        );
        assert!(
            apca_lc_dark_bg(p.text_primary, bg).abs() >= 83.0,
            "{name}/canvas text_primary APCA |Lc| < 83"
        );
        assert!(
            wcag_contrast_ratio(p.text_secondary, bg) >= 4.9,
            "{name}/canvas text_secondary WCAG < 4.9"
        );
        assert!(
            apca_lc_dark_bg(p.text_secondary, bg).abs() >= 55.0,
            "{name}/canvas text_secondary APCA |Lc| < 55"
        );
        assert!(
            wcag_contrast_ratio(p.text_muted, bg) >= min_canvas_muted,
            "{name}/canvas text_muted below floor"
        );
        assert!(
            wcag_contrast_ratio(p.text_muted, eff_cw) >= min_cw_muted,
            "{name}/chrome_well text_muted below floor"
        );

        for (badge_name, fg, soft) in [
            ("success", p.success, p.success_soft),
            ("warning", p.warning, p.warning_soft),
            ("danger", p.danger, p.danger_soft),
            ("info", p.info, p.info_soft),
        ] {
            let badge_bg = blend_over(soft, eff_gp);
            assert!(
                wcag_contrast_ratio(fg, eff_gp) >= 5.5,
                "{name}/{badge_name} on glass_panel WCAG < 5.5"
            );
            assert!(
                wcag_contrast_ratio(fg, badge_bg) >= 4.5,
                "{name}/{badge_name} soft badge WCAG < 4.5"
            );
        }
    }

    for (label, c) in [
        ("chrome_well", p.chrome_well),
        ("chrome_well_hover", p.chrome_well_hover),
        ("glass_panel", p.glass_panel),
        ("glass_floating", p.glass_floating),
        ("glass_modal", p.glass_modal),
        ("canvas_raw_blur", p.canvas_raw_blur),
    ] {
        let pm = c.to_premul_linear();
        let a = pm[3];
        for (ch, &lin) in pm.iter().enumerate().take(3) {
            let srgb_val = srgb_encode_channel(lin);
            assert!(
                srgb_val <= a + 1e-4,
                "{label} channel {ch} violates premul-sRGB invariant: {srgb_val} > {a}"
            );
        }
    }

    let raw_pm = p.canvas_raw_blur.to_premul_linear();
    for step in 0..=100u32 {
        let cov = step as f32 / 100.0;
        let inv = 1.0 - cov;
        let a_out = cov + raw_pm[3] * inv;
        for (ch, &lin) in raw_pm.iter().enumerate().take(3) {
            let c_lin = cov + lin * inv;
            let srgb_val = srgb_encode_channel(c_lin);
            assert!(
                srgb_val <= a_out + 1e-4,
                "RawBlur white AA cov={cov} ch={ch} violates sRGB<=A: {srgb_val} > {a_out}"
            );
        }
    }
}
