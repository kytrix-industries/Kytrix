use std::{f32::consts::PI, sync::Arc};

use crate::{
    canvas::{ArcLayer, CanvasLayer, DiscInstance, PolylineLayer},
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::gauge::{
        ArcGauge, ArcGaugeState, DEFAULT_GAUGE_HEIGHT, DEFAULT_GAUGE_WIDTH, GaugeBand,
        MIN_GAUGE_HEIGHT, MIN_GAUGE_WIDTH, band_index_for_value, default_gauge_bands,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, clamp_f32, px},
    style::LayoutStyle,
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{MarketColorScheme, Theme, ThemeConfig},
};

#[test]
fn gauge_bands_ranges_and_edge_cases() {
    let theme = Theme::dark();
    let defaults = default_gauge_bands(&theme);
    assert_eq!(defaults.len(), 5);
    assert_eq!(defaults[0].up_to, 20.0);
    assert_eq!(defaults[4].up_to, 100.0);

    assert_eq!(band_index_for_value(0.0, 0.0, 100.0, &defaults), 0);
    assert_eq!(band_index_for_value(19.9, 0.0, 100.0, &defaults), 0);
    assert_eq!(band_index_for_value(20.0, 0.0, 100.0, &defaults), 1);
    assert_eq!(band_index_for_value(39.9, 0.0, 100.0, &defaults), 1);
    assert_eq!(band_index_for_value(40.0, 0.0, 100.0, &defaults), 2);
    assert_eq!(band_index_for_value(59.9, 0.0, 100.0, &defaults), 2);
    assert_eq!(band_index_for_value(60.0, 0.0, 100.0, &defaults), 3);
    assert_eq!(band_index_for_value(79.9, 0.0, 100.0, &defaults), 3);
    assert_eq!(band_index_for_value(80.0, 0.0, 100.0, &defaults), 4);
    assert_eq!(band_index_for_value(100.0, 0.0, 100.0, &defaults), 4);
    assert_eq!(band_index_for_value(-5.0, 0.0, 100.0, &defaults), 0);
    assert_eq!(band_index_for_value(105.0, 0.0, 100.0, &defaults), 4);
    assert_eq!(band_index_for_value(f32::NAN, 0.0, 100.0, &defaults), 0);
    assert_eq!(
        band_index_for_value(f32::INFINITY, 0.0, 100.0, &defaults),
        0
    );
    assert_eq!(band_index_for_value(50.0, 0.0, 100.0, &[]), 0);

    assert_eq!(band_index_for_value(75.0, 100.0, 0.0, &defaults), 3);
    assert_eq!(band_index_for_value(50.0, f32::NAN, 100.0, &defaults), 2);
    assert_eq!(band_index_for_value(50.0, 50.0, 50.0, &defaults), 4);

    let neg_bands = vec![
        GaugeBand::new(-20.0, theme.palette.danger),
        GaugeBand::new(20.0, theme.palette.warning),
        GaugeBand::new(50.0, theme.palette.success),
    ];
    assert_eq!(band_index_for_value(-40.0, -50.0, 50.0, &neg_bands), 0);
    assert_eq!(band_index_for_value(0.0, -50.0, 50.0, &neg_bands), 1);
    assert_eq!(band_index_for_value(35.0, -50.0, 50.0, &neg_bands), 2);

    let unsorted = vec![
        GaugeBand::new(80.0, theme.palette.danger),
        GaugeBand::new(10.0, theme.palette.warning),
        GaugeBand::new(f32::NAN, theme.palette.success),
    ];
    assert_eq!(band_index_for_value(50.0, 0.0, 100.0, &unsorted), 0);
    assert_eq!(band_index_for_value(90.0, 0.0, 100.0, &unsorted), 2);

    for count in 1..=8 {
        let bands: Vec<GaugeBand> = (1..=count)
            .map(|i| {
                GaugeBand::new(
                    (i as f32) * (100.0 / count as f32),
                    theme.palette.chart_series[(i - 1) % 6],
                )
            })
            .collect();
        assert_eq!(band_index_for_value(0.0, 0.0, 100.0, &bands), 0);
        assert_eq!(band_index_for_value(100.0, 0.0, 100.0, &bands), count - 1);
    }
}

#[test]
fn arc_gauge_lifecycle_ranges_custom_bands_motion_and_sync_theme() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-lifecycle",
            LogicalSize::new(px(400.0), px(280.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let mut theme = Theme::dark();

    let (mut gauge, root, arc_id, needle_id, value_id, label_id) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let handle = ArcGauge::new(35.2, "Moderate")
            .reference_value(Some(52.0))
            .mount(&mut ctx, root);
        let ids = (
            handle.root(),
            handle.arc_node(),
            handle.needle_node(),
            handle.value_node(),
            handle.label_node(),
        );
        (handle, ids.0, ids.1, ids.2, ids.3, ids.4)
    };

    assert_eq!(gauge.width(), px(DEFAULT_GAUGE_WIDTH));
    assert_eq!(gauge.height(), px(DEFAULT_GAUGE_HEIGHT));
    assert_eq!(gauge.state().reference_value, Some(52.0));
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(!gauge.set_value(w, 35.2, "Moderate", &theme));
        assert!(!gauge.set_reference_value(w, Some(52.0), &theme));
        assert!(!gauge.sync_theme(w, &theme));
        assert!(!gauge.resize(w, px(DEFAULT_GAUGE_WIDTH), px(DEFAULT_GAUGE_HEIGHT), &theme));

        let arc_v0 = w.canvas_content(arc_id).expect("arc").version;
        let needle_v0 = w.canvas_content(needle_id).expect("needle").version;
        assert!(gauge.set_value(w, 38.0, "Moderate", &theme));
        assert_eq!(w.canvas_content(arc_id).expect("arc").version, arc_v0);
        assert_eq!(
            w.canvas_content(needle_id).expect("needle").version,
            needle_v0
        );
        assert_eq!(w.text(value_id), Some("38"));

        assert!(gauge.set_value(w, 82.4, "High", &theme));
        assert!(w.canvas_content(arc_id).expect("arc").version > arc_v0);
        assert_eq!(
            w.canvas_content(needle_id).expect("needle").version,
            needle_v0
        );
        assert_eq!(w.text(value_id), Some("82"));
        assert_eq!(w.text(label_id), Some("High"));
    }

    let _ = app.step_window(wid, 16.0).expect("mid anim");
    let mid_rot = app
        .window(wid)
        .expect("w")
        .node_motion(needle_id)
        .rotate_rad;
    let _ = app.step_window(wid, 300.0).expect("end anim");
    let end_rot = app
        .window(wid)
        .expect("w")
        .node_motion(needle_id)
        .rotate_rad;
    assert!(end_rot >= mid_rot);

    {
        let w = app.window_mut(wid).expect("w");
        Arc::make_mut(&mut theme).config.reduce_motion = true;

        assert!(gauge.set_reference_value(w, Some(71.0), &theme));
        assert!(gauge.set_reference_value(w, None, &theme));

        let three_bands = vec![
            GaugeBand::new(33.0, theme.palette.danger),
            GaugeBand::new(66.0, theme.palette.warning),
            GaugeBand::new(100.0, theme.palette.success),
        ];
        assert!(gauge.set_bands(w, three_bands, &theme));
        let arc_layers = w
            .canvas_content(arc_id)
            .expect("arc")
            .layers
            .iter()
            .filter(|l| matches!(l, CanvasLayer::Arc(_)))
            .count();
        assert_eq!(arc_layers, 4);

        assert!(gauge.set_bands(w, Vec::new(), &theme));
        let fallback_layers = w
            .canvas_content(arc_id)
            .expect("arc")
            .layers
            .iter()
            .filter(|l| matches!(l, CanvasLayer::Arc(_)))
            .count();
        assert_eq!(fallback_layers, 6);

        let neg_state = ArcGaugeState::new(-15.0, "Negative")
            .range(-50.0, 50.0)
            .reference_value(Some(10.0));
        assert!(gauge.set_state(w, neg_state, &theme));
        assert_eq!(w.text(value_id), Some("-15"));
        let rot = w.node_motion(needle_id).rotate_rad;
        assert!((rot - PI * 0.35).abs() < 1e-4);

        let frac_state = ArcGaugeState::new(0.42, "Ratio").range(0.0, 1.0);
        assert!(gauge.set_state(w, frac_state, &theme));
        assert_eq!(w.text(value_id), Some("0.42"));

        let small_state = ArcGaugeState::new(-0.01, "Zero").range(-4.0, 4.0);
        assert!(gauge.set_state(w, small_state, &theme));
        assert_eq!(w.text(value_id), Some("0.0"));

        let deg_state = ArcGaugeState::new(50.0, "Flat").range(50.0, 50.0);
        assert!(gauge.set_state(w, deg_state, &theme));
        assert_eq!(w.node_motion(needle_id).rotate_rad, 0.0);

        let mut alt_theme = Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::Asia,
            reduce_motion: true,
        });
        let alt_mut = Arc::make_mut(&mut alt_theme);
        alt_mut.palette.text_primary = Color::hex(0xFFFFFF);
        alt_mut.palette.control = Color::hex(0x2A2D35);
        alt_mut.palette.sentiment_scale[0] = Color::hex(0xFF4444);
        alt_mut.palette.chart_contrast_ink = Color::hex(0x181A20);
        assert!(gauge.sync_theme(w, &alt_theme));
        assert!(!gauge.sync_theme(w, &alt_theme));

        assert!(gauge.resize(w, px(240.0), px(150.0), &alt_theme));
        assert_eq!(gauge.width(), px(240.0));
        assert_eq!(gauge.height(), px(150.0));
        assert!(gauge.resize(
            w,
            px(MIN_GAUGE_WIDTH - 1.0),
            px(MIN_GAUGE_HEIGHT - 1.0),
            &alt_theme
        ));
        assert!(gauge.resize(w, px(-5.0), px(f32::NAN), &alt_theme));
        assert_eq!(gauge.width(), px(0.0));
        assert_eq!(gauge.height(), px(0.0));
        assert!(gauge.resize(w, gauge.width(), gauge.height(), &theme));

        w.remove_node(root);
        assert!(!gauge.set_value(w, 50.0, "Dead", &theme));
        assert!(!gauge.set_reference_value(w, Some(10.0), &theme));
        assert!(!gauge.set_bands(w, Vec::new(), &theme));
        assert!(!gauge.sync_theme(w, &theme));
        assert!(!gauge.resize(w, px(180.0), px(110.0), &theme));
    }
}

#[test]
fn arc_gauge_paint_only_digits_and_hidden_value_text() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-paint",
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });

    let (mut gauge, mut no_val_gauge) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let g1 = ArcGauge::from_state(
            ArcGaugeState::new(52.1, "Neutral")
                .range(0.0, 100.0)
                .bands(default_gauge_bands(&theme)),
        )
        .size(px(180.0), px(120.0))
        .mount(&mut ctx, root);
        let g2 = ArcGauge::new(70.0, "Label Only")
            .size(px(160.0), px(100.0))
            .range(0.0, 100.0)
            .bands(vec![GaugeBand::new(100.0, theme.palette.info)])
            .show_value_text(false)
            .mount(&mut ctx, root);
        (g1, g2)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let ver0 = app
        .window(wid)
        .expect("w")
        .text_content(gauge.value_node())
        .expect("val")
        .version;
    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_value(w, 52.2, "Neutral", &theme));
        assert_eq!(
            w.text_content(gauge.value_node()).expect("val").version,
            ver0
        );
    }
    assert!(!app.step_window(wid, 16.0).expect("sub-int").did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_value(w, 58.0, "Neutral", &theme));
        assert_eq!(w.text(gauge.value_node()), Some("58"));
    }
    assert!(!app.step_window(wid, 16.0).expect("same digits").did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_value(w, 9.0, "Low", &theme));
        assert_eq!(w.text(gauge.value_node()), Some("9"));
        assert!(no_val_gauge.set_value(w, 25.0, "Still Label", &theme));
        assert_eq!(w.text(no_val_gauge.label_node()), Some("Still Label"));
        assert_eq!(w.text(no_val_gauge.value_node()), Some("70"));
    }
    let _ = app.step_window(wid, 16.0).expect("width change");
}

#[test]
fn arc_gauge_zero_overdraw_readback_centering_and_dpr_boundaries() {
    let luma = |px_rgba: [u8; 4]| {
        (0.2126 * f32::from(px_rgba[0])
            + 0.7152 * f32::from(px_rgba[1])
            + 0.0722 * f32::from(px_rgba[2]))
            / 255.0
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-center",
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let gauge = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        ArcGauge::new(10.0, "Extreme Low")
            .size(px(280.0), px(180.0))
            .reference_value(Some(42.0))
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("render");

    {
        let w = app.window(wid).expect("w");
        let root_r = w.node_screen_rect(gauge.root());
        let val_r = w.node_screen_rect(gauge.value_node());
        let lbl_r = w.node_screen_rect(gauge.label_node());
        let readout = w.parent(gauge.value_node()).expect("readout");
        let expected_pad_bottom = clamp_f32(180.0 * 0.14, 6.0, 15.0);
        assert_eq!(
            w.layout_style(readout).expect("rs").taffy.padding,
            LayoutStyle::default()
                .padding(LogicalEdges::new(
                    px(4.0),
                    px(0.0),
                    px(4.0),
                    px(expected_pad_bottom)
                ))
                .taffy
                .padding
        );
        assert!((val_r.center().x.0 - root_r.center().x.0).abs() <= 0.5);
        assert!((lbl_r.center().x.0 - root_r.center().x.0).abs() <= 0.5);

        let val_st = w
            .text_content(gauge.value_node())
            .and_then(|c| c.style_override.as_ref())
            .expect("val style");
        assert_eq!(val_st.align, TextAlign::Center);
        assert_eq!(val_st.wrap, TextWrap::NoWrap);

        let lbl_st = w
            .text_content(gauge.label_node())
            .and_then(|c| c.style_override.as_ref())
            .expect("lbl style");
        assert_eq!(lbl_st.align, TextAlign::Center);
        assert_eq!(lbl_st.wrap, TextWrap::NoWrap);
        assert_eq!(lbl_st.overflow, TextOverflow::Ellipsis);
        assert_eq!(lbl_st.max_lines, Some(1));

        let arc = w.canvas_content(gauge.arc_node()).expect("arc");
        assert!(!arc.layers.iter().any(|l| matches!(l, CanvasLayer::Mesh(_))));
        let arcs: Vec<&ArcLayer> = arc
            .layers
            .iter()
            .filter_map(|l| match l {
                CanvasLayer::Arc(a) => Some(a),
                _ => None,
            })
            .collect();
        assert_eq!(arcs.len(), 6);
        assert!(arcs[0].round_start && arcs[0].round_end);
        assert!(arcs[1].round_start && !arcs[1].round_end);
        assert!(arcs[5].round_end && !arcs[5].round_start);
        assert_eq!(arcs.iter().filter(|a| a.glow.is_some()).count(), 1);
        let arc_discs: Vec<&DiscInstance> = arc
            .layers
            .iter()
            .filter_map(|l| match l {
                CanvasLayer::Discs(ds) => Some(ds.iter()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(arc_discs.len(), 1);

        let needle = w.canvas_content(gauge.needle_node()).expect("needle");
        assert!(
            !needle
                .layers
                .iter()
                .any(|l| matches!(l, CanvasLayer::Mesh(_)))
        );
        assert!(
            needle
                .layers
                .iter()
                .any(|l| matches!(l, CanvasLayer::Polyline(PolylineLayer { .. })))
        );
    }

    let rb = app.readback(wid).expect("readback");
    let root_r = app.window(wid).expect("w").node_screen_rect(gauge.root());
    let g_cx = root_r.origin.x.0 + 140.0;
    let g_cy = root_r.origin.y.0 + 180.0 * 0.85;
    let g_outer_r = clamp_f32(280.0 * 0.43, 24.0, 180.0 * 0.72);
    let g_thick = clamp_f32(g_outer_r * 0.145, 5.5, 10.5);
    let g_mid_r = g_outer_r - g_thick * 0.5;
    let bg_luma = luma(rb.pixel_at(4, 4));
    let pts = [
        (
            (g_cx + g_mid_r * (1.92 * PI).cos()).round() as u32,
            (g_cy + g_mid_r * (1.92 * PI).sin()).round() as u32,
        ),
        (
            (g_cx + (g_mid_r - 2.0) * (1.995 * PI).cos()).round() as u32,
            (g_cy + (g_mid_r - 2.0) * (1.995 * PI).sin()).round() as u32,
        ),
        ((g_cx + g_mid_r + 2.0).round() as u32, g_cy.round() as u32),
    ];
    let lumas: Vec<f32> = pts.iter().map(|&(x, y)| luma(rb.pixel_at(x, y))).collect();
    for &l in &lumas {
        assert!((l - bg_luma).abs() > 10.0 / 255.0);
    }
    for i in 0..lumas.len() {
        for j in (i + 1)..lumas.len() {
            assert!(
                (lumas[i] - lumas[j]).abs() <= 3.0 / 255.0,
                "overdraw luminance delta {:?} > 3/255",
                lumas
            );
        }
    }

    let semi_bands = vec![
        GaugeBand::new(20.0, Color::srgb(0.92, 0.28, 0.28, 0.45)),
        GaugeBand::new(40.0, Color::srgb(0.94, 0.62, 0.24, 0.45)),
        GaugeBand::new(60.0, Color::srgb(0.88, 0.80, 0.30, 0.45)),
        GaugeBand::new(80.0, Color::srgb(0.36, 0.82, 0.56, 0.45)),
        GaugeBand::new(100.0, Color::srgb(0.18, 0.84, 0.64, 0.45)),
    ];
    let wid_semi = app
        .create_window(
            "gauge-semi",
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::new(1.5),
        )
        .expect("win");
    let semi_gauge = {
        let w = app.window_mut(wid_semi).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        ArcGauge::new(50.0, "Semi")
            .size(px(280.0), px(180.0))
            .bands(semi_bands)
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid_semi, 16.0).expect("semi render");
    let rb_semi = app.readback(wid_semi).expect("semi readback");
    let sr = app
        .window(wid_semi)
        .expect("w")
        .node_screen_rect(semi_gauge.root());
    let scx = sr.origin.x.0 + 140.0;
    let scy = sr.origin.y.0 + 180.0 * 0.85;
    let semi_bg = luma(rb_semi.pixel_at(4, 4));
    let semi_lumas: Vec<f32> = [0.003_f32, 0.05, 0.12]
        .into_iter()
        .map(|frac| {
            let a = PI + PI * frac;
            let px_x = ((scx + g_mid_r * a.cos()) * 1.5).round() as u32;
            let px_y = ((scy + g_mid_r * a.sin()) * 1.5).round() as u32;
            luma(rb_semi.pixel_at(px_x, px_y))
        })
        .collect();
    for &l in &semi_lumas {
        assert!((l - semi_bg).abs() > 8.0 / 255.0);
    }
    for i in 0..semi_lumas.len() {
        for j in (i + 1)..semi_lumas.len() {
            assert!(
                (semi_lumas[i] - semi_lumas[j]).abs() <= 4.0 / 255.0,
                "semi-transparent seam delta {:?} > 4/255",
                semi_lumas
            );
        }
    }
}
