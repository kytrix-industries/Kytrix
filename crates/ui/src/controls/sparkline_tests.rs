use std::sync::Arc;

use crate::{
    canvas::{CanvasContent, TessellatedCanvas, build_tessellated_canvas},
    context::{UiContext, WindowBackdropRoot},
    controls::sparkline::{
        Sparkline, SparklineData, SparklineStyle, build_sparkline_canvas,
        build_sparkline_canvas_into,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn sparkline_full_features_stay_micro_batchable_and_handle_edge_cases() {
    let theme = Theme::dark();
    let vals: Vec<f64> = (0..64)
        .map(|i| 100.0 + (i as f64 * 0.25).sin() * 5.0)
        .collect();
    let full_style = SparklineStyle {
        stroke_color: theme.palette.market_up,
        stroke_width: 1.35,
        area_top_alpha: 0.16,
        baseline_color: Some(theme.palette.text_dim.with_opacity(0.45)),
        show_end_dot: true,
        marker_color: Some(theme.palette.accent),
    };
    let full_canvas = build_sparkline_canvas(
        96.0,
        24.0,
        SparklineData::new(&vals)
            .reference(Some(100.0))
            .marker_fraction(Some(0.42)),
        full_style,
    );
    let mut tess = TessellatedCanvas::default();
    build_tessellated_canvas(
        &mut tess,
        &full_canvas,
        LogicalPoint::ZERO,
        ScaleFactor::ONE,
    );
    assert!(
        tess.is_micro_batchable(),
        "sparkline verts={} indices={}",
        tess.vertices.len(),
        tess.indices.len()
    );

    assert!(
        build_sparkline_canvas(0.0, 24.0, SparklineData::new(&vals), full_style)
            .layers
            .is_empty()
    );
    assert!(
        build_sparkline_canvas(
            64.0,
            24.0,
            SparklineData::new(&[f64::NAN, 10.0]),
            full_style
        )
        .layers
        .is_empty()
    );
    let flat = build_sparkline_canvas(
        64.0,
        24.0,
        SparklineData::new(&[42.0, 42.0, 42.0]).marker_fraction(Some(0.0)),
        full_style,
    );
    assert!(!flat.layers.is_empty());
    let end_marker = build_sparkline_canvas(
        64.0,
        24.0,
        SparklineData::new(&[1.0, 2.0, 3.0]).marker_fraction(Some(1.0)),
        full_style,
    );
    assert!(!end_marker.layers.is_empty());

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "sparkline-test",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let mut handle = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        Sparkline::new(px(80.0), px(22.0), theme.palette.market_up)
            .style(full_style)
            .mount(&mut ctx, root, SparklineData::new(&vals))
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        handle.update(
            w,
            SparklineData::new(&[10.0, 12.0, 11.0, 15.0]),
            SparklineStyle::line(theme.palette.market_down),
        );
        assert!(handle.set_size(w, px(96.0), px(24.0), SparklineData::new(&vals), full_style));
        assert!(!handle.set_size(w, px(96.0), px(24.0), SparklineData::new(&vals), full_style));
        assert!(handle.set_size(
            w,
            px(f32::NAN),
            px(f32::NAN),
            SparklineData::new(&vals),
            full_style
        ));
        handle.clear(w);
        assert!(
            w.canvas_content(handle.node())
                .expect("c")
                .layers
                .is_empty()
        );

        w.remove_node(handle.node());
        handle.update(w, SparklineData::new(&vals), full_style);
        assert!(!handle.set_size(w, px(60.0), px(20.0), SparklineData::new(&vals), full_style));
        handle.clear(w);
    }

    let mut reused = CanvasContent::new();
    build_sparkline_canvas_into(
        96.0,
        24.0,
        SparklineData::new(&vals)
            .reference(Some(100.0))
            .marker_fraction(Some(0.42)),
        full_style,
        &mut reused,
    );
    let v1 = reused.version;
    assert_eq!(reused.layers.len(), 4);
    build_sparkline_canvas_into(
        96.0,
        24.0,
        SparklineData::new(&vals[..10])
            .reference(Some(101.0))
            .marker_fraction(Some(0.8)),
        full_style,
        &mut reused,
    );
    assert!(reused.version > v1);
    assert_eq!(reused.layers.len(), 4);
}

#[test]
fn sparkline_fill_width_and_paint_only_resize() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "spark-fill",
            LogicalSize::new(px(300.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let vals = [10.0, 12.0, 11.5, 13.0, 14.5];
    let mut handle = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        Sparkline::new(px(80.0), px(24.0), theme.palette.market_up)
            .fill_width(true)
            .mount(&mut ctx, root, SparklineData::new(&vals))
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let style = SparklineStyle::line(theme.palette.market_up);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(!handle.set_width_paint_only(w, px(80.0), SparklineData::new(&vals), style));
        assert!(handle.set_width_paint_only(w, px(140.0), SparklineData::new(&vals), style));
        assert!(handle.set_width_paint_only(w, px(f32::NAN), SparklineData::new(&vals), style));
        w.remove_node(handle.node());
        assert!(!handle.set_width_paint_only(w, px(120.0), SparklineData::new(&vals), style));
    }
}
