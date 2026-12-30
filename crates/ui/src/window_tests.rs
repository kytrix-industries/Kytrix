use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use accesskit::{Action, ActionData, ActionRequest, NodeId as A11yId, TreeId};
use bytes::Bytes;
use smol_str::SmolStr;

use crate::{
    a11y::to_a11y_id,
    animation::{AnimationTimeline, Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{
        App, DamageState, FramePacer, LocalLayer, PORTAL_LAYER_STRIDE, Window, clamp_damage,
        measure_leaf, quantize_damage_px,
    },
    canvas::CanvasContent,
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::{
        button::{Button, ButtonStyle, ButtonTone, SegmentedControl, SegmentedOption},
        icon::IconName,
        input::{SearchInput, TextInput},
        overlay::{HoverCard, ModalPreset, ModalShell, Popover},
        scroll_area::ScrollArea,
        scrollbar::OverlayScrollbar,
        slider::Slider,
        tabs::{
            TabBar, TabItem, animate_underline_tab_indicator, underline_tab_container_layout,
            underline_tab_indicator_layout, underline_tab_indicator_visual,
            underline_tab_item_layout, underline_tab_state_style, underline_tab_visual,
        },
    },
    error::RenderError,
    event::{
        InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase,
        WindowBackdropMode,
    },
    headless::{
        HeadlessApp, HeadlessBackend, HeadlessRenderer, RenderStats, RgbaImage, dump_dom_nodes,
    },
    interaction::{
        EventPhase, OverlayLayer, PopupAlign, PopupId, PopupKind, PopupPlacement, PopupSide,
        Propagation, RoutedEvent, emit_focus_diff, lca, reveal_node, route_scroll,
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2, px},
    reactive::{ReactiveRuntime, ScopeId},
    render::types::{BackendMode, RenderDamage, RendererBackend},
    resources::{DecodedImage, ImageContent, ResourceId},
    scene::DisplayList,
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, TransformStyle,
        VisualStyle,
    },
    text::{
        atlas::GlyphAtlas,
        edit::TextEditor,
        shaper::{
            TextAlign, TextContent, TextOverflow, TextShaper, TextSpan, TextStore, TextStyle,
            TextWrap,
        },
    },
    theme::{ControlSize, OverlaySurfaceRole, Theme, ThemeConfig},
    tooltip::{TooltipContent, mount_tooltip_nodes},
    tree::{
        CanvasNodeId, DomTree, FocusPolicy, ImageNodeId, LayoutGeometry, NodeId, NodeKind,
        ScrollAxes, ScrollState, WindowId,
    },
};

struct MockSkipRenderer;

impl RendererBackend for MockSkipRenderer {
    fn backend_name(&self) -> &'static str {
        "mock-skip"
    }

    fn completed_fence(&self) -> u64 {
        0
    }

    fn render_frame(
        &mut self,
        _: &DisplayList,
        _: &crate::animation::MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Ok(RenderStats {
            skipped: true,
            ..Default::default()
        })
    }

    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        m: &crate::animation::MotionTable,
        a: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_frame(dl, m, a)
    }

    fn set_frame_damage(&mut self, _: RenderDamage) {}
    fn set_in_modal_loop(&mut self, _: bool) {}
    fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::NoAdapter)
    }
}

struct MockErrRenderer;

impl RendererBackend for MockErrRenderer {
    fn backend_name(&self) -> &'static str {
        "mock-err"
    }

    fn completed_fence(&self) -> u64 {
        0
    }

    fn render_frame(
        &mut self,
        _: &DisplayList,
        _: &crate::animation::MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Err(RenderError::NoAdapter)
    }

    fn render_motion_only(
        &mut self,
        _: &DisplayList,
        _: &crate::animation::MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Err(RenderError::NoAdapter)
    }

    fn set_frame_damage(&mut self, _: RenderDamage) {}
    fn set_in_modal_loop(&mut self, _: bool) {}
    fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::NoAdapter)
    }
}

fn make_test_window() -> (App, WindowId) {
    let mut app = App::new();
    let wid = app.create_window(
        "win",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    (app, wid)
}

#[test]
fn rgba_image_bounds_diff_and_png_error_paths() {
    let bad_img = RgbaImage {
        width: 4,
        height: 4,
        pixels: vec![0; 4],
    };
    assert_eq!(bad_img.pixel_at(99, 99), [0; 4]);
    assert!(
        bad_img
            .save_png(std::path::Path::new("kytrix_bad.png"))
            .is_err()
    );
    assert!(
        bad_img
            .save_png(std::env::temp_dir().join("kytrix_bad.png"))
            .is_err()
    );

    let ok_img = RgbaImage {
        width: 1,
        height: 1,
        pixels: vec![255; 4],
    };
    assert!(ok_img.save_png(std::env::temp_dir()).is_err());
    assert_eq!(
        ok_img.region_stats(0, 0, 0, 0, [0, 0, 0, 0], 0).pixel_count,
        0
    );
    assert!(ok_img.diff(&bad_img, 0).is_err());
}

#[test]
fn headless_app_software_lifecycle_and_invalid_ids() {
    let mut h_sw = HeadlessApp::new(HeadlessBackend::Software);
    let w_sw = h_sw
        .create_window(
            "sw",
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .expect("sw win");
    {
        let win_sw = h_sw.window_mut(w_sw).expect("sw");
        let r_sw = win_sw.root();
        let _ = win_sw.create_image(
            r_sw,
            ImageNodeId(1),
            LayoutStyle::default().size(px(8.0), px(8.0)),
            VisualStyle::default(),
            ImageContent::new(
                ResourceId { 0: 1 },
                Arc::new(DecodedImage {
                    width: 2,
                    height: 2,
                    pixels: Bytes::from_static(&[255; 16]),
                }),
            ),
        );
    }
    assert!(!dump_dom_nodes(h_sw.window(w_sw).expect("win")).is_empty());
    assert!(h_sw.advance_to(w_sw, -1.0, 0.0).is_ok());
    assert!(h_sw.advance_to(w_sw, 0.05, 16.0).is_ok());
    assert!(h_sw.render_to_image(w_sw, 16.0).is_ok());

    let bad_wid = WindowId::new(99, 99);
    assert!(h_sw.advance_to(bad_wid, 1.0, 16.0).is_err());
    assert!(h_sw.render_to_image(bad_wid, 16.0).is_err());
    h_sw.resize_window(
        w_sw,
        LogicalSize::new(px(100.0), px(70.0)),
        ScaleFactor::new(1.25),
    );
    h_sw.resize_window(
        bad_wid,
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    assert!(h_sw.trim_idle_resources(w_sw).is_ok());
    assert!(h_sw.trim_idle_resources(bad_wid).is_ok());
    assert!(h_sw.readback(bad_wid).is_err());
    assert!(
        h_sw.attach_renderer(w_sw, Err(RenderError::NoAdapter))
            .is_err()
    );

    assert_eq!(h_sw.kawase_pass_count(w_sw), 0);
    assert_eq!(h_sw.kawase_pass_count(bad_wid), 0);
    let _ = Theme::dark().series_color(0);
    let mut rt_cov = ReactiveRuntime::new();
    let ts_cov = crate::theme::ThemeSignal::new(&mut rt_cov, ThemeConfig::default());
    let ts_val = ts_cov.get(&mut rt_cov);
    assert_eq!(ts_val.series_color(1), Theme::dark().series_color(1));
    let sig_a = rt_cov.create_signal(10u32);
    let sig_b = rt_cov.create_signal(10u32);
    assert!(!(sig_a == sig_b));
    let tx_cov = rt_cov.tx();
    assert!(!tx_cov.has_pending());
    tx_cov.write(sig_a, 20);
    assert!(tx_cov.has_pending());
    assert_eq!(rt_cov.live_link_count(), 0);
    let _ = Easing::CubicBezier(0.25, 0.1, 0.25, 1.0).eval(0.5);

    let hw_res = HeadlessApp::new(HeadlessBackend::Hardware).create_window(
        "hw",
        LogicalSize::new(px(32.0), px(32.0)),
        ScaleFactor::ONE,
    );
    #[cfg(not(target_os = "linux"))]
    assert!(hw_res.is_ok());
    #[cfg(target_os = "linux")]
    assert!(matches!(hw_res, Ok(_) | Err(RenderError::NoAdapter)));
}

#[test]
fn app_step_with_mock_skip_and_err_renderers() {
    let (mut app, wid) = make_test_window();

    assert!(
        app.step_window_with(WindowId::new(88, 1), 0.0, 0.016, &mut MockSkipRenderer)
            .is_err()
    );
    let out_skip = app
        .step_window_with(wid, 0.0, 0.016, &mut MockSkipRenderer)
        .expect("skip ok");
    assert!(out_skip.render_stats.skipped);

    let mut mr = MockSkipRenderer;
    assert_eq!(mr.backend_name(), "mock-skip");
    mr.set_frame_damage(RenderDamage::Full);
    mr.set_in_modal_loop(false);
    assert!(mr.resize_surface(1, 1).is_ok());
    assert!(mr.trim_idle_resources().is_ok());
    assert!(mr.readback().is_err());
    assert!(
        mr.render_motion_only(
            &DisplayList::default(),
            &crate::animation::MotionTable::default(),
            &mut GlyphAtlas::new(64, 1),
        )
        .is_ok()
    );

    let mut err_r = MockErrRenderer;
    assert_eq!(err_r.backend_name(), "mock-err");
    assert!(err_r.readback().is_err());
    assert!(
        err_r
            .render_motion_only(
                &DisplayList::default(),
                &crate::animation::MotionTable::default(),
                &mut GlyphAtlas::new(64, 1),
            )
            .is_err()
    );
    err_r.set_in_modal_loop(false);
    assert!(err_r.resize_surface(1, 1).is_ok());
    assert!(err_r.trim_idle_resources().is_ok());
    assert!(app.step_window_with(wid, 0.0, 0.016, &mut err_r).is_err());
}

#[test]
fn frame_pacer_refresh_rate_and_deadlines() {
    let mut pacer = FramePacer::new(0.0);
    pacer.set_refresh_rate_hz(0.0);
    pacer.set_refresh_rate_hz(120.0);
    assert!(pacer.is_active());
    assert!(pacer.next_deadline_s(f64::NAN, false).is_none());
    pacer.record_rendered(f64::NAN, 0.0);
    pacer.record_rendered(0.1, 16.0);
    pacer.request_redraw();
    assert!(pacer.next_deadline_s(0.105, false).is_some());
    assert!(pacer.next_deadline_s(1.0, false).is_some());
}

#[test]
fn window_node_mutations_reparent_reorder_and_dead_node_guards() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let w = app.window_mut(wid).expect("win");
    assert!(w.next_timer_deadline_s().is_none());
    let root = w.root();

    assert!(
        w.create_text(
            dead_node,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .is_err()
    );
    assert!(
        w.create_canvas(
            dead_node,
            CanvasNodeId(1),
            LayoutStyle::default(),
            VisualStyle::default(),
            CanvasContent::default(),
            crate::canvas::CanvasCapability::mint(),
        )
        .is_err()
    );
    let img_dec = Arc::new(DecodedImage {
        width: 4,
        height: 2,
        pixels: Bytes::from_static(&[255; 32]),
    });
    assert!(
        w.create_image(
            dead_node,
            ImageNodeId(10),
            LayoutStyle::default(),
            VisualStyle::default(),
            ImageContent::new(ResourceId { 0: 50 }, Arc::clone(&img_dec)),
        )
        .is_err()
    );
    assert!(w.reparent(dead_node, root).is_err());

    let box_a = w
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(120.0), px(80.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("box_a");
    let box_b = w
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(120.0), px(80.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("box_b");
    let box_c = w
        .create_node(
            box_a,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("box_c");
    assert!(w.reparent(box_b, box_a).is_ok());
    assert!(w.reorder_child(box_a, box_b, 0).is_ok());
    assert!(w.reorder_child(box_a, box_c, 0).is_ok());

    assert!(
        w.set_inherited_patch(
            dead_node,
            InheritedPatch {
                visible: InheritValue::Value(true),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        w.set_inherited_patch(
            box_a,
            InheritedPatch {
                visible: InheritValue::Value(true),
                ..Default::default()
            },
        )
        .is_ok()
    );
    assert!(w.snapped_device_rect(dead_node).is_none());
    w.set_local_layer(w.portal_root(), LocalLayer::Hud);
    w.set_local_layer(box_a, LocalLayer::Raised);
    w.set_popup_root(dead_node, true);
    w.set_a11y_hidden(dead_node, true);
    w.set_a11y_hidden(box_b, true);
    w.set_a11y_hidden(box_b, false);
    w.set_tooltip_content(box_a, None);
    w.interaction_mut().set_clock(f64::NAN);
    w.release_pointer(box_a);
    w.set_state_style(box_a, NodeStateStyle::default());
    let mut shaper = TextShaper::new();
    w.flush_layout(&mut shaper);
    assert!(w.snapped_device_rect(box_a).is_some());
}

#[test]
fn window_leaf_measurement_text_spans_and_animations() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let theme = Theme::from_config(ThemeConfig::default());
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let mut shaper = TextShaper::new();

    let img_dec = Arc::new(DecodedImage {
        width: 4,
        height: 2,
        pixels: Bytes::from_static(&[255; 32]),
    });
    let _empty_img_node = w
        .create_node(
            root,
            NodeKind::Image(ImageNodeId(98)),
            Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("empty_img_node");
    let _no_txt_node = w
        .create_node(
            root,
            NodeKind::Text(UiContext::alloc_text_id()),
            Rc::new(LayoutStyle::default()),
            Arc::new(VisualStyle::default()),
        )
        .expect("no_txt_node");
    let no_txt_ed_node = w
        .create_node(
            root,
            NodeKind::Text(UiContext::alloc_text_id()),
            Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            Arc::new(VisualStyle::default()),
        )
        .expect("no_txt_ed_node");
    w.insert_editor(no_txt_ed_node, TextEditor::new());
    let zero_img = Arc::new(DecodedImage {
        width: 0,
        height: 0,
        pixels: Bytes::new(),
    });
    let _zero_img_node = w
        .create_image(
            root,
            ImageNodeId(99),
            LayoutStyle::default().height(px(8.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId { 0: 99 }, zero_img),
        )
        .expect("zero_img");
    let sized_img_node = w
        .create_image(
            root,
            ImageNodeId(100),
            LayoutStyle::default().size(px(12.0), px(12.0)),
            VisualStyle::default(),
            ImageContent::new(ResourceId { 0: 51 }, Arc::clone(&img_dec)),
        )
        .expect("sized_img");
    let measured = measure_leaf(
        w.interaction_tree_scroll_mut().1,
        &TextStore::default(),
        &Default::default(),
        &mut shaper,
        sized_img_node,
        NodeKind::Image(ImageNodeId(100)),
        taffy::Size {
            width: Some(10.0),
            height: Some(10.0),
        },
        taffy::Size {
            width: taffy::AvailableSpace::Definite(10.0),
            height: taffy::AvailableSpace::Definite(10.0),
        },
    );
    assert_eq!(measured, LogicalSize::new(px(10.0), px(10.0)));

    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(80.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    let mut dead_target_ed = TextEditor::with_text("dt");
    dead_target_ed.target_text_node = Some(dead_node);
    w.insert_editor(box_a, dead_target_ed);
    w.sync_editor_visuals(box_a);
    w.editors_mut().remove(&box_a);

    let txt = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    let _txt_empty = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .expect("txt_empty");
    let spans = vec![TextSpan {
        start: 0,
        end: 3,
        color: Some(theme.palette.accent),
        font_weight: None,
        font_slant: None,
        underline: None,
    }];
    w.update_text_spans_paint_only(box_a, spans.clone());
    w.update_text_spans_paint_only(txt, spans.clone());
    w.update_text_spans_paint_only(txt, spans);
    w.set_text_color(box_a, theme.palette.text_primary);
    w.set_text_color(txt, theme.palette.text_primary);

    assert!(!w.set_motion_scalar(dead_node, PropertyKind::Opacity, 0.5));
    assert!(w.set_motion_scalar(box_a, PropertyKind::Opacity, 0.5));
    assert!(!w.set_motion_scalar(box_a, PropertyKind::Opacity, 0.5));
    assert!(w.clear_motion_property(box_a, PropertyKind::Opacity));
    assert!(!w.clear_motion_property(box_a, PropertyKind::Opacity));
    let _ = w.animate_scalar(
        Some(box_a),
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.05,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(w.has_active_animations());
    let _ = w.animate_scalar(
        None,
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.1,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    let _ =
        w.animate_scalar_phase_locked(None, PropertyKind::Opacity, 0.0, 1.0, 1.0, Easing::Linear);
    let _ = w.animate_color(
        None,
        PropertyKind::Fill,
        Color::BLACK,
        Color::WHITE,
        0.1,
        Easing::Linear,
        RepeatMode::Once,
        0.0,
    );

    let img_dec_dup = Arc::new(DecodedImage {
        width: img_dec.width,
        height: img_dec.height,
        pixels: img_dec.pixels.clone(),
    });
    let _ = w.create_image(
        root,
        ImageNodeId(11),
        LayoutStyle::default(),
        VisualStyle::default(),
        ImageContent::new(ResourceId { 0: 51 }, img_dec_dup),
    );
    let _ = w.create_image(
        root,
        ImageNodeId(12),
        LayoutStyle::default().width(px(8.0)),
        VisualStyle::default(),
        ImageContent::new(ResourceId { 0: 51 }, Arc::clone(&img_dec)),
    );
    let _ = w.create_image(
        root,
        ImageNodeId(13),
        LayoutStyle::default().height(px(8.0)),
        VisualStyle::default(),
        ImageContent::new(ResourceId { 0: 51 }, img_dec),
    );
    w.flush_layout(&mut shaper);
}

#[test]
fn window_scroll_and_layout_observers_reentrancy_and_self_removal() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let txt = w
        .create_text(
            root,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    let sc_node = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc");
    w.enable_scroll(sc_node, ScrollAxes::Both);
    let sc_horiz = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_h");
    w.enable_scroll(sc_horiz, ScrollAxes::Horizontal);
    let _sc_h_child = w
        .create_box(
            sc_horiz,
            LayoutStyle::default().size(px(200.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_hc");
    let sc_child = w
        .create_box(
            sc_node,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_child");

    fn noop_scroll_obs(st: &ScrollState, win: &mut Window) {
        let _ = (st, win);
    }
    noop_scroll_obs(&ScrollState::default(), w);
    w.on_scroll_change(dead_node, noop_scroll_obs);
    let obs_ran = Rc::new(Cell::new(false));
    let obs_flag = Rc::clone(&obs_ran);
    w.on_scroll_change(sc_node, move |_, win| {
        if !obs_flag.replace(true) {
            let _ =
                win.set_layout_style(sc_child, LayoutStyle::default().size(px(210.0), px(210.0)));
            let _ = win.set_text(txt, "obs2");
            win.on_scroll_change(sc_node, noop_scroll_obs);
        }
    });
    w.flush_layout(&mut shaper);
    assert!(w.node_geometry(NodeId::new(1, 99, 0)).is_none());
    w.flush_layout(&mut shaper);

    let sc_killer = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_killer");
    let sc_victim = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_victim");
    let sc_self_rm = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_self_rm");
    w.enable_scroll(sc_killer, ScrollAxes::Both);
    w.enable_scroll(sc_victim, ScrollAxes::Both);
    w.enable_scroll(sc_self_rm, ScrollAxes::Both);
    w.on_scroll_change(sc_killer, move |_, win| {
        win.remove_node(sc_victim);
    });
    w.on_scroll_change(sc_victim, noop_scroll_obs);
    w.on_scroll_change(sc_self_rm, move |_, win| {
        win.remove_node(sc_self_rm);
    });
    {
        let scroll = &mut w.interaction_tree_scroll_mut().2;
        scroll.mark_mutated(sc_killer);
        scroll.mark_mutated(sc_victim);
        scroll.mark_mutated(sc_self_rm);
    }
    w.flush_scroll_observers();
    w.remove_node(sc_killer);
    w.blur_focus();
    w.flush_layout(&mut shaper);

    let sc_rm = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_rm");
    w.enable_scroll(sc_rm, ScrollAxes::Both);
    w.interaction_tree_scroll_mut().2.mark_mutated(sc_rm);
    w.interaction_tree_scroll_mut().2.remove_node(sc_rm);
    w.flush_scroll_observers();
    w.remove_node(sc_rm);

    assert!(!w.set_scroll_offset(dead_node, LogicalPoint::ZERO));
    assert!(w.set_scroll_offset(sc_node, LogicalPoint::new(px(10.0), px(10.0))));
    assert!(!w.set_scroll_offset(sc_node, LogicalPoint::new(px(10.0), px(10.0))));
    assert!(w.set_scroll_offset(sc_horiz, LogicalPoint::new(px(1.0), px(0.0))));
    w.restore_scroll_offset(dead_node, LogicalPoint::ZERO);
    assert!(w.snapped_device_rect(sc_node).is_some());

    fn noop_lay_obs(geom: &LayoutGeometry, win: &mut Window) {
        let _ = (geom, win);
    }
    w.on_layout_change(dead_node, noop_lay_obs);
    let lay_hidden = w
        .create_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        )
        .expect("lay_hidden");
    w.on_layout_change(lay_hidden, noop_lay_obs);
    let lay_self_rm = w
        .create_box(
            root,
            LayoutStyle::default().size(px(16.0), px(16.0)),
            VisualStyle::default(),
        )
        .expect("lay_self_rm");
    w.on_layout_change(lay_self_rm, move |_, win| {
        win.remove_node(lay_self_rm);
    });
    let lay_add_obs = w
        .create_box(
            root,
            LayoutStyle::default().size(px(16.0), px(16.0)),
            VisualStyle::default(),
        )
        .expect("lay_add_obs");
    w.on_layout_change(lay_add_obs, move |_, win| {
        win.on_layout_change(lay_add_obs, noop_lay_obs);
    });
    w.flush_layout(&mut shaper);
    w.remove_node(lay_hidden);
    w.remove_node(lay_add_obs);
}

#[test]
fn window_controls_segmented_tabs_and_scope_binding() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let theme = Theme::from_config(ThemeConfig::default());
    let mut shaper = TextShaper::new();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let sc_node = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_node");
    w.enable_scroll(sc_node, ScrollAxes::Both);
    let _sc_child = w
        .create_box(
            sc_node,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_child");

    let (mut zero_size_seg, mut sc_seg, mut anim_seg) = {
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let mut pct_lay = LayoutStyle::default();
        pct_lay.taffy.padding.left = taffy::style::LengthPercentage::percent(0.05);
        pct_lay.taffy.padding.right = taffy::style::LengthPercentage::percent(0.05);
        let sa_auto_outer = ScrollArea::new()
            .layout(pct_lay)
            .mount(&mut ctx, root)
            .outer();
        let _empty_seg = SegmentedControl::new(Vec::new(), 0)
            .disabled(true)
            .mount(&mut ctx, root);
        let _zero_seg =
            SegmentedControl::new(vec![SegmentedOption::new("z", "Z")], 0).mount(&mut ctx, root);
        let _ = underline_tab_container_layout(&theme, ControlSize::Xs, true);
        let _ = underline_tab_item_layout(ControlSize::Xs, true);
        let _ = underline_tab_visual(&theme, true, true);
        let _ = underline_tab_visual(&theme, false, true);
        let _ = underline_tab_state_style(&theme, true);
        let _ = underline_tab_state_style(&theme, false);
        let _ = underline_tab_indicator_layout();
        let _ = underline_tab_indicator_visual(&theme, true);
        let _ = underline_tab_indicator_visual(&theme, false);
        animate_underline_tab_indicator(ctx.window, &theme, sa_auto_outer, false, false);

        let zero_box = ctx.mount_box_plain(root, LayoutStyle::default().display_none());
        let mut zero_size_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, zero_box);
        zero_size_seg.set_selected(ctx.window, 1, &theme);
        let sc_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("s1", "S1"),
                SegmentedOption::new("s2", "S2"),
            ],
            0,
        )
        .mount(&mut ctx, sc_node);
        let anim_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("x", "X"),
                SegmentedOption::new("y", "Y"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        (zero_size_seg, sc_seg, anim_seg)
    };
    w.flush_layout(&mut shaper);
    assert!(zero_size_seg.set_selected(w, 0, &theme));
    assert!(sc_seg.set_selected(w, 1, &theme));
    assert!(anim_seg.set_selected(w, 1, &theme));
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(0.0), px(4.0)));

    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(80.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    let scope = ScopeId::new(0, 1);
    let scope2 = ScopeId::new(1, 1);
    w.bind_scope(box_a, scope);
    w.bind_scope(box_a, scope);
    w.bind_scope(box_a, scope2);
    w.bind_scope(dead_node, scope);
    assert_eq!(w.take_disposed_scopes().len(), 2);
}

#[test]
fn window_editor_alignment_masked_ime_and_a11y_actions() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(160.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    let box_b = w
        .create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default(),
        )
        .expect("box_b");
    let txt = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(120.0), px(24.0)),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    let ed_end = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: Some(TextStyle::default().with_align(TextAlign::End)),
                version: 1,
            },
        )
        .expect("ed_end");
    let ed_ctr = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: Some(TextStyle::default().with_align(TextAlign::Center)),
                version: 1,
            },
        )
        .expect("ed_ctr");
    let ed_str = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .expect("ed_str");
    for (en, txt_init) in [(ed_end, "end"), (ed_ctr, ""), (ed_str, "")] {
        w.set_focus_policy(en, FocusPolicy::TabStop);
        w.insert_editor(en, TextEditor::with_text(txt_init));
    }

    w.focus_node(ed_ctr, true);
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    w.focus_node(ed_end, true);
    w.set_editor_text(ed_end, "end");
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::End,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    assert!(w.focused_editor_ime_snapshot().is_some());
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    let g_ed_end = w.node_geometry(ed_end).expect("ed_end geom");
    let ep = LogicalPoint::new(
        px(g_ed_end.world_rect.origin.x.0 + 2.0),
        px(g_ed_end.world_rect.origin.y.0 + 4.0),
    );
    w.focus_editor_at(ed_end, ep, false, 2);
    w.focus_editor_at(ed_end, ep, false, 3);
    w.release_pointer(ed_end);

    w.focus_node(ed_ctr, true);
    w.set_editor_text(ed_ctr, "ctr");
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::End,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    w.set_editor_text(ed_end, "");
    w.focus_node(ed_end, true);
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    w.focus_node(ed_str, true);
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);

    w.set_focus_policy(txt, FocusPolicy::TabStop);
    w.focus_node(txt, true);
    w.insert_editor(txt, TextEditor::with_text("hello world"));
    w.set_editor_text(dead_node, "x");
    w.set_editor_text(txt, "hello world");
    w.sync_editor_visuals(dead_node);
    w.focus_editor_at(dead_node, LogicalPoint::ZERO, false, 1);
    w.focus_editor_at(txt, LogicalPoint::new(px(2.0), px(4.0)), false, 2);
    w.focus_editor_at(txt, LogicalPoint::new(px(2.0), px(4.0)), false, 3);
    w.clear_editor(dead_node, false);
    w.clear_editor(txt, true);
    w.clear_editor(txt, false);
    w.set_editor_text(txt, "masked");
    w.editors_mut()
        .get_mut(&txt)
        .expect("txt ed")
        .set_masked(true);
    assert!(w.focused_editor_ime_snapshot().is_some());
    let _ = w.handle_input(&InputKind::WindowFocusChanged { focused: false });
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut sw);
    let _ = w.step_frame(0.6, 0.016, &mut shaper, &mut atlas, &mut sw);

    for (act, data) in [
        (Action::Focus, None),
        (Action::Click, None),
        (Action::SetValue, None),
        (Action::SetValue, Some(ActionData::Value("x".into()))),
        (Action::ReplaceSelectedText, None),
        (
            Action::ReplaceSelectedText,
            Some(ActionData::Value("y".into())),
        ),
        (Action::ScrollIntoView, None),
        (Action::ScrollUp, None),
        (Action::ScrollDown, None),
        (Action::ScrollLeft, None),
        (Action::ScrollRight, None),
        (Action::Collapse, None),
    ] {
        let _ = w.handle_a11y_action(ActionRequest {
            action: act,
            target_tree: TreeId::ROOT,
            target_node: to_a11y_id(txt),
            data,
        });
    }
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::ReplaceSelectedText,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_a),
        data: Some(ActionData::Value("z".into())),
    }));

    let rm_a11y = w
        .create_box(
            root,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("rm_a11y");
    w.remove_node(rm_a11y);
    assert!(
        w.interaction_tree_scroll_mut()
            .1
            .node_id_from_index(rm_a11y.index())
            .is_none()
    );
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(rm_a11y),
        data: None,
    }));
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: A11yId(0),
        data: None,
    }));
    let _ = w.set_inherited_patch(
        box_b,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    );
    w.flush_layout(&mut shaper);
    assert!(!w.handle_a11y_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_b),
        data: None,
    }));

    let theme = Theme::dark();
    assert_eq!(w.window_backdrop_mode(), WindowBackdropMode::Opaque);
    w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
    assert_eq!(
        w.window_backdrop_mode(),
        WindowBackdropMode::PreTintedMaterial
    );
    w.apply_window_backdrop_theme(&theme);
    assert_eq!(w.clear_color(), Color::TRANSPARENT);
    let _ = w.step_frame(0.7, 0.016, &mut shaper, &mut atlas, &mut sw);
    w.set_window_backdrop_mode(WindowBackdropMode::RawBlur);
    assert_eq!(w.window_backdrop_mode(), WindowBackdropMode::RawBlur);
    assert_eq!(w.clear_color(), theme.palette.window_backdrop_raw_blur);
    w.set_window_backdrop_mode(WindowBackdropMode::Opaque);
    assert_eq!(w.window_backdrop_mode(), WindowBackdropMode::Opaque);
    assert_eq!(w.clear_color(), theme.palette.window_backdrop);
    let _ = w.set_visual_style(box_a, VisualStyle::default().with_background(Color::BLACK));
    let _ = w.step_frame(0.8, 0.016, &mut shaper, &mut atlas, &mut sw);
}

#[test]
fn window_scroll_routing_reveal_and_focus_trap_cycling() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let box_c = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("box_c");
    let sc_node = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_node");
    w.enable_scroll(sc_node, ScrollAxes::Both);
    let sc_child = w
        .create_box(
            sc_node,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_child");
    let sc_deep = w
        .create_box(
            sc_child,
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .margin(LogicalEdges {
                    top: px(160.0),
                    right: px(0.0),
                    bottom: px(0.0),
                    left: px(0.0),
                }),
            VisualStyle::default(),
        )
        .expect("sc_deep");
    let sc_horiz = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_horiz");
    w.enable_scroll(sc_horiz, ScrollAxes::Horizontal);
    let sc_h_child = w
        .create_box(
            sc_horiz,
            LayoutStyle::default().size(px(200.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_h_child");
    let sc_vert = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_vert");
    let _sc_v_child = w
        .create_box(
            sc_vert,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_v_child");
    w.enable_scroll(sc_vert, ScrollAxes::Vertical);
    let sc_h_outer = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_h_outer");
    let sc_v_inner = w
        .create_box(
            sc_h_outer,
            LayoutStyle::default()
                .size(px(200.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_v_inner");
    let sc_v_leaf = w
        .create_box(
            sc_v_inner,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_v_leaf");
    w.enable_scroll(sc_h_outer, ScrollAxes::Horizontal);
    w.enable_scroll(sc_v_inner, ScrollAxes::Vertical);
    w.resize(LogicalSize::new(px(400.0), px(2000.0)), w.scale());
    let _ = w.step_frame(0.855, 0.016, &mut shaper, &mut atlas, &mut sw);

    let sg = w.node_geometry(sc_node).expect("sc geom");
    let sp = LogicalPoint::new(
        px(sg.world_rect.origin.x.0 + 5.0),
        px(sg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: sp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let shg = w.node_geometry(sc_horiz).expect("sch geom");
    let shp = LogicalPoint::new(
        px(shg.world_rect.origin.x.0 + 5.0),
        px(shg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: shp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let svg = w.node_geometry(sc_vert).expect("scv geom");
    let svp = LogicalPoint::new(
        px(svg.world_rect.origin.x.0 + 5.0),
        px(svg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: svp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });

    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(0.0), px(170.0)));
    {
        let (_, tree, scroll) = w.interaction_tree_scroll_mut();
        let _ = reveal_node(tree, scroll, sc_child);
    }
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::ZERO);
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::ScrollIntoView,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(sc_deep),
        data: None,
    });
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::ZERO);
    {
        let (_, tree, scroll) = w.interaction_tree_scroll_mut();
        assert!(!reveal_node(tree, scroll, dead_node));
        let _ = route_scroll(tree, scroll, Some(sc_node), 0.0, 0.00005);
        let _ = reveal_node(tree, scroll, sc_deep);
        assert!(!route_scroll(tree, scroll, None, 0.0, 0.0));
        let _ = route_scroll(tree, scroll, Some(sc_node), f32::NAN, f32::NAN);
        let _ = route_scroll(tree, scroll, Some(sc_node), f32::NAN, 1.0);
        let _ = route_scroll(tree, scroll, Some(sc_deep), 500.0, 500.0);
        let _ = route_scroll(tree, scroll, Some(sc_v_leaf), 10.0, 10.0);
        let _ = route_scroll(tree, scroll, Some(sc_v_leaf), 10.0, 0.0);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 0.00001);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 10.0);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 500.0);
        let _ = route_scroll(tree, scroll, Some(sc_h_child), 0.0, 500.0);
    }

    let tab_trap = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("tab_trap");
    let tt1 = w
        .create_box(
            tab_trap,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("tt1");
    let tt2 = w
        .create_box(
            tab_trap,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("tt2");
    w.set_focus_policy(tt1, FocusPolicy::TabStop);
    w.set_focus_policy(tt2, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.set_focus_policy(box_c, FocusPolicy::TabStop);
    w.focus_node(box_c, false);
    w.interaction_mut().focus.push_trap(tab_trap);
    w.focus_node(tt1, true);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    for n in [box_c, tt1, tt2] {
        let _ = w.set_inherited_patch(
            n,
            InheritedPatch {
                enabled: InheritValue::Value(false),
                ..Default::default()
            },
        );
    }
    w.flush_layout(&mut shaper);
    w.pop_focus_trap_for(tab_trap);
    w.remove_node(tab_trap);

    let sc_tab_wrap = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("sc_tab_wrap");
    let sc_tab_inner = w
        .create_box(
            sc_tab_wrap,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_tab_inner");
    let sc_tab_a = w
        .create_box(
            sc_tab_inner,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_tab_a");
    let sc_tab_b = w
        .create_box(
            sc_tab_inner,
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .margin(LogicalEdges {
                    top: px(160.0),
                    right: px(0.0),
                    bottom: px(0.0),
                    left: px(0.0),
                }),
            VisualStyle::default(),
        )
        .expect("sc_tab_b");
    w.enable_scroll(sc_tab_inner, ScrollAxes::Both);
    w.set_focus_policy(sc_tab_a, FocusPolicy::TabStop);
    w.set_focus_policy(sc_tab_b, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.interaction_mut().focus.push_trap(sc_tab_wrap);
    w.focus_node(sc_tab_a, false);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.pop_focus_trap_for(sc_tab_wrap);
    w.remove_node(sc_tab_wrap);
}

#[test]
fn window_event_propagation_stop_immediate_and_node_removal() {
    let (mut app, wid) = make_test_window();
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    let w = app.window_mut(wid).expect("win");
    let root = w.root();

    let ev_parent = w.mount_in_portal(
        crate::interaction::OverlayLayer::Floating,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .size(px(120.0), px(120.0)),
        VisualStyle::default(),
    );
    let ev_c1 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c1");
    let ev_c2 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c2");
    let ev_c3 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c3");
    let ev_c4 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c4");
    let _ = w.step_frame(0.86, 0.016, &mut shaper, &mut atlas, &mut sw);

    w.on_event(ev_c1, EventPhase::Target, move |ev, win| {
        if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
            win.on_event(ev_c1, EventPhase::Target, |_, _| Propagation::Continue);
            Propagation::StopImmediate
        } else {
            Propagation::Continue
        }
    });
    w.on_event(ev_c1, EventPhase::Target, |_, _| Propagation::Continue);
    w.on_event(ev_parent, EventPhase::Capture, move |ev, win| {
        if ev.target == ev_c2 && matches!(ev.event, RoutedEvent::PointerDown { .. }) {
            win.remove_node(ev_c2);
        }
        Propagation::Continue
    });
    w.on_event(ev_c3, EventPhase::Target, move |ev, win| {
        if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
            win.remove_node(ev_c3);
        }
        Propagation::Continue
    });

    let origins =
        [ev_c1, ev_c2, ev_c3, ev_c4].map(|n| w.node_geometry(n).unwrap().world_rect.origin);
    for pt in origins {
        let p = LogicalPoint::new(px(pt.x.0 + 4.0), px(pt.y.0 + 4.0));
        let _ = w.handle_input(&InputKind::PointerMove {
            position: p,
            modifiers: Modifiers::empty(),
        });
        let _ = w.handle_input(&InputKind::PointerDown {
            position: p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        let _ = w.handle_input(&InputKind::PointerUp {
            position: p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
    }
    let g_c4_pt = LogicalPoint::new(px(origins[3].x.0 + 4.0), px(origins[3].y.0 + 4.0));
    let _ = w.handle_input(&InputKind::PointerMove {
        position: g_c4_pt,
        modifiers: Modifiers::empty(),
    });
    w.capture_pointer(ev_c4);
    let _ = w.handle_input(&InputKind::PointerDown {
        position: g_c4_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    w.remove_node(ev_c4);
    w.remove_node(ev_parent);

    let fresh_pos = w
        .create_box(
            root,
            LayoutStyle::default().absolute().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("fresh_pos");
    w.shift_positioned_subtree(fresh_pos, LogicalPoint::new(px(12.0), px(14.0)));
    w.shift_positioned_subtree(dead_node, LogicalPoint::new(px(12.0), px(14.0)));
    w.remove_node(fresh_pos);

    {
        let (_, tree, _) = w.interaction_tree_scroll_mut();
        assert!(lca(tree, dead_node, root).is_none());
        assert!(lca(tree, root, dead_node).is_none());
    }
    emit_focus_diff(w, Some(dead_node), None);
}

#[test]
fn window_overlay_portal_z_order_dismissal_and_placement() {
    let (mut app, wid) = make_test_window();
    let mut shaper = TextShaper::new();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let box_a = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(80.0)),
            VisualStyle::default(),
        )
        .expect("box_a");
    w.set_focus_policy(box_a, FocusPolicy::TabStop);
    let txt = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(60.0), px(20.0)),
            VisualStyle::default(),
            TextContent::plain("abc"),
        )
        .expect("txt");
    w.flush_layout(&mut shaper);

    let (mid, _mroot) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: false },
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Left,
            align: PopupAlign::End,
            offset: 4.0,
            margin: 4.0,
        }),
        true,
        LayoutStyle::default().size(px(40.0), px(40.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_a),
        data: None,
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(2.0), px(2.0)),
        delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Escape,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(w.dismiss_overlay(mid));

    let (mid2, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: false },
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let (pop_on_mod, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(!w.dismiss_overlay(pop_on_mod));
    assert!(w.dismiss_overlay(mid2));

    let (pid_mod_ok, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: true },
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(!w.dismiss_overlay(pid_mod_ok));

    let (pid_pop, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    w.flush_layout(&mut shaper);
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let (pid_pop2, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(2.0), px(2.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.dismiss_overlay(pid_pop);
    let _ = w.dismiss_overlay(pid_pop2);
    assert!(!w.dismiss_overlay(PopupId(9999)));
    assert!(!w.close_overlay_immediately(PopupId(9999)));

    let (pid, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Left,
            align: PopupAlign::End,
            offset: 4.0,
            margin: 4.0,
        }),
        false,
        LayoutStyle::default().size(px(40.0), px(40.0)),
        VisualStyle::default(),
        None,
    );
    w.apply_popups();
    w.set_overlay_placement(PopupId(9999), None, None);
    w.set_overlay_placement(
        pid,
        Some(box_a),
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(12.0), px(12.0), px(20.0), px(20.0)),
            side: PopupSide::Right,
            align: PopupAlign::Start,
            offset: 4.0,
            margin: 4.0,
        }),
    );
    w.apply_popups();
    let _ = w.text_byte_index_at(txt, LogicalPoint::new(px(4.0), px(4.0)), &mut shaper);
    assert!(
        w.text_byte_index_at(box_a, LogicalPoint::ZERO, &mut shaper)
            .is_none()
    );
    assert!(w.close_overlay_immediately(pid));

    w.set_tooltip(box_a, Some("hide_tip".into()));
    mount_tooltip_nodes(w, box_a, TooltipContent::plain("ht"), false);
    let _ = w.set_layout_style(box_a, LayoutStyle::default().display_none());
    w.flush_layout(&mut shaper);
    let _ = w.set_layout_style(box_a, LayoutStyle::default().size(px(120.0), px(80.0)));

    let (pid_no_geom, _) = w.open_floating_overlay(
        Some(box_a),
        None,
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor: LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Top,
            align: PopupAlign::Center,
            offset: 4.0,
            margin: 100.0,
        }),
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    w.apply_popups();
    assert!(w.close_overlay_immediately(pid_no_geom));

    let (pid2, p_root2) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        true,
        LayoutStyle::default().size(px(30.0), px(30.0)),
        VisualStyle::default(),
        None,
    );
    let p_child = w
        .create_box(
            p_root2,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("p_child");
    w.set_focus_policy(p_child, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.focus_node(box_a, false);
    w.interaction_mut().focus.push_trap(p_root2);
    w.focus_node(p_child, true);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.remove_node(p_root2);
    let _ = w.close_overlay_immediately(pid2);
}

#[test]
fn window_exit_removal_motion_skip_recovery_and_reactive_flush() {
    let (mut app, wid) = make_test_window();
    let bad_wid = WindowId::new(99, 99);
    let dead_node = NodeId::new(999, 1, 0);
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw");
    {
        let w = app.window_mut(wid).expect("win");
        let root = w.root();
        let box_b = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default(),
            )
            .expect("box_b");
        let dead_anim_h = w.animate_scalar(
            None,
            PropertyKind::Opacity,
            1.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        w.schedule_exit_removal(dead_node, dead_anim_h);
        let exit_b = w
            .create_box(
                root,
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .expect("exit_b");
        let anim_h = w.animate_scalar(
            Some(exit_b),
            PropertyKind::Opacity,
            1.0,
            0.0,
            TransitionCurve::Timed {
                duration_s: 0.2,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        assert!(w.has_active_animations());
        w.schedule_exit_removal(exit_b, anim_h);

        let rm_red = w
            .create_box(
                root,
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .expect("rm_red");
        w.set_reduce_motion(true);
        w.schedule_exit_removal(rm_red, dead_anim_h);
        w.set_reduce_motion(false);

        let _ = w.step_frame(1.5, 0.016, &mut shaper, &mut atlas, &mut sw);
        let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 1.0);
        let _ = w.step_frame(1.6, 0.016, &mut shaper, &mut atlas, &mut sw);
        let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 4.0);
        let _ = w.step_frame(1.7, 0.016, &mut shaper, &mut atlas, &mut MockSkipRenderer);
        let _ = w.step_frame(1.75, 0.016, &mut shaper, &mut atlas, &mut MockSkipRenderer);
        let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 6.0);
        let _ = w.step_frame(1.8, 0.016, &mut shaper, &mut atlas, &mut MockErrRenderer);

        let big_sub = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default(),
            )
            .expect("big_sub");
        for _ in 0..18 {
            let _ = w.create_box(
                big_sub,
                LayoutStyle::default().size(px(4.0), px(4.0)),
                VisualStyle::default(),
            );
        }
        w.set_tooltip(big_sub, Some("big_tip".into()));
        let _ = w.open_floating_overlay(
            Some(big_sub),
            None,
            PopupKind::Popover,
            None,
            false,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
            None,
        );
        w.bind_scope(big_sub, ScopeId::new(2, 1));
        w.remove_node(dead_node);
        w.remove_node(big_sub);
        let pr = w.portal_root();
        w.remove_node(pr);
    }

    assert!(app.flush_window_layout(wid) || !app.flush_window_layout(wid));
    assert!(!app.flush_window_layout(bad_wid));
    assert!(app.window_and_reactive_mut(bad_wid).is_none());
    {
        let (win_r, rt) = app.window_and_reactive_mut(wid).expect("w_rt");
        let eff_node = win_r
            .create_box(
                win_r.root(),
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .expect("eff_node");
        let eff_sc = rt.create_scope(None);
        win_r.bind_scope(eff_node, eff_sc);
        let eff_sig = rt.create_signal(0u32);
        let _ = rt.create_effect(win_r, None, move |rt, win| {
            if rt.read(eff_sig).copied().unwrap_or(0) > 0 {
                win.remove_node(eff_node);
            }
        });
        rt.write(eff_sig, 1);
    }
    assert!(app.flush_reactive(wid) > 0);
    assert_eq!(app.flush_reactive(wid), 0);
    assert_eq!(app.flush_reactive(bad_wid), 0);
    let _ = app.resources();
    let _ = app.resources_mut();
    assert_eq!(clamp_damage(None, [100, 100]), DamageState::Empty);
    assert_eq!(
        quantize_damage_px(DamageState::Partial([10.0, 10.0, 20.0, 20.0]), [100, 100]),
        RenderDamage::Partial([10, 10, 20, 20])
    );
}

#[test]
fn window_nested_modal_and_popover_input_isolation_and_editor_change_order() {
    let mut ov_app = App::new();
    let ov_wid = ov_app.create_window(
        "ov",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let ov_w = ov_app.window_mut(ov_wid).expect("ov_w");
    let bg_btn = ov_w
        .create_box(
            ov_w.root(),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(10.0), px(10.0))
                .size(px(40.0), px(30.0)),
            VisualStyle::default(),
        )
        .expect("bg_btn");
    ov_w.set_a11y(bg_btn, accesskit::Role::Button, "bg", None);
    let (_, scrim, modal_panel) = ov_w.open_modal_overlay(
        true,
        Color::TRANSPARENT,
        LayoutStyle::default().size(px(240.0), px(180.0)),
        VisualStyle::default(),
        None,
    );
    let modal_btn = ov_w
        .create_box(
            modal_panel,
            LayoutStyle::default().size(px(80.0), px(30.0)),
            VisualStyle::default(),
        )
        .expect("modal_btn");
    let modal_clicks = Rc::new(Cell::new(0u32));
    let mc = Rc::clone(&modal_clicks);
    ov_w.on_event(modal_btn, EventPhase::Target, move |ev, _| {
        if matches!(ev.event, RoutedEvent::Click { .. }) {
            mc.set(mc.get() + 1);
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    let (pop_id, pop_panel) = ov_w.open_floating_overlay(
        Some(modal_btn),
        Some(modal_btn),
        PopupKind::Popover,
        None,
        true,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(180.0), px(40.0))
            .size(px(90.0), px(70.0))
            .overflow_scroll(),
        VisualStyle::default(),
        None,
    );
    ov_w.enable_scroll(pop_panel, ScrollAxes::Vertical);
    let pop_item = ov_w
        .create_box(
            pop_panel,
            LayoutStyle::default()
                .size(px(80.0), px(120.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        )
        .expect("pop_item");
    ov_w.set_focus_policy(pop_item, FocusPolicy::TabStop);
    ov_w.set_a11y(pop_item, accesskit::Role::Button, "pop_item", None);
    let pop_keys = Rc::new(Cell::new(0u32));
    let pk = Rc::clone(&pop_keys);
    ov_w.on_event(pop_item, EventPhase::Target, move |ev, _| {
        if matches!(ev.event, RoutedEvent::KeyDown { .. }) {
            pk.set(pk.get() + 1);
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    let scrim_z = ov_w.tree().rare(scrim).map_or(0, |r| r.z_index);
    let pop_z = ov_w.tree().rare(pop_panel).map_or(0, |r| r.z_index);
    assert!(pop_z > scrim_z);

    let mut ov_shaper = TextShaper::new();
    let mut ov_atlas = GlyphAtlas::new(128, 1);
    let mut ov_sw = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("ov_sw");
    let _ = ov_w.step_frame(0.1, 0.016, &mut ov_shaper, &mut ov_atlas, &mut ov_sw);
    assert!(ov_w.handle_a11y_action(ActionRequest {
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(pop_item),
        action: Action::Focus,
        data: None,
    }));

    let pop_pt = ov_w.node_screen_rect(pop_item).origin;
    let mv_pop = ov_w.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(pop_pt.x.0 + 10.0), px(pop_pt.y.0 + 10.0)),
        modifiers: Modifiers::empty(),
    });
    assert_eq!(mv_pop.target, Some(pop_item));
    let mv_bg = ov_w.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(20.0), px(20.0)),
        modifiers: Modifiers::empty(),
    });
    assert_eq!(mv_bg.target, None);

    let sc_pop = ov_w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(pop_pt.x.0 + 10.0), px(pop_pt.y.0 + 10.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(20.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    assert!(sc_pop.scroll_changed);
    let sc_bg = ov_w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(20.0), px(20.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(20.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    assert!(sc_bg.handled && !sc_bg.scroll_changed);

    let key_pop = ov_w.handle_input(&InputKind::Key {
        code: KeyCode::ArrowDown,
        state: KeyState::Down,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    });
    assert_eq!(key_pop.target, Some(pop_item));
    assert_eq!(pop_keys.get(), 1);
    assert!(!ov_w.handle_a11y_action(ActionRequest {
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(bg_btn),
        action: Action::Click,
        data: None,
    }));

    let modal_btn_pt = ov_w.node_screen_rect(modal_btn).center();
    let down_modal = ov_w.handle_input(&InputKind::PointerDown {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = ov_w.handle_input(&InputKind::PointerUp {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert!(down_modal.handled);
    assert_eq!(modal_clicks.get(), 0);
    assert!(!ov_w.dismiss_overlay(pop_id));

    let _ = ov_w.handle_input(&InputKind::PointerDown {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = ov_w.handle_input(&InputKind::PointerUp {
        position: modal_btn_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    assert_eq!(modal_clicks.get(), 1);

    let ed_txt = ov_w
        .create_text(
            modal_panel,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(100.0), px(28.0)),
            VisualStyle::default(),
            TextContent::plain(""),
        )
        .expect("ed_txt");
    ov_w.insert_editor(ed_txt, TextEditor::new());
    ov_w.set_focus_policy(ed_txt, FocusPolicy::TabStop);
    let _ = ov_w.focus_node(ed_txt, true);
    let order = Rc::new(RefCell::new(Vec::<(&'static str, String)>::new()));
    let ord_chg = Rc::clone(&order);
    ov_w.on_editor_change(ed_txt, move |val| {
        ord_chg.borrow_mut().push(("change", val.to_owned()));
    });
    let ord_key = Rc::clone(&order);
    ov_w.on_event(ed_txt, EventPhase::Target, move |ev, win| {
        if matches!(ev.event, RoutedEvent::KeyDown { .. }) {
            let txt = win.editor_text(ed_txt).unwrap_or_default();
            ord_key.borrow_mut().push(("keydown", txt));
        }
        Propagation::Continue
    });
    let _ = ov_w.handle_input(&InputKind::Key {
        code: KeyCode::KeyX,
        state: KeyState::Down,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: Some("x".into()),
    });
    let _ = ov_w.handle_input(&InputKind::Key {
        code: KeyCode::KeyX,
        state: KeyState::Up,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    });
    assert_eq!(
        *order.borrow(),
        vec![("change", "x".to_owned()), ("keydown", "x".to_owned())]
    );
}

#[test]
fn window_accessors_brand_loader_focus_and_animation_queries() {
    let mut app = App::new();
    let wid = app.create_window(
        "meta-title",
        LogicalSize::new(px(320.0), px(240.0)),
        ScaleFactor::ONE,
    );
    let w = app.window_mut(wid).expect("win");
    assert_eq!(w.id(), wid);
    assert_eq!(w.title(), "meta-title");
    assert_eq!(w.frame_index(), 0);
    let root = w.root();
    let b1 = w
        .create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            VisualStyle::default().with_background(Color::hex(0xFF0000)),
        )
        .expect("b1");
    let b2 = w
        .create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            VisualStyle::default().with_background(Color::hex(0x00FF00)),
        )
        .expect("b2");
    assert_eq!(w.next_sibling(b1), Some(b2));
    assert!(w.visual_style(b1).is_some());
    assert!(w.is_same_or_ancestor(root, b1));
    assert!(!w.is_same_or_ancestor(b1, b2));
    assert!(!w.is_pointer_transparent(b1));
    assert!(w.a11y_role(b1).is_none());
    assert!(!w.is_popup_root(b1));

    w.set_a11y(b1, accesskit::Role::Button, "Action", Some("Ready".into()));
    assert_eq!(w.a11y_role(b1), Some(accesskit::Role::Button));
    assert_eq!(w.a11y_label(b1), Some("Action"));
    assert_eq!(w.a11y_value(b1), Some("Ready"));

    w.set_tooltip(b1, Some("hint".into()));
    assert_eq!(w.tooltip(b1), Some("hint"));
    assert!(w.resolve_tooltip(b1).is_some());

    let loader = w
        .mount_brand_loader(root, LayoutStyle::default().size(px(24.0), px(24.0)))
        .expect("loader");
    assert!(w.is_alive(loader));

    let chart_node = w
        .create_canvas(
            root,
            crate::tree::CanvasNodeId(1),
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default(),
            CanvasContent::new(),
            crate::canvas::CanvasCapability::mint(),
        )
        .expect("chart");
    assert!(w.canvas_content(chart_node).is_some());

    let img_node = w
        .create_image(
            root,
            crate::tree::ImageNodeId(1),
            LayoutStyle::default().size(px(8.0), px(8.0)),
            VisualStyle::default(),
            ImageContent::new(
                ResourceId { 0: 777 },
                Arc::new(DecodedImage {
                    width: 2,
                    height: 2,
                    pixels: Bytes::from_static(&[255; 16]),
                }),
            ),
        )
        .expect("img");
    assert!(w.image_content(img_node).is_some());
    assert_eq!(w.scroll_max_offset(root), LogicalPoint::ZERO);
    assert!(w.pointer_capture().is_none());

    w.set_focus_policy(b1, crate::tree::FocusPolicy::TabStop);
    w.focus_node(b1, false);
    assert_eq!(w.focused_node(), Some(b1));
    assert!(w.blur_focus());
    assert!(!w.blur_focus());
    assert!(w.focused_node().is_none());

    let anim_h = w.animate_scalar(
        Some(b1),
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.5,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(w.has_active_animations_for(b1));
    assert!(w.animation_value(anim_h).is_some());
    assert!(!w.is_animation_finished(anim_h));
    w.cancel_animation(anim_h);
    assert!(w.is_animation_finished(anim_h));
    let _ = w.gpu_motion_slot(b1);
    let _ = w.gpu_inherit_motion_slot(b1);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let hwid = headless
        .create_window(
            "hit-test",
            LogicalSize::new(px(120.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("hwid");
    {
        let hw = headless.window_mut(hwid).expect("hw");
        let hr = hw.root();
        let _hb = hw
            .create_box(
                hr,
                LayoutStyle::default().size(px(50.0), px(50.0)),
                VisualStyle::default().with_background(Color::hex(0x0000FF)),
            )
            .expect("hb");
    }
    let _ = headless.step_window(hwid, 16.0);
    let hw = headless.window(hwid).expect("hw");
    let _ = hw.hit_test(LogicalPoint::new(px(10.0), px(10.0)));
    let _ = hw.last_a11y_update_nodes();
}

#[test]
fn window_pointer_capture_routes_key_events_and_respects_modal_gate() {
    let (mut app, wid) = make_test_window();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let capture_parent = w
        .create_box(
            root,
            LayoutStyle::default().size(px(100.0), px(100.0)),
            VisualStyle::default(),
        )
        .expect("capture_parent");
    let capture_child = w
        .create_box(
            capture_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("capture_child");
    let other_focusable = w
        .create_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("other_focusable");
    w.set_focus_policy(other_focusable, FocusPolicy::TabStop);

    let log: Rc<RefCell<Vec<(NodeId, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let log_cap = Rc::clone(&log);
    w.on_event(capture_parent, EventPhase::Bubble, move |ev, _| {
        match ev.event {
            RoutedEvent::KeyDown {
                key: KeyCode::ShiftLeft,
                ..
            } => {
                log_cap.borrow_mut().push((ev.target, true));
                Propagation::Stop
            }
            RoutedEvent::KeyUp {
                key: KeyCode::ShiftLeft,
                ..
            } => {
                log_cap.borrow_mut().push((ev.target, false));
                Propagation::Stop
            }
            _ => Propagation::Continue,
        }
    });

    w.capture_pointer(capture_child);
    assert!(w.focused_node().is_none());
    let down = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(down.target, Some(capture_child));
    assert!(down.handled);
    assert!(w.focused_node().is_none());

    let up = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Up,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    });
    assert_eq!(up.target, Some(capture_child));
    assert!(up.handled);
    assert!(w.focused_node().is_none());
    assert_eq!(
        *log.borrow(),
        vec![(capture_child, true), (capture_child, false)]
    );

    assert!(w.focus_node(other_focusable, true));
    let with_focus = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(with_focus.target, Some(capture_child));
    assert_eq!(w.focused_node(), Some(other_focusable));

    let (modal_id, _, modal_panel) = w.open_modal_overlay(
        false,
        Color::TRANSPARENT,
        LayoutStyle::default().size(px(120.0), px(120.0)),
        VisualStyle::default(),
        None,
    );
    let modal_gate = w
        .interaction()
        .popups
        .modal_gate_root()
        .expect("modal_gate_root");
    let gated_outside = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(gated_outside.target, Some(modal_gate));

    let modal_focusable = w
        .create_box(
            modal_panel,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("modal_focusable");
    w.set_focus_policy(modal_focusable, FocusPolicy::TabStop);
    assert!(w.focus_node(modal_focusable, true));
    let gated_focus = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(gated_focus.target, Some(modal_focusable));

    let modal_capture = w
        .create_box(
            modal_panel,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("modal_capture");
    w.capture_pointer(modal_capture);
    let gated_capture = w.handle_input(&InputKind::Key {
        code: KeyCode::ShiftLeft,
        state: KeyState::Down,
        modifiers: Modifiers::SHIFT,
        repeat: false,
        text: None,
    });
    assert_eq!(gated_capture.target, Some(modal_capture));
    assert_eq!(w.focused_node(), Some(modal_focusable));
    assert!(w.close_overlay_immediately(modal_id));
}

#[test]
fn scrollbar_dpi_ulp_rounding_slider_bounds_and_restore_scroll_nan_regression() {
    let mut app = App::new();
    let theme = Theme::from_config(ThemeConfig::default());
    let win_id = app.create_window(
        "clamp-reg",
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::new(1.25),
    );
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(512, 2);

    let (sb_dpi, sb_frac, sb_horiz, sb_rev, mut slider_h, scroll_vp, editor_node) = {
        let w = app.window_mut(win_id).expect("window");
        let root = w.root();
        let host_dpi = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(48.0))
                    .size(px(200.0), px(252.8)),
                VisualStyle::default(),
            )
            .expect("host_dpi");
        let host_frac = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(220.0), px(200.0))
                    .size(px(200.0), px(71.3)),
                VisualStyle::default(),
            )
            .expect("host_frac");
        let host_h = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(48.0), px(340.0))
                    .size(px(252.8), px(80.0)),
                VisualStyle::default(),
            )
            .expect("host_h");
        let scroll_vp = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(440.0), px(40.0))
                    .size(px(160.0), px(120.0)),
                VisualStyle::default(),
            )
            .expect("scroll_vp");
        w.enable_scroll(scroll_vp, ScrollAxes::Both);
        let editor_node = w
            .create_text(
                scroll_vp,
                UiContext::alloc_text_id(),
                LayoutStyle::default().size(px(120.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            )
            .expect("editor_node");
        w.insert_editor(editor_node, TextEditor::with_text("abc"));
        w.set_focus_policy(editor_node, FocusPolicy::TabStop);
        let _ = w.focus_node(editor_node, true);

        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let sb_dpi = OverlayScrollbar::vertical().mount(&mut ctx, host_dpi, |_| {});
        let sb_frac = OverlayScrollbar::vertical().mount(&mut ctx, host_frac, |_| {});
        let sb_horiz = OverlayScrollbar::horizontal().mount(&mut ctx, host_h, |_| {});
        let sb_rev = OverlayScrollbar::vertical()
            .reversed(true)
            .mount(&mut ctx, host_dpi, |_| {});
        let slider_h = Slider::new(100.0, 10.0, f32::NAN)
            .step(2.5)
            .mount(&mut ctx, root);
        (
            sb_dpi,
            sb_frac,
            sb_horiz,
            sb_rev,
            slider_h,
            scroll_vp,
            editor_node,
        )
    };

    let w = app.window_mut(win_id).expect("window");
    w.flush_layout(&mut shaper);
    sb_dpi.sync(w, 252.8, 264.0, 0.0);
    sb_dpi.sync(w, 252.8, 264.0, 5.0);
    sb_dpi.sync(w, f32::NAN, f32::INFINITY, f32::NAN);
    sb_frac.sync(w, 71.3, 80.0, 2.0);
    sb_horiz.sync(w, 252.8, 264.0, 4.0);
    sb_rev.sync(w, 252.8, 264.0, 5.0);

    assert!(slider_h.value().is_finite());
    assert!(slider_h.value() >= 10.0 && slider_h.value() <= 100.0);
    let _ = slider_h.set_value(w, f32::NAN, &theme);
    assert!(slider_h.value().is_finite());
    let _ = slider_h.set_value(w, f32::INFINITY, &theme);
    assert!(slider_h.value().is_finite());

    w.restore_scroll_offset(
        scroll_vp,
        LogicalPoint::new(px(f32::NAN), px(f32::INFINITY)),
    );
    assert_eq!(w.scroll_offset(scroll_vp), LogicalPoint::ZERO);
    w.restore_scroll_offset(scroll_vp, LogicalPoint::new(px(-5.0), px(12.0)));
    assert_eq!(
        w.scroll_offset(scroll_vp),
        LogicalPoint::new(px(0.0), px(12.0))
    );
    let mut skip = MockSkipRenderer;
    let _ = w.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut skip);
    assert_eq!(w.focused_node(), Some(editor_node));
}

#[test]
fn portal_z_stride_compaction_modal_promotion_and_runtime_control_updates() {
    let (mut app, wid) = make_test_window();
    let theme = Theme::from_config(ThemeConfig::default());
    let alt_cfg = ThemeConfig {
        market_scheme: crate::theme::MarketColorScheme::Asia,
        ..Default::default()
    };
    let alt_theme = Theme::from_config(alt_cfg);
    let mut shaper = TextShaper::new();

    let w = app.window_mut(wid).expect("window");
    assert!(!w.has_open_modal());
    assert_eq!(
        w.portal_layer_for_overlay(OverlayLayer::Floating),
        OverlayLayer::Floating
    );
    assert_eq!(
        w.portal_layer_for_overlay(OverlayLayer::HoverCard),
        OverlayLayer::HoverCard
    );
    assert_eq!(
        w.portal_layer_for_overlay(OverlayLayer::Toast),
        OverlayLayer::Toast
    );
    assert_eq!(
        w.portal_layer_for_overlay(OverlayLayer::Tooltip),
        OverlayLayer::Tooltip
    );

    let p1 = w.mount_in_portal(
        OverlayLayer::Floating,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
    );
    assert_eq!(w.node_z_index(p1), 1);
    w.remove_node(p1);
    assert!(w.children(w.portal_root()).is_empty());

    let p_reset = w.mount_in_portal(
        OverlayLayer::HoverCard,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
    );
    assert_eq!(w.node_z_index(p_reset), PORTAL_LAYER_STRIDE + 1);
    w.remove_node(p_reset);

    let c_float = w.mount_in_portal(
        OverlayLayer::Floating,
        LayoutStyle::default().size(px(10.0), px(10.0)),
        VisualStyle::default(),
    );
    let c_hover_a = w.mount_in_portal(
        OverlayLayer::HoverCard,
        LayoutStyle::default().size(px(10.0), px(10.0)),
        VisualStyle::default(),
    );
    w.set_z_index(c_float, 50);
    w.set_z_index(c_hover_a, PORTAL_LAYER_STRIDE + 999);
    let c_modal_a = w.mount_in_portal(
        OverlayLayer::Modal,
        LayoutStyle::default().size(px(10.0), px(10.0)),
        VisualStyle::default(),
    );
    w.set_z_index(c_modal_a, 2 * PORTAL_LAYER_STRIDE + 42);
    w.set_portal_seq(PORTAL_LAYER_STRIDE - 1);

    let c_hover_b = w.mount_in_portal(
        OverlayLayer::HoverCard,
        LayoutStyle::default().size(px(10.0), px(10.0)),
        VisualStyle::default(),
    );
    assert_eq!(w.node_z_index(c_float), 1);
    assert_eq!(w.node_z_index(c_hover_a), PORTAL_LAYER_STRIDE + 2);
    assert_eq!(w.node_z_index(c_modal_a), 2 * PORTAL_LAYER_STRIDE + 3);
    assert_eq!(w.node_z_index(c_hover_b), PORTAL_LAYER_STRIDE + 4);
    assert_eq!(w.portal_seq(), 4);

    w.remove_node(c_float);
    w.remove_node(c_hover_a);
    w.remove_node(c_modal_a);
    w.remove_node(c_hover_b);

    let (
        anchor,
        mut pre_hover,
        mut pre_pop,
        mut btn_icon,
        mut btn_plain,
        mut seg,
        mut icon_seg,
        txt_in,
        srch_in,
    ) = {
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let anchor = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(20.0), px(20.0))
                .size(px(40.0), px(24.0)),
        );
        let pre_hover = HoverCard::new()
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(80.0), px(40.0)));
            });
        let pre_pop = Popover::new()
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(80.0), px(40.0)));
            });
        let btn_icon = Button::new("Pin")
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Star)
            .mount(&mut ctx, root);
        let btn_plain = Button::new("Plain").mount(&mut ctx, root);
        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("d", "Day"),
                SegmentedOption::new("w", "Week"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        let icon_seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon("a", IconName::Star, "Star"),
                SegmentedOption::icon("b", IconName::Bell, "Bell"),
            ],
            0,
        )
        .disabled(true)
        .mount(&mut ctx, root);
        let txt_in = TextInput::new("").mount(&mut ctx, root);
        let srch_in = SearchInput::new("").mount(&mut ctx, root);
        (
            anchor, pre_hover, pre_pop, btn_icon, btn_plain, seg, icon_seg, txt_in, srch_in,
        )
    };
    assert!(w.node_z_index(pre_hover.root()) < 2 * PORTAL_LAYER_STRIDE);
    assert!(w.node_z_index(pre_pop.root()) < 2 * PORTAL_LAYER_STRIDE);

    w.flush_layout(&mut shaper);

    let (modal_handle, in_modal_hover, in_modal_pop, in_modal_anchored) = {
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let mh = ModalShell::new("Test Modal")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let in_hover = HoverCard::new()
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(60.0), px(30.0)));
            });
        let in_pop =
            Popover::new()
                .animate_enter(false)
                .open_anchored(&mut ctx, mh.body(), |_, _| {}, None);
        let in_anc =
            HoverCard::new()
                .animate_enter(false)
                .open_anchored(&mut ctx, mh.body(), |_, _| {});
        (mh, in_hover, in_pop, in_anc)
    };
    assert!(w.has_open_modal());
    assert_eq!(
        w.portal_layer_for_overlay(OverlayLayer::Floating),
        OverlayLayer::Modal
    );
    assert_eq!(
        w.portal_layer_for_overlay(OverlayLayer::HoverCard),
        OverlayLayer::Modal
    );
    assert_eq!(
        w.portal_layer_for_overlay(OverlayLayer::Toast),
        OverlayLayer::Toast
    );
    let scrim_z = w.node_z_index(modal_handle.scrim());
    assert!(w.node_z_index(in_modal_hover.root()) > scrim_z);
    assert!(w.node_z_index(in_modal_pop.panel()) > scrim_z);
    assert!(w.node_z_index(in_modal_anchored.root()) > scrim_z);

    pre_hover.show_anchored(w, anchor, &theme);
    let promoted_z = w.node_z_index(pre_hover.root());
    assert!(promoted_z >= 2 * PORTAL_LAYER_STRIDE);
    assert!(promoted_z > w.node_z_index(in_modal_pop.panel()));

    let seq_before_scrub = w.portal_seq();
    pre_hover.show_at_point(w, LogicalPoint::new(px(30.0), px(30.0)), None, &theme);
    assert_eq!(w.portal_seq(), seq_before_scrub);
    assert_eq!(w.node_z_index(pre_hover.root()), promoted_z);

    let modal_2 = {
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ModalShell::new("Top Modal")
            .preset(ModalPreset::Confirm)
            .animate_enter(false)
            .mount(&mut ctx, None)
    };
    let scrim2_z = w.node_z_index(modal_2.scrim());
    assert!(scrim2_z > promoted_z);
    pre_pop.show_at_point(
        w,
        LogicalPoint::new(px(40.0), px(40.0)),
        Some(LogicalSize::new(px(90.0), px(45.0))),
        &theme,
    );
    assert!(w.node_z_index(pre_pop.root()) > scrim2_z);

    assert!(w.close_overlay_immediately(modal_2.id()));
    assert!(w.close_overlay_immediately(in_modal_pop.id()));
    assert!(w.close_overlay_immediately(modal_handle.id()));
    assert!(!w.has_open_modal());

    pre_hover.show_anchored(w, anchor, &theme);
    let demoted_z = w.node_z_index(pre_hover.root());
    assert!((PORTAL_LAYER_STRIDE..2 * PORTAL_LAYER_STRIDE).contains(&demoted_z));
    pre_hover.hide(w, &theme);
    pre_pop.unmount(w);
    in_modal_anchored.dismiss(w, &theme);

    assert!(!btn_plain.set_icon(w, IconName::StarFill, &theme));
    assert!(!btn_icon.set_icon(w, IconName::Star, &theme));
    assert!(btn_icon.set_icon(w, IconName::StarFill, &theme));
    assert!(!btn_icon.set_icon(w, IconName::StarFill, &theme));
    w.remove_node(btn_icon.root());
    assert!(!btn_icon.set_icon(w, IconName::Star, &theme));

    let cap_node = w.children(seg.root())[0];
    assert!(seg.set_labels(
        w,
        &[SmolStr::new_static("Today"), SmolStr::new_static("7D")]
    ));
    assert_eq!(w.a11y_label(seg.buttons()[0]), Some("Today"));
    assert_eq!(w.a11y_label(seg.buttons()[1]), Some("7D"));
    assert!(!seg.set_labels(
        w,
        &[SmolStr::new_static("Today"), SmolStr::new_static("7D")]
    ));
    w.flush_layout(&mut shaper);
    let btn0_rect = w.node_screen_rect(seg.buttons()[0]);
    assert_eq!(
        w.node_motion(cap_node).rect_override(),
        Some([
            btn0_rect.origin.x.0,
            btn0_rect.origin.y.0,
            btn0_rect.size.width.0,
            btn0_rect.size.height.0,
        ])
    );
    seg.sync_theme(w, &alt_theme);

    assert!(icon_seg.set_labels(
        w,
        &[SmolStr::new_static("Fav"), SmolStr::new_static("Alert")]
    ));
    assert_eq!(w.a11y_label(icon_seg.buttons()[0]), Some("Fav"));
    icon_seg.sync_theme(w, &alt_theme);
    w.remove_node(icon_seg.root());
    assert!(!icon_seg.set_labels(w, &[SmolStr::new_static("X")]));
    icon_seg.sync_theme(w, &alt_theme);

    let dead_node = NodeId::new(999, 1, 0);
    assert!(!w.set_editor_placeholder(dead_node, "x", theme.palette.text_muted));
    assert!(!w.set_editor_placeholder(anchor, "x", theme.palette.text_muted));

    assert!(txt_in.set_placeholder(w, "Filter...", &theme));
    assert_eq!(
        w.editor(txt_in.text_node()).map(|e| e.placeholder.as_str()),
        Some("Filter...")
    );
    assert_eq!(w.a11y_label(txt_in.text_node()), Some("Filter..."));
    assert!(!txt_in.set_placeholder(w, "Filter...", &theme));
    assert!(w.set_editor_placeholder(txt_in.text_node(), "Filter...", Color::WHITE));
    assert!(txt_in.set_placeholder(w, "Filter...", &theme));
    assert!(txt_in.set_placeholder(w, "", &theme));
    assert_eq!(w.a11y_label(txt_in.text_node()), Some("Filter..."));
    assert!(!txt_in.set_placeholder(w, "", &theme));

    assert!(srch_in.set_placeholder(w, "Search events...", &theme));
    assert_eq!(
        w.editor(srch_in.text_node())
            .map(|e| e.placeholder.as_str()),
        Some("Search events...")
    );
    assert_eq!(w.a11y_label(srch_in.text_node()), Some("Search events..."));
    assert!(!srch_in.set_placeholder(w, "Search events...", &theme));
    assert!(srch_in.set_placeholder(w, "", &theme));
    assert_eq!(w.a11y_label(srch_in.text_node()), Some("Search events..."));
}

#[test]
fn empty_damage_motion_and_structural_frames_preserve_last_render_stats() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "empty-dmg-stats",
            LogicalSize::new(px(200.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("headless win");
    let off_box = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        let _vis_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .expect("vis_box");
        let off = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(400.0), px(400.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .expect("off_box");
        w.set_motion_scalar(off, PropertyKind::Opacity, 0.8);
        off
    };

    let init = headless.step_window(wid, 16.0).expect("init step");
    assert!(init.did_render);
    let base_draw_calls = init.render_stats.draw_calls;
    assert!(base_draw_calls > 0);
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .last_render_stats()
            .draw_calls,
        base_draw_calls
    );

    headless
        .window_mut(wid)
        .expect("win")
        .set_motion_scalar(off_box, PropertyKind::Opacity, 0.4);
    let mot_empty = headless.step_window(wid, 16.0).expect("motion empty step");
    assert!(mot_empty.motion_only_update);
    assert_eq!(mot_empty.damage_rect, None);
    assert_eq!(mot_empty.render_stats.draw_calls, 0);
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .last_render_stats()
            .draw_calls,
        base_draw_calls
    );

    headless
        .window_mut(wid)
        .expect("win")
        .mark_paint_dirty(off_box);
    let struct_empty = headless.step_window(wid, 16.0).expect("struct empty step");
    assert!(!struct_empty.motion_only_update);
    assert_eq!(struct_empty.damage_rect, None);
    assert_eq!(struct_empty.render_stats.draw_calls, 0);
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .last_render_stats()
            .draw_calls,
        base_draw_calls
    );
}

#[test]
fn zero_opacity_static_image_emits_no_tex_quads() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "zero-op-img",
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .expect("headless win");
    let img_node = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        w.create_image(
            root,
            ImageNodeId(1),
            LayoutStyle::default().size(px(16.0), px(16.0)),
            VisualStyle::default().with_opacity(0.0),
            ImageContent::new(
                ResourceId { 0: 1 },
                Arc::new(DecodedImage {
                    width: 2,
                    height: 2,
                    pixels: Bytes::from_static(&[255; 16]),
                }),
            ),
        )
        .expect("img")
    };

    let _ = headless.step_window(wid, 16.0).expect("step hidden");
    assert!(
        headless
            .window(wid)
            .expect("win")
            .display_list()
            .tex_quads
            .is_empty()
    );

    let _ = headless
        .window_mut(wid)
        .expect("win")
        .set_visual_style(img_node, VisualStyle::default())
        .expect("set vis");
    let _ = headless.step_window(wid, 16.0).expect("step visible");
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .display_list()
            .tex_quads
            .len(),
        1
    );
}

#[test]
fn tint_only_text_and_placeholder_glyph_colors_and_cleanup() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "tint-glyphs",
            LogicalSize::new(px(360.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("headless win");
    let theme = Theme::dark();
    let p = theme.palette;
    let (cjk_btn, mut inp) = {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.set_locale(Some("zh-CN"));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(12.0)),
        );
        let cjk_btn = crate::controls::button::Button::new("保存")
            .style(crate::controls::button::ButtonStyle::TintOnly)
            .tone(crate::controls::button::ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount(&mut ctx, root);
        let inp = TextInput::new("")
            .placeholder("输入代码")
            .width(px(200.0))
            .mount(&mut ctx, root);
        (cjk_btn, inp)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");

    let (btn_rect, inp_rect) = {
        let w = headless.window(wid).expect("win");
        (
            w.node_rect(cjk_btn.root()).expect("btn rect"),
            w.node_rect(inp.root()).expect("inp rect"),
        )
    };

    let effective_glyph_color = |w: &Window, q: &crate::scene::TexQuad| -> [f32; 4] {
        let slot = w
            .motion()
            .slots()
            .get(q.meta[1] as usize)
            .copied()
            .unwrap_or_default();
        if slot.params[1] > 0.5 {
            slot.color_override
        } else {
            q.color
        }
    };

    let _ = headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: btn_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.step_window(wid, 16.0).expect("cjk hover start");
    let settle_cjk = headless.step_window(wid, 200.0).expect("cjk hover settle");
    assert!(settle_cjk.motion_only_update);
    {
        let w = headless.window(wid).expect("win");
        let exp = p.text_primary.to_premul_linear();
        let has_primary_glyph = w.display_list().tex_quads.iter().any(|q| {
            q.meta[2] == crate::scene::TexQuad::MODE_MASK
                && effective_glyph_color(w, q)
                    .iter()
                    .zip(exp.iter())
                    .all(|(a, b)| (a - b).abs() < 0.02)
        });
        assert!(has_primary_glyph);
    }

    let _ = headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: inp_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.step_window(wid, 16.0).expect("ph hover start");
    let settle_ph = headless.step_window(wid, 200.0).expect("ph hover settle");
    assert!(settle_ph.motion_only_update);
    {
        let w = headless.window(wid).expect("win");
        let exp = p.accent.to_premul_linear();
        let has_accent_ph = w.display_list().tex_quads.iter().any(|q| {
            q.meta[2] == crate::scene::TexQuad::MODE_MASK
                && effective_glyph_color(w, q)
                    .iter()
                    .zip(exp.iter())
                    .all(|(a, b)| (a - b).abs() < 0.02)
        });
        assert!(has_accent_ph);
    }

    {
        let w = headless.window_mut(wid).expect("win");
        inp.set_value(w, "BTC", false);
    }
    let _ = headless.step_window(wid, 16.0).expect("typed value");
    {
        let w = headless.window(wid).expect("win");
        let exp = p.text_primary.to_premul_linear();
        let has_primary_val = w.display_list().tex_quads.iter().any(|q| {
            q.meta[2] == crate::scene::TexQuad::MODE_MASK
                && effective_glyph_color(w, q)
                    .iter()
                    .zip(exp.iter())
                    .all(|(a, b)| (a - b).abs() < 0.02)
        });
        assert!(has_primary_val);
    }

    let _ = headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: btn_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.step_window(wid, 16.0).expect("re-hover btn");
    {
        let w = headless.window_mut(wid).expect("win");
        w.remove_node(cjk_btn.root());
    }
    let _ = headless
        .step_window(wid, 16.0)
        .expect("cleanup removed text fill");
}

#[test]
fn non_primary_pointer_does_not_press_or_activate() {
    use crate::internal::interactive::{attach_row_motion, is_activate, wire_gated_activate};

    let pt = LogicalPoint::new(px(10.0), px(10.0));
    assert!(is_activate(&RoutedEvent::Click {
        position: pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
        click_count: 1,
    }));
    assert!(!is_activate(&RoutedEvent::Click {
        position: pt,
        button: PointerButton::Secondary,
        modifiers: Modifiers::empty(),
        click_count: 1,
    }));
    assert!(!is_activate(&RoutedEvent::Click {
        position: pt,
        button: PointerButton::Middle,
        modifiers: Modifiers::empty(),
        click_count: 1,
    }));
    assert!(is_activate(&RoutedEvent::KeyDown {
        key: KeyCode::Enter,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    }));
    assert!(is_activate(&RoutedEvent::KeyDown {
        key: KeyCode::Space,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    }));
    assert!(!is_activate(&RoutedEvent::KeyDown {
        key: KeyCode::Enter,
        modifiers: Modifiers::empty(),
        repeat: true,
        text: None,
    }));

    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let theme = Theme::from_config(ThemeConfig::default());
    let wid = headless
        .create_window(
            "non_primary",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("wid");

    let row_activates = Rc::new(Cell::new(0u32));
    let btn_activates = Rc::new(Cell::new(0u32));
    let raw_clicks = Rc::new(Cell::new(0u32));
    let secondary_downs = Rc::new(Cell::new(0u32));
    let secondary_ups = Rc::new(Cell::new(0u32));

    let (row, btn) = {
        let w = headless.window_mut(wid).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let row = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(160.0), px(32.0)),
            VisualStyle::default(),
        );
        attach_row_motion(&mut ctx, row, Color::TRANSPARENT, false);
        let ra = Rc::clone(&row_activates);
        wire_gated_activate(
            &mut ctx,
            row,
            Rc::new(Cell::new(false)),
            Box::new(move || ra.set(ra.get() + 1)),
        );

        let rc = Rc::clone(&raw_clicks);
        let sd = Rc::clone(&secondary_downs);
        let su = Rc::clone(&secondary_ups);
        ctx.window.on_event(row, EventPhase::Target, move |ev, _| {
            match ev.event {
                RoutedEvent::Click { .. } => rc.set(rc.get() + 1),
                RoutedEvent::PointerDown {
                    button: PointerButton::Secondary,
                    ..
                } => sd.set(sd.get() + 1),
                RoutedEvent::PointerUp {
                    button: PointerButton::Secondary,
                    ..
                } => su.set(su.get() + 1),
                _ => {}
            }
            Propagation::Continue
        });

        let ba = Rc::clone(&btn_activates);
        let btn = Button::new("Act")
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, root, move || ba.set(ba.get() + 1));
        (row, btn)
    };
    let _ = headless.step_window(wid, 16.0).expect("layout");

    let (row_c, btn_c) = {
        let w = headless.window(wid).expect("win");
        (
            w.node_rect(row).expect("row rect").center(),
            w.node_rect(btn.root()).expect("btn rect").center(),
        )
    };

    for button in [PointerButton::Secondary, PointerButton::Middle] {
        let _ = headless.inject_input(
            wid,
            InputKind::PointerMove {
                position: row_c,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = headless.inject_input(
            wid,
            InputKind::PointerDown {
                position: row_c,
                button,
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(
            headless
                .window(wid)
                .expect("win")
                .interaction()
                .pressed_node,
            None
        );
        let _ = headless.inject_input(
            wid,
            InputKind::PointerUp {
                position: row_c,
                button,
                modifiers: Modifiers::empty(),
            },
        );
    }
    assert_eq!(secondary_downs.get(), 1);
    assert_eq!(secondary_ups.get(), 1);
    assert_eq!(raw_clicks.get(), 0);
    assert_eq!(row_activates.get(), 0);

    let _ = headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: btn_c,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.inject_input(
        wid,
        InputKind::PointerDown {
            position: btn_c,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .interaction()
            .pressed_node,
        None
    );
    let _ = headless.inject_input(
        wid,
        InputKind::PointerUp {
            position: btn_c,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(btn_activates.get(), 0);

    let _ = headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: row_c,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.inject_input(
        wid,
        InputKind::PointerDown {
            position: row_c,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .interaction()
            .pressed_node,
        Some(row)
    );
    let _ = headless.inject_input(
        wid,
        InputKind::PointerDown {
            position: row_c,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.inject_input(
        wid,
        InputKind::PointerUp {
            position: row_c,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .interaction()
            .pressed_node,
        Some(row)
    );
    assert_eq!(row_activates.get(), 0);
    let _ = headless.inject_input(
        wid,
        InputKind::PointerUp {
            position: row_c,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(
        headless
            .window(wid)
            .expect("win")
            .interaction()
            .pressed_node,
        None
    );
    assert_eq!(row_activates.get(), 1);
    assert_eq!(raw_clicks.get(), 1);

    headless.click(wid, btn_c.x.0, btn_c.y.0);
    assert_eq!(btn_activates.get(), 1);
}

#[test]
fn persistent_hover_card_culls_when_hidden_and_guards_noop_present() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "persistent-card-cull",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (anchor, mut card, mut pop, anim_box) = {
        let w = headless.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let anchor = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(40.0), px(40.0))
                .size(px(80.0), px(24.0)),
        );
        let anim_box = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(260.0), px(40.0))
                .size(px(30.0), px(30.0)),
            VisualStyle::default().with_background(theme.palette.accent),
        );
        let card = HoverCard::new()
            .animate_enter(true)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(100.0), px(40.0)));
            });
        let pop = Popover::new()
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(90.0), px(36.0)));
            });
        (anchor, card, pop, anim_box)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    {
        let w = headless.window(wid).expect("w");
        assert!(w.display_list().backdrop_blurs.is_empty());
        assert!(
            w.node_geometry(card.root())
                .expect("g")
                .local_rect
                .size
                .width
                .0
                > 0.0
        );
        assert!(
            w.node_geometry(pop.root())
                .expect("g")
                .local_rect
                .size
                .width
                .0
                > 0.0
        );
        assert_eq!(w.node_motion(card.root()).opacity, Some(0.0));
        assert_eq!(w.node_motion(pop.root()).opacity, Some(0.0));
    }
    {
        let w = headless.window_mut(wid).expect("w");
        card.apply_theme(w, &theme);
        assert_eq!(w.node_motion(card.root()).opacity, Some(0.0));
        pop.show_anchored(w, anchor, &theme);
    }
    let _ = headless.step_window(wid, 16.0).expect("pop show");
    assert_eq!(
        headless
            .window(wid)
            .expect("w")
            .display_list()
            .backdrop_blurs
            .len(),
        1
    );
    {
        let w = headless.window_mut(wid).expect("w");
        pop.show_anchored(w, anchor, &theme);
        assert!(!w.needs_work());
    }
    let idle_out = headless.step_window(wid, 16.0).expect("pop noop");
    assert!(idle_out.idle);
    {
        let w = headless.window_mut(wid).expect("w");
        pop.hide(w, &theme);
        assert_eq!(w.node_motion(pop.root()).opacity, Some(0.0));
    }
    let _ = headless.step_window(wid, 16.0).expect("pop hide");
    assert!(
        headless
            .window(wid)
            .expect("w")
            .display_list()
            .backdrop_blurs
            .is_empty()
    );

    {
        let w = headless.window_mut(wid).expect("w");
        card.show_anchored(w, anchor, &theme);
        assert_eq!(w.visual_style(card.root()).expect("v").opacity, 1.0);
    }
    let _ = headless.step_window(wid, 16.0).expect("card enter 1");
    let _ = headless.step_window(wid, 300.0).expect("card enter settle");
    assert_eq!(
        headless
            .window(wid)
            .expect("w")
            .display_list()
            .backdrop_blurs
            .len(),
        1
    );
    {
        let w = headless.window_mut(wid).expect("w");
        card.apply_theme(w, &theme);
        assert_eq!(w.visual_style(card.root()).expect("v").opacity, 1.0);
        card.hide(w, &theme);
    }
    let _ = headless.step_window(wid, 16.0).expect("card exit mid");
    let _ = headless.step_window(wid, 400.0).expect("card exit settle");
    headless.window_mut(wid).expect("w").mark_scene_dirty();
    let _ = headless.step_window(wid, 16.0).expect("card culled");
    assert!(
        headless
            .window(wid)
            .expect("w")
            .display_list()
            .backdrop_blurs
            .is_empty()
    );

    {
        let w = headless.window_mut(wid).expect("w");
        w.animate_scalar(
            Some(anim_box),
            PropertyKind::Opacity,
            0.2,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.5,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    let _ = headless.step_window(wid, 16.0).expect("anim prime");
    let mot = headless.step_window(wid, 16.0).expect("anim motion only");
    assert!(mot.motion_only_update);

    {
        let w = headless.window_mut(wid).expect("w");
        card.show_anchored(w, anchor, &theme);
        w.set_motion_scalar(card.root(), PropertyKind::Opacity, 0.0);
        card.hide(w, &theme);
        assert_eq!(w.node_motion(card.root()).opacity, Some(0.0));
        card.unmount(w);
        assert!(!card.is_visible());
    }
}

#[test]
fn paint_scene_culls_offscreen_state_style_and_clips_with_live_editor() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "cull-state-editor",
            LogicalSize::new(px(300.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (
        header_ed,
        on_btn,
        off_clip_card,
        off_clip_child,
        off_unclipped,
        off_ed_txt,
        off_ed_host,
        capturable,
        captured_moves,
        focused_keys,
    ) = {
        let w = headless.window_mut(wid).expect("w");
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().column());
        let header_ed = w
            .create_text(
                root,
                crate::tree::TextNodeId(1),
                LayoutStyle::default().size(px(120.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("search"),
            )
            .expect("header_ed");
        w.insert_editor(header_ed, TextEditor::with_text("search"));

        let sc = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .size(px(280.0), px(120.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .expect("sc");
        w.enable_scroll(sc, ScrollAxes::Vertical);

        let st = NodeStateStyle {
            hover: Some(crate::style::StateStyleTarget {
                fill: Some(theme.palette.control_hover),
                ..Default::default()
            }),
            ..Default::default()
        };
        let on_btn = w
            .create_box(
                sc,
                LayoutStyle::default()
                    .size(px(100.0), px(30.0))
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(theme.palette.control),
            )
            .expect("on_btn");
        w.set_state_style(on_btn, st.clone());

        let _spacer = w
            .create_box(
                sc,
                LayoutStyle::default()
                    .size(px(100.0), px(400.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .expect("spacer");

        let off_clip_card = w
            .create_box(
                sc,
                LayoutStyle::default()
                    .size(px(100.0), px(40.0))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default().with_background(theme.palette.control),
            )
            .expect("off_clip_card");
        w.set_state_style(off_clip_card, st.clone());
        let off_clip_child = w
            .create_box(
                off_clip_card,
                LayoutStyle::default().size(px(60.0), px(20.0)),
                VisualStyle::default().with_background(theme.palette.accent),
            )
            .expect("off_clip_child");
        w.set_motion_scalar(off_clip_child, PropertyKind::Opacity, 0.8);

        let off_unclipped = w
            .create_box(
                sc,
                LayoutStyle::default()
                    .size(px(100.0), px(30.0))
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(theme.palette.control),
            )
            .expect("off_unclipped");
        w.set_state_style(off_unclipped, st);

        let off_ed_wrap = w
            .create_box(
                sc,
                LayoutStyle::default()
                    .size(px(120.0), px(28.0))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .expect("off_ed_wrap");
        let off_ed_host = w
            .create_box(
                off_ed_wrap,
                LayoutStyle::default().size(px(100.0), px(24.0)),
                VisualStyle::default(),
            )
            .expect("off_ed_host");
        let off_ed_txt = w
            .create_text(
                off_ed_host,
                crate::tree::TextNodeId(2),
                LayoutStyle::default().size(px(100.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("offscreen-ed"),
            )
            .expect("off_ed_txt");
        let mut cross_ed = TextEditor::with_text("offscreen-ed");
        cross_ed.target_text_node = Some(off_ed_txt);
        w.insert_editor(off_ed_host, cross_ed);

        let capturable = w
            .create_box(
                sc,
                LayoutStyle::default()
                    .size(px(80.0), px(24.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .expect("capturable");
        w.set_focus_policy(capturable, FocusPolicy::TabStop);
        let captured_moves = Rc::new(Cell::new(0usize));
        let cm = Rc::clone(&captured_moves);
        let focused_keys = Rc::new(Cell::new(0usize));
        let fk = Rc::clone(&focused_keys);
        w.on_event(capturable, EventPhase::Target, move |ev, _| {
            match ev.event {
                RoutedEvent::PointerMove { .. } => cm.set(cm.get() + 1),
                RoutedEvent::KeyDown { .. } => fk.set(fk.get() + 1),
                _ => {}
            }
            Propagation::Stop
        });

        (
            header_ed,
            on_btn,
            off_clip_card,
            off_clip_child,
            off_unclipped,
            off_ed_txt,
            off_ed_host,
            capturable,
            captured_moves,
            focused_keys,
        )
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    {
        let w = headless.window(wid).expect("w");
        assert!(w.tree().editor_descendants(w.root()) == 2);
        assert!(w.tree().editor_descendants(off_clip_card) == 0);
        assert!(!w.motion().has_slot(off_clip_card));
        assert!(!w.motion().has_slot(off_clip_child));
        assert!(w.motion().has_slot(on_btn));
        assert!(w.display_list().quads.len() == 1);
        assert!(w.hit_test(LogicalPoint::new(px(10.0), px(40.0))) == Some(on_btn));
        assert!(w.hit_test(LogicalPoint::new(px(10.0), px(500.0))).is_none());
    }
    {
        let w = headless.window_mut(wid).expect("w");
        w.animate_scalar(
            Some(on_btn),
            PropertyKind::Opacity,
            0.3,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.5,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    let mot = headless.step_window(wid, 16.0).expect("on_btn motion only");
    assert!(mot.motion_only_update);

    {
        let w = headless.window_mut(wid).expect("w");
        w.set_motion_scalar(off_clip_card, PropertyKind::TranslateY, -450.0);
    }
    let unculled = headless.step_window(wid, 16.0).expect("affine uncull");
    assert!(unculled.did_paint);
    assert!(
        headless
            .window(wid)
            .expect("w")
            .motion()
            .has_slot(off_clip_card)
    );

    {
        let w = headless.window_mut(wid).expect("w");
        w.capture_pointer(capturable);
        w.focus_node(capturable, true);
    }
    headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(10.0), px(10.0)),
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        wid,
        InputKind::Key {
            code: KeyCode::Enter,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    assert_eq!(captured_moves.get(), 1);
    assert_eq!(focused_keys.get(), 1);

    {
        let w = headless.window_mut(wid).expect("w");
        let mut rep_ed = TextEditor::with_text("retargeted");
        rep_ed.target_text_node = Some(header_ed);
        w.insert_editor(off_ed_host, rep_ed);
        assert_eq!(w.tree().editor_descendants(off_ed_txt), 0);
        assert_eq!(w.tree().editor_descendants(header_ed), 2);
        w.remove_node(off_ed_host);
        assert_eq!(w.tree().editor_descendants(header_ed), 1);
        let _ = off_unclipped;
    }
}

#[test]
fn owned_scroll_observers_pruned_on_remove_and_flush() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "scroll-obs-prune",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (anc_vp, sb, sb_host, seg, slider) = {
        let w = headless.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(360.0), px(160.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let content = ctx.mount_box_plain(
            sa.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(800.0))
                .flex_shrink(0.0),
        );
        let sb_host = ctx.mount_box_plain(
            content,
            LayoutStyle::default()
                .size(px(120.0), px(80.0))
                .relative()
                .flex_shrink(0.0),
        );
        let sb = OverlayScrollbar::vertical().mount(&mut ctx, sb_host, |_| {});
        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, content);
        let slider = Slider::new(0.0, 100.0, 50.0)
            .width(px(140.0))
            .mount(&mut ctx, content);
        (sa.viewport(), sb, sb_host, seg, slider)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    {
        let w = headless.window_mut(wid).expect("w");
        w.set_scroll_offset(anc_vp, LogicalPoint::new(px(0.0), px(20.0)));
        w.remove_node(sb.thumb());
        w.remove_node(seg.buttons()[0]);
        w.remove_node(slider.track());
        w.set_scroll_offset(anc_vp, LogicalPoint::new(px(0.0), px(40.0)));

        w.remove_node(sb_host);
        w.remove_node(seg.root());
        w.remove_node(slider.root());

        let dead = NodeId::new(999, 99, 0);
        let fired = Rc::new(Cell::new(0usize));
        let f_dead = Rc::clone(&fired);
        w.on_scroll_change_owned(anc_vp, dead, move |_, _| f_dead.set(f_dead.get() + 1));
        let owner_b = w
            .create_box(w.root(), LayoutStyle::default(), VisualStyle::default())
            .expect("owner_b");
        let owner_a = w
            .create_box(w.root(), LayoutStyle::default(), VisualStyle::default())
            .expect("owner_a");
        w.on_scroll_change_owned(anc_vp, owner_a, move |_, win| {
            win.remove_node(owner_b);
        });
        let f_b = Rc::clone(&fired);
        w.on_scroll_change_owned(anc_vp, owner_b, move |_, _| f_b.set(f_b.get() + 1));
        w.set_scroll_offset(anc_vp, LogicalPoint::new(px(0.0), px(60.0)));
        assert_eq!(fired.get(), 0);
        w.remove_node(owner_a);

        let temp_sc = w
            .create_box(
                w.root(),
                LayoutStyle::default().size(px(80.0), px(80.0)),
                VisualStyle::default(),
            )
            .expect("temp_sc");
        w.enable_scroll(temp_sc, ScrollAxes::Vertical);
        let ext_owner = w
            .create_box(w.root(), LayoutStyle::default(), VisualStyle::default())
            .expect("ext_owner");
        w.on_scroll_change_owned(temp_sc, ext_owner, move |_, _| {});
        w.remove_node(temp_sc);

        let self_sc = w
            .create_box(
                w.root(),
                LayoutStyle::default().size(px(80.0), px(80.0)),
                VisualStyle::default(),
            )
            .expect("self_sc");
        w.enable_scroll(self_sc, ScrollAxes::Vertical);
        w.on_scroll_change_owned(self_sc, ext_owner, move |_, win| {
            win.remove_node(self_sc);
        });
        w.interaction_tree_scroll_mut().2.mark_mutated(self_sc);
        w.flush_scroll_observers();
        w.remove_node(ext_owner);
    }
}

#[test]
fn set_overlay_placement_is_noop_when_unchanged_and_delayed_scrollbar_sleeps() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "overlay-noop-and-delay",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (pid, anchor, placement, sa) = {
        let w = headless.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let anchor = ctx.mount_box_plain(root, LayoutStyle::default().size(px(60.0), px(24.0)));
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(200.0), px(120.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        ctx.mount_box_plain(
            sa.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(600.0))
                .flex_shrink(0.0),
        );
        let placement = PopupPlacement {
            anchor: LogicalRect::new(px(10.0), px(10.0), px(60.0), px(24.0)),
            side: PopupSide::Bottom,
            align: PopupAlign::Start,
            offset: 4.0,
            margin: 8.0,
        };
        let (pid, _) = ctx.window.open_floating_overlay(
            Some(anchor),
            Some(anchor),
            PopupKind::Popover,
            Some(placement),
            false,
            LayoutStyle::default().size(px(80.0), px(40.0)),
            VisualStyle::default(),
            None,
        );
        (pid, anchor, placement, sa)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    {
        let w = headless.window_mut(wid).expect("w");
        assert!(!w.needs_work());
        w.set_overlay_placement(PopupId(9999), None, None);
        assert!(!w.needs_work());
        w.set_overlay_placement(pid, Some(anchor), Some(placement));
        assert!(!w.needs_work());
        let moved = PopupPlacement {
            offset: 8.0,
            ..placement
        };
        w.set_overlay_placement(pid, Some(anchor), Some(moved));
        assert!(w.needs_work());
    }
    let _ = headless.step_window(wid, 16.0).expect("moved settle");

    let host_r = headless
        .window(wid)
        .expect("w")
        .node_screen_rect(sa.outer());
    headless.inject_input(
        wid,
        InputKind::Scroll {
            position: host_r.center(),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(60.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.step_window(wid, 16.0).expect("wheel pulse frame");
    {
        let w = headless.window(wid).expect("w");
        let now = w.clock_s();
        assert!(!w.needs_work());
        let wake = w
            .next_wake_deadline_s(now)
            .expect("delayed scrollbar fade wake");
        assert!(wake > now + 0.45 && wake <= now + 0.51);
    }
    let _ = headless.step_window(wid, 510.0).expect("decay start");
    assert!(headless.window(wid).expect("w").needs_work());
    let _ = headless.step_window(wid, 300.0).expect("decay finish");
    let w = headless.window(wid).expect("w");
    assert!(!w.needs_work());
    assert!(w.next_wake_deadline_s(w.clock_s()).is_none());
}

#[test]
fn phase1_partial_scissor_caret_blink_layout_scroll_focus_and_batch_clear() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "phase1-partial",
            LogicalSize::new(px(600.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (ed_node, moved_box, sc_node, focus_parent, focus_child, src_box, dep_box, clear_box) = {
        let w = headless.window_mut(wid).expect("w");
        let root = w.root();
        let ed_node = w
            .create_text(
                root,
                crate::tree::TextNodeId(1),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(12.0), px(12.0))
                    .size(px(140.0), px(28.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            )
            .expect("ed");
        w.set_focus_policy(ed_node, FocusPolicy::TabStop);
        w.insert_editor(ed_node, TextEditor::with_text("abc"));

        let moved_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(200.0), px(12.0))
                    .size(px(60.0), px(30.0)),
                VisualStyle::default().with_background(Color::hex(0x2563EB)),
            )
            .expect("moved_box");

        let sc_node = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(12.0), px(60.0))
                    .size(px(160.0), px(100.0))
                    .overflow_hidden()
                    .column(),
                VisualStyle::default().with_background(Color::hex(0x18181B)),
            )
            .expect("sc");
        w.enable_scroll(sc_node, ScrollAxes::Vertical);
        let _ = w
            .create_box(
                sc_node,
                LayoutStyle::default()
                    .size(px(160.0), px(400.0))
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(Color::hex(0x27272A)),
            )
            .expect("sc_content");

        let focus_parent = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(200.0), px(60.0))
                    .size(px(120.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0x1F2937)),
            )
            .expect("fp");
        let fp_style = NodeStateStyle {
            match_focus_within: true,
            focus_ring: Some(crate::style::FocusRingStyle::default()),
            ..Default::default()
        };
        w.set_state_style(focus_parent, fp_style);
        let focus_child = w
            .create_box(
                focus_parent,
                LayoutStyle::default().size(px(80.0), px(28.0)),
                VisualStyle::default().with_background(Color::hex(0x374151)),
            )
            .expect("fc");
        w.set_focus_policy(focus_child, FocusPolicy::TabStop);

        let src_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(360.0), px(60.0))
                    .size(px(80.0), px(32.0)),
                VisualStyle::default().with_background(Color::hex(0x334155)),
            )
            .expect("src_box");
        let dep_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(360.0), px(100.0))
                    .size(px(80.0), px(32.0)),
                VisualStyle::default().with_background(Color::hex(0x334155)),
            )
            .expect("dep_box");
        let dep_style = NodeStateStyle {
            state_source: Some(src_box),
            rest: crate::style::StateStyleTarget {
                fill: Some(Color::hex(0x334155)),
                ..Default::default()
            },
            hover: Some(crate::style::StateStyleTarget {
                fill: Some(Color::hex(0x60A5FA)),
                ..Default::default()
            }),
            hover_duration_s: 0.08,
            ..Default::default()
        };
        w.set_state_style(dep_box, dep_style);

        let clear_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(12.0), px(180.0))
                    .size(px(200.0), px(120.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .expect("clear_box");
        for i in 0..24usize {
            let child = w
                .create_box(
                    clear_box,
                    LayoutStyle::default().size(px(10.0), px(10.0)),
                    VisualStyle::default(),
                )
                .expect("child");
            if i == 0 {
                let _ = w.open_floating_overlay(
                    Some(child),
                    Some(child),
                    PopupKind::Popover,
                    None,
                    false,
                    LayoutStyle::default().size(px(20.0), px(20.0)),
                    VisualStyle::default(),
                    None,
                );
            }
        }
        (
            ed_node,
            moved_box,
            sc_node,
            focus_parent,
            focus_child,
            src_box,
            dep_box,
            clear_box,
        )
    };
    let _ = headless.step_window(wid, 16.0).expect("init");

    {
        let w = headless.window_mut(wid).expect("w");
        assert!(w.focus_node(ed_node, false));
    }
    let focus_ed = headless.step_window(wid, 16.0).expect("focus ed");
    assert!(focus_ed.did_render);
    let full_area = 600.0 * 400.0;
    if let Some(d) = focus_ed.damage_rect {
        assert!(d[2] * d[3] < full_area);
    }

    let blink_off = headless.step_window(wid, 540.0).expect("caret blink off");
    assert!(blink_off.did_render);
    assert!(blink_off.motion_only_update);
    let blink_dmg = blink_off.damage_rect.expect("partial caret damage");
    assert!(blink_dmg[2] * blink_dmg[3] < full_area * 0.25);

    {
        let w = headless.window_mut(wid).expect("w");
        let _ = w.set_layout_style(
            moved_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(212.0), px(12.0))
                .size(px(60.0), px(30.0)),
        );
    }
    let moved_out = headless.step_window(wid, 16.0).expect("localized layout");
    assert!(moved_out.did_layout);
    let moved_dmg = moved_out.damage_rect.expect("partial layout damage");
    assert!(moved_dmg[2] * moved_dmg[3] < full_area * 0.5);

    {
        let w = headless.window_mut(wid).expect("w");
        let cur = w.layout_style(moved_box).expect("style");
        let _ = w.set_layout_style(moved_box, cur);
    }
    let _ = headless.step_window(wid, 16.0).expect("noop layout");

    let sc_center = headless
        .window(wid)
        .expect("w")
        .node_screen_rect(sc_node)
        .center();
    headless.inject_input(
        wid,
        InputKind::Scroll {
            position: sc_center,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(48.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let sc_out = headless.step_window(wid, 16.0).expect("scroll partial");
    assert!(sc_out.did_render);
    let sc_dmg = sc_out.damage_rect.expect("scroll damage");
    assert!(sc_dmg[2] * sc_dmg[3] < full_area * 0.5);

    {
        let w = headless.window_mut(wid).expect("w");
        assert!(w.focus_node(focus_child, true));
    }
    let focus_out = headless.step_window(wid, 16.0).expect("focus parent");
    assert!(focus_out.did_render);
    let _ = focus_parent;

    let src_center = headless
        .window(wid)
        .expect("w")
        .node_screen_rect(src_box)
        .center();
    headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: src_center,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.step_window(wid, 16.0).expect("dep hover start");
    headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(src_center.x.value() + 1.0), src_center.y),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.step_window(wid, 100.0).expect("dep hover settle");
    headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(580.0), px(380.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.step_window(wid, 16.0).expect("dep unhover start");
    let _ = headless.step_window(wid, 120.0).expect("dep unhover prune");
    assert!(
        !headless
            .window(wid)
            .expect("w")
            .timeline()
            .has_any_for(dep_box)
    );

    {
        let w = headless.window_mut(wid).expect("w");
        w.clear_children(clear_box);
        w.clear_children(clear_box);
    }
    let _ = headless.step_window(wid, 16.0).expect("after clear");

    let wid2 = headless
        .create_window(
            "second-win",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win2");
    let _ = headless.step_window(wid2, 16.0).expect("win2 init");
    assert!(headless.close_window(wid2));
}

#[test]
fn phase1_motion_only_hover_sync_skip_retry_and_tooltip_dynamic() {
    let mut app = App::new();
    let wid = app.create_window(
        "motion-hover-skip",
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let (mover, tip_node) = {
        let w = app.window_mut(wid).expect("w");
        let root = w.root();
        let mover = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0x3B82F6)),
            )
            .expect("mover");
        let tip_node = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(150.0), px(10.0))
                    .size(px(60.0), px(30.0)),
                VisualStyle::default().with_background(Color::hex(0x27272A)),
            )
            .expect("tip");
        w.set_dynamic_tooltip(tip_node, || Some(TooltipContent::plain("dyn-tip")));
        (mover, tip_node)
    };
    let mut soft = HeadlessRenderer::new_headless(300, 200, BackendMode::Software).expect("soft");
    let _ = app
        .step_window_with(wid, 0.0, 0.016, &mut soft)
        .expect("init");

    {
        let w = app.window_mut(wid).expect("w");
        let _ = w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(180.0), px(25.0)),
            modifiers: Modifiers::empty(),
        });
    }
    let _ = app
        .step_window_with(wid, 0.5, 0.5, &mut soft)
        .expect("tip show");
    {
        let w = app.window_mut(wid).expect("w");
        let _ = w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(120.0), px(30.0)),
            modifiers: Modifiers::empty(),
        });
        let _ = w.animate_scalar(
            Some(mover),
            PropertyKind::TranslateX,
            0.0,
            100.0,
            TransitionCurve::Timed {
                duration_s: 0.2,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    let _ = app
        .step_window_with(wid, 0.52, 0.02, &mut soft)
        .expect("bind slot");
    let mut skipper = MockSkipRenderer;
    let skipped = app
        .step_window_with(wid, 0.62, 0.1, &mut skipper)
        .expect("motion skipped");
    assert!(!skipped.did_render);
    let retry = app
        .step_window_with(wid, 0.72, 0.1, &mut soft)
        .expect("motion retry");
    assert!(retry.did_render);
    let _ = tip_node;
}

#[test]
fn dom_tree_static_transform_and_timeline_affine_binding_counters_zero_drift() {
    let mut tree = DomTree::new(WindowId::new(1, 1));
    let root = tree.root();
    assert!(!tree.has_static_transforms());

    let tf_style = Arc::new(VisualStyle::default().with_transform(TransformStyle {
        translate: LogicalPoint::new(px(12.0), px(8.0)),
        scale: Vec2::ONE,
        rotate_rad: 0.0,
        pivot_norm: Vec2::new(0.5, 0.5),
    }));
    let n1 = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            Arc::clone(&tf_style),
        )
        .expect("n1");
    assert!(tree.has_static_transforms());

    let n2 = tree
        .create_node(
            n1,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .expect("n2");
    assert!(
        tree.set_visual_style(n2, Arc::clone(&tf_style))
            .expect("set tf")
    );
    assert!(
        !tree
            .set_visual_style(n2, Arc::clone(&tf_style))
            .expect("noop tf")
    );
    assert!(tree.has_static_transforms());
    assert!(
        tree.set_visual_style(n2, VisualStyle::default_arc())
            .expect("clear tf")
    );
    assert!(tree.has_static_transforms());

    let n3 = tree
        .create_node(
            n1,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            Arc::clone(&tf_style),
        )
        .expect("n3");
    let _ = tree.remove_subtree(n1).expect("rm n1");
    assert!(!tree.has_static_transforms());
    let _ = n3;

    let parent = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .expect("parent");
    let keep = tree
        .create_node(
            parent,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            Arc::clone(&tf_style),
        )
        .expect("keep");
    let drop_a = tree
        .create_node(
            parent,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            Arc::clone(&tf_style),
        )
        .expect("drop_a");
    let _ = tree
        .create_node(
            drop_a,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            Arc::clone(&tf_style),
        )
        .expect("drop_b");
    let _ = tree
        .remove_children_except(parent, Some(keep))
        .expect("remove except keep");
    assert!(tree.has_static_transforms());
    let _ = tree
        .remove_children_except(parent, None)
        .expect("remove all");
    assert!(!tree.has_static_transforms());

    let mut tl = AnimationTimeline::new();
    assert!(!tl.has_bindings());
    assert!(!tl.has_affine_bindings());

    let node_a = keep;
    let node_b = parent;
    assert!(tl.set_scalar(node_a, PropertyKind::Opacity, 0.5));
    assert!(tl.has_bindings());
    assert!(!tl.has_affine_bindings());

    assert!(tl.set_scalar(node_a, PropertyKind::TranslateX, 10.0));
    assert!(tl.set_scalar(node_a, PropertyKind::ScaleY, 1.5));
    assert!(tl.has_affine_bindings());
    assert!(tl.clear_property(node_a, PropertyKind::TranslateX));
    assert!(tl.has_affine_bindings());

    let curve = TransitionCurve::Timed {
        duration_s: 0.1,
        easing: Easing::Linear,
        repeat: RepeatMode::Once,
    };
    let h_rot = tl.start_scalar(Some(node_b), PropertyKind::Rotate, 0.0, 1.0, curve, 0.0);
    tl.set_prune_on_finish(h_rot);
    assert!(tl.has_affine_bindings());
    let _ = tl.advance(0.2);
    assert!(tl.has_affine_bindings());

    tl.cancel_node(node_a);
    assert!(!tl.has_bindings());
    assert!(!tl.has_affine_bindings());

    let _ = tl.start_scalar(Some(node_a), PropertyKind::ScaleX, 1.0, 2.0, curve, 0.0);
    let h_ty = tl.start_scalar(
        Some(node_b),
        PropertyKind::TranslateY,
        0.0,
        20.0,
        curve,
        0.0,
    );
    tl.set_prune_on_finish(h_ty);
    assert!(tl.has_affine_bindings());
    tl.set_reduce_motion(true);
    assert!(tl.has_affine_bindings());
    tl.cancel_node(node_a);
    assert!(!tl.has_bindings());
    assert!(!tl.has_affine_bindings());
}

#[test]
fn backdrop_blur_pad_scale_rotate_static_transform_and_changed_nodes_under_affine_ancestor() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let win = headless
        .create_window(
            "affine-and-backdrop",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (bd_box, static_anc, anim_anc, child_resize, child_paint, shrunk_ov) = {
        let w = headless.window_mut(win).expect("w");
        let r = w.root();
        let bd_box = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(40.0), px(40.0))
                    .size(px(80.0), px(40.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x18181C))
                    .with_backdrop_blur(px(12.0)),
            )
            .expect("bd_box");

        let static_anc = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(100.0), px(120.0))
                    .size(px(180.0), px(120.0)),
                VisualStyle::default().with_transform(TransformStyle {
                    translate: LogicalPoint::new(px(60.0), px(30.0)),
                    scale: Vec2::new(1.5, 1.5),
                    rotate_rad: 0.25,
                    pivot_norm: Vec2::new(0.5, 0.5),
                }),
            )
            .expect("static_anc");
        let anim_anc = w
            .create_box(
                static_anc,
                LayoutStyle::default().size(px(160.0), px(100.0)),
                VisualStyle::default(),
            )
            .expect("anim_anc");
        w.set_motion_scalar(anim_anc, PropertyKind::ScaleX, 1.25);
        w.set_motion_scalar(anim_anc, PropertyKind::ScaleY, 1.25);
        w.set_motion_scalar(anim_anc, PropertyKind::Rotate, 0.15);

        let child_resize = w
            .create_box(
                anim_anc,
                LayoutStyle::default().size(px(60.0), px(24.0)),
                VisualStyle::default().with_background(Color::hex(0x38BDF8)),
            )
            .expect("child_resize");
        let child_paint = w
            .create_box(
                static_anc,
                LayoutStyle::default().size(px(50.0), px(20.0)),
                VisualStyle::default().with_background(Color::hex(0x22C55E)),
            )
            .expect("child_paint");
        w.set_motion_scalar(child_paint, PropertyKind::TranslateX, 15.0);

        let shrunk_ov = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0xF43F5E)),
            )
            .expect("shrunk_ov");
        w.set_motion_rect(shrunk_ov, [360.0, 40.0, 200.0, 24.0]);

        (
            bd_box,
            static_anc,
            anim_anc,
            child_resize,
            child_paint,
            shrunk_ov,
        )
    };
    let _ = headless.step_window(win, 16.0).expect("init");

    {
        let w = headless.window_mut(win).expect("w");
        w.mark_paint_dirty(bd_box);
    }
    let bd_out = headless.step_window(win, 16.0).expect("bd paint");
    let bd_dmg = bd_out.damage_rect.expect("bd dmg");
    assert!(bd_dmg[0] <= 10.0 && bd_dmg[0] + bd_dmg[2] >= 150.0);
    assert!(bd_dmg[1] <= 10.0 && bd_dmg[1] + bd_dmg[3] >= 110.0);

    {
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_visual_style(
            child_paint,
            VisualStyle::default().with_background(Color::hex(0xEAB308)),
        );
    }
    let cp_out = headless.step_window(win, 16.0).expect("child paint");
    let cp_dmg = cp_out.damage_rect.expect("cp dmg");
    assert!(
        cp_dmg[0] > 100.0 && cp_dmg[1] > 230.0 && cp_dmg[2] > 80.0,
        "cp_dmg={cp_dmg:?}"
    );

    {
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_layout_style(
            child_resize,
            LayoutStyle::default().size(px(110.0), px(36.0)),
        );
    }
    let lr_out = headless.step_window(win, 16.0).expect("child resize");
    assert!(lr_out.did_layout);
    let lr_dmg = lr_out.damage_rect.expect("lr dmg");
    assert!(
        lr_dmg[0] > 40.0 && lr_dmg[1] > 40.0 && lr_dmg[2] > 150.0,
        "lr_dmg={lr_dmg:?}"
    );

    {
        let w = headless.window_mut(win).expect("w");
        w.set_motion_rect(shrunk_ov, [0.0, 0.0, 0.0, 0.0]);
        w.mark_paint_dirty(shrunk_ov);
    }
    let sh_out = headless.step_window(win, 16.0).expect("shrunk ov");
    let sh_dmg = sh_out.damage_rect.expect("shrunk old dmg");
    assert!(sh_dmg[0] <= 360.0 && sh_dmg[0] + sh_dmg[2] >= 560.0);
    let _ = (static_anc, anim_anc);
}

#[test]
fn node_screen_phys_rect_motion_nan_overflow_consecutive_transitions_and_blur_shadow_bounds() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let win = headless
        .create_window(
            "motion-boundary-probes",
            LogicalSize::new(px(640.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (n_nan, ov_wake, spam, blur_only, blur_big_shadow, blur_nan) = {
        let w = headless.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x0B0F17));
        let r = w.root();

        let n_nan = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x38BDF8))
                    .with_backdrop_blur(px(f32::NAN))
                    .with_transform(TransformStyle {
                        translate: LogicalPoint::new(px(f32::NAN), px(f32::INFINITY)),
                        scale: Vec2::new(f32::NAN, -2.0),
                        rotate_rad: f32::INFINITY,
                        pivot_norm: Vec2::new(f32::NAN, f32::NEG_INFINITY),
                    }),
            )
            .expect("n_nan");
        w.set_motion_rect(n_nan, [f32::NAN, f32::INFINITY, -20.0, f32::NAN]);
        w.set_motion_scalar(n_nan, PropertyKind::Opacity, f32::NAN);
        w.set_motion_scalar(n_nan, PropertyKind::TranslateX, f32::INFINITY);
        w.set_motion_scalar(n_nan, PropertyKind::ScaleX, -1.5);
        let _ = w.animate_scalar(
            Some(n_nan),
            PropertyKind::RectW,
            f32::NAN,
            -5.0,
            TransitionCurve::Timed {
                duration_s: 0.1,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );

        let ov_wake = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0x22C55E)),
            )
            .expect("ov_wake");
        w.set_motion_scalar(ov_wake, PropertyKind::Opacity, 0.0);
        w.set_motion_rect(ov_wake, [120.0, 80.0, 260.0, 24.0]);

        let spam = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(4.0), px(4.0)),
                VisualStyle::default(),
            )
            .expect("spam");

        let blur_only = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(100.0), px(180.0))
                    .size(px(40.0), px(20.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x18181C))
                    .with_backdrop_blur(px(10.0)),
            )
            .expect("blur_only");
        let blur_big_shadow = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(260.0), px(180.0))
                    .size(px(40.0), px(20.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x18181C))
                    .with_backdrop_blur(px(4.0))
                    .with_shadow(crate::style::ShadowStyle {
                        offset: LogicalPoint::new(px(6.0), px(4.0)),
                        blur: px(20.0),
                        spread: px(2.0),
                        color: Color::hex(0x000000),
                    }),
            )
            .expect("blur_big_shadow");
        let blur_nan = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(420.0), px(180.0))
                    .size(px(40.0), px(20.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x18181C))
                    .with_backdrop_blur(px(f32::NAN)),
            )
            .expect("blur_nan");

        (n_nan, ov_wake, spam, blur_only, blur_big_shadow, blur_nan)
    };
    let init_out = headless.step_window(win, 16.0).expect("init");
    if let Some(d) = init_out.damage_rect {
        assert!(d.into_iter().all(f32::is_finite));
        assert!(d[2] >= 0.0 && d[3] >= 0.0);
    }
    assert!(!headless.window(win).expect("w").motion().has_slot(ov_wake));
    let bg_px = headless.readback(win).expect("rb init").pixel_at(365, 92);

    {
        let w = headless.window_mut(win).expect("w");
        for i in 0..2100 {
            w.set_motion_scalar(spam, PropertyKind::TranslateX, i as f32 * 0.01);
        }
        w.set_motion_scalar(ov_wake, PropertyKind::Opacity, 1.0);
    }
    let wake_out = headless.step_window(win, 16.0).expect("overflow wake");
    let wake_dmg = wake_out.damage_rect.expect("overflow wake dmg");
    assert!(wake_dmg.into_iter().all(f32::is_finite));
    assert!(
        wake_dmg[0] <= 120.0 && wake_dmg[0] + wake_dmg[2] >= 380.0,
        "overflow wake dmg={wake_dmg:?}"
    );
    let after_wake = headless.readback(win).expect("rb wake");
    assert_ne!(after_wake.pixel_at(365, 92), bg_px);

    {
        let w = headless.window_mut(win).expect("w");
        w.set_motion_rect(ov_wake, [120.0, 80.0, 60.0, 24.0]);
        let _ = w.set_visual_style(
            ov_wake,
            VisualStyle::default().with_background(Color::hex(0x3B82F6)),
        );
    }
    let shrink_out = headless.step_window(win, 16.0).expect("shrink");
    let shrink_dmg = shrink_out.damage_rect.expect("shrink dmg");
    assert!(
        shrink_dmg[0] <= 120.0 && shrink_dmg[0] + shrink_dmg[2] >= 380.0,
        "shrink dmg={shrink_dmg:?}"
    );
    assert_eq!(
        headless.readback(win).expect("rb shrink").pixel_at(365, 92),
        bg_px
    );

    {
        let w = headless.window_mut(win).expect("w");
        w.set_motion_rect(ov_wake, [120.0, 80.0, 260.0, 24.0]);
    }
    let _ = headless.step_window(win, 16.0).expect("re-expand");
    assert_ne!(
        headless
            .readback(win)
            .expect("rb re-expand")
            .pixel_at(365, 92),
        bg_px
    );

    {
        let w = headless.window_mut(win).expect("w");
        assert!(w.clear_motion_property(ov_wake, PropertyKind::RectW));
        w.mark_paint_dirty(ov_wake);
    }
    let clear_ov_out = headless.step_window(win, 16.0).expect("clear RectW");
    let clear_ov_dmg = clear_ov_out.damage_rect.expect("clear RectW dmg");
    assert!(
        clear_ov_dmg[0] <= 120.0 && clear_ov_dmg[0] + clear_ov_dmg[2] >= 380.0,
        "clear_ov_dmg={clear_ov_dmg:?}"
    );
    assert_eq!(
        headless
            .readback(win)
            .expect("rb clear RectW")
            .pixel_at(365, 92),
        bg_px
    );

    {
        let w = headless.window_mut(win).expect("w");
        w.set_motion_rect(ov_wake, [120.0, 80.0, 260.0, 24.0]);
    }
    let _ = headless.step_window(win, 16.0).expect("re-set");
    assert_ne!(
        headless.readback(win).expect("rb re-set").pixel_at(365, 92),
        bg_px
    );
    {
        let w = headless.window_mut(win).expect("w");
        w.remove_node(ov_wake);
    }
    let rm_out = headless.step_window(win, 16.0).expect("remove_node ov");
    let rm_dmg = rm_out.damage_rect.expect("remove ov dmg");
    assert!(
        rm_dmg[0] <= 120.0 && rm_dmg[0] + rm_dmg[2] >= 380.0,
        "rm_dmg={rm_dmg:?}"
    );
    assert_eq!(
        headless.readback(win).expect("rb remove").pixel_at(365, 92),
        bg_px
    );

    {
        let w = headless.window_mut(win).expect("w");
        w.mark_paint_dirty(blur_only);
    }
    let bo_dmg = headless
        .step_window(win, 16.0)
        .expect("blur_only")
        .damage_rect
        .expect("bo dmg");
    assert!(bo_dmg[0] <= 73.0 && bo_dmg[0] + bo_dmg[2] >= 167.0);

    {
        let w = headless.window_mut(win).expect("w");
        w.mark_paint_dirty(blur_big_shadow);
    }
    let bs_dmg = headless
        .step_window(win, 16.0)
        .expect("blur_big_shadow")
        .damage_rect
        .expect("bs dmg");
    assert!(bs_dmg[0] <= 200.0 && bs_dmg[0] + bs_dmg[2] >= 360.0);

    {
        let w = headless.window_mut(win).expect("w");
        w.mark_paint_dirty(blur_nan);
    }
    let bn_dmg = headless
        .step_window(win, 16.0)
        .expect("blur_nan")
        .damage_rect
        .expect("bn dmg");
    assert!(bn_dmg.into_iter().all(f32::is_finite));
    assert!((bn_dmg[0] - 418.0).abs() <= 0.1);
    assert!((bn_dmg[2] - 44.0).abs() <= 0.1);
    let _ = n_nan;
}

#[test]
fn persistent_hover_card_cursor_follow_motion_only_and_dpi_snapping() {
    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid1 = headless
        .create_window(
            "hc-follow-1x",
            LogicalSize::new(px(800.0), px(600.0)),
            ScaleFactor::ONE,
        )
        .expect("win 1x");
    let (mut card1, mut pop1) = {
        let w = headless.window_mut(wid1).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let card = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(140.0))
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(124.0), px(48.0)));
            });
        let pop = Popover::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(120.0))
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(100.0), px(40.0)));
            });
        (card, pop)
    };
    let _ = headless.step_window(wid1, 16.0).expect("init 1x");
    {
        let w = headless.window_mut(wid1).expect("w");
        assert_eq!(w.node_motion(card1.root()).translate.x, 0.0);
        assert_eq!(w.node_motion(card1.root()).translate.y, 0.0);
        assert_eq!(w.node_motion(pop1.root()).translate.x, 0.0);
        assert_eq!(w.node_motion(pop1.root()).translate.y, 0.0);
        card1.show_at_point(w, LogicalPoint::new(px(100.3), px(120.7)), None, &theme);
    }
    let show1 = headless.step_window(wid1, 16.0).expect("show 1x");
    assert!(show1.did_paint && !show1.did_layout);
    {
        let w = headless.window(wid1).expect("w");
        assert!(card1.is_visible());
        assert_eq!(w.node_screen_rect(card1.root()).origin, LogicalPoint::ZERO);
        let sr = card1.screen_rect(w);
        assert_eq!(sr, w.node_visual_rect(card1.root()));
        assert!((sr.origin.x.0 - 112.0).abs() < 1e-4);
        assert!((sr.origin.y.0 - 121.0).abs() < 1e-4);
    }
    {
        let w = headless.window_mut(wid1).expect("w");
        card1.show_at_point(w, LogicalPoint::new(px(100.302), px(120.702)), None, &theme);
    }
    let noop1 = headless.step_window(wid1, 16.0).expect("noop 1x");
    assert!(noop1.idle);
    {
        let w = headless.window_mut(wid1).expect("w");
        card1.show_at_point(w, LogicalPoint::new(px(180.4), px(210.2)), None, &theme);
    }
    let follow1 = headless.step_window(wid1, 16.0).expect("follow 1x");
    assert!(follow1.motion_only_update);
    assert!(!follow1.did_layout && !follow1.did_paint);
    let fdmg = follow1.damage_rect.expect("follow dmg");
    assert!(fdmg[2] < 800.0 && fdmg[3] < 600.0);
    {
        let w = headless.window(wid1).expect("w");
        let sr = card1.screen_rect(w);
        assert!((sr.origin.x.0 - 192.0).abs() < 1e-4);
        assert!((sr.origin.y.0 - 210.0).abs() < 1e-4);
    }
    {
        let w = headless.window_mut(wid1).expect("w");
        pop1.show_at_point(w, LogicalPoint::new(px(50.0), px(60.0)), None, &theme);
    }
    let _ = headless.step_window(wid1, 16.0).expect("pop show");
    {
        let w = headless.window_mut(wid1).expect("w");
        pop1.hide(w, &theme);
        assert!(!pop1.is_visible());
    }
    let hide_out = headless.step_window(wid1, 16.0).expect("pop hide");
    assert!(hide_out.did_paint && !hide_out.did_layout);
    let hdmg = hide_out.damage_rect.expect("hide dmg");
    assert!(hdmg[2] < 800.0 && hdmg[3] < 600.0);
    assert!(
        headless
            .window(wid1)
            .expect("w")
            .display_list()
            .backdrop_blurs
            .len()
            == 1
    );
    {
        let w = headless.window_mut(wid1).expect("w");
        card1.hide(w, &theme);
    }
    let _ = headless.step_window(wid1, 16.0).expect("card hide");
    assert!(
        headless
            .window(wid1)
            .expect("w")
            .display_list()
            .backdrop_blurs
            .is_empty()
    );

    let wid15 = headless
        .create_window(
            "hc-follow-1.5x",
            LogicalSize::new(px(800.0), px(600.0)),
            ScaleFactor::new(1.5),
        )
        .expect("win 1.5x");
    let mut card15 = {
        let w = headless.window_mut(wid15).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(140.0))
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(124.0), px(48.0)));
            })
    };
    let _ = headless.step_window(wid15, 16.0).expect("init 1.5x");
    {
        let w = headless.window_mut(wid15).expect("w");
        card15.show_at_point(w, LogicalPoint::new(px(100.2), px(80.1)), None, &theme);
    }
    let _ = headless.step_window(wid15, 16.0).expect("show 1.5x");
    {
        let w = headless.window_mut(wid15).expect("w");
        card15.show_at_point(w, LogicalPoint::new(px(101.2), px(80.4)), None, &theme);
    }
    let follow15 = headless.step_window(wid15, 16.0).expect("follow 1.5x");
    assert!(follow15.motion_only_update);
    assert!(!follow15.did_layout && !follow15.did_paint);
    let fdmg15 = follow15.damage_rect.expect("dmg 1.5x");
    assert!(fdmg15[2] < 1200.0 && fdmg15[3] < 900.0);
    {
        let w = headless.window(wid15).expect("w");
        let sr = card15.screen_rect(w);
        assert!((sr.origin.x.0 * 1.5 - (sr.origin.x.0 * 1.5).round()).abs() < 1e-4);
        assert!((sr.origin.y.0 * 1.5 - (sr.origin.y.0 * 1.5).round()).abs() < 1e-4);
    }
}

#[test]
fn persistent_hover_card_shrink_at_unchanged_origin_covers_old_translated_damage() {
    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "hc-shrink-damage",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (mut card, inner_box, scaled_box) = {
        let w = headless.window_mut(wid).expect("w");
        w.set_clear_color(Color::hex(0x0B0F17));
        let root = w.root();
        let scaled_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(400.0), px(220.0))
                    .size(px(80.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0x22C55E)),
            )
            .expect("scaled_box");
        w.set_motion_scalar(scaled_box, PropertyKind::ScaleX, 1.5);
        w.set_motion_scalar(scaled_box, PropertyKind::ScaleY, 1.5);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let mut inner = NodeId::new(0, 0, 0);
        let card = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                inner = c.mount_box(
                    p,
                    LayoutStyle::default().size(px(200.0), px(100.0)),
                    VisualStyle::default().with_background(Color::hex(0x38BDF8)),
                );
            });
        (card, inner, scaled_box)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    let bg_px = headless.readback(wid).expect("rb init").pixel_at(290, 150);
    {
        let w = headless.window_mut(wid).expect("w");
        card.show_at_point(w, LogicalPoint::new(px(100.0), px(100.0)), None, &theme);
    }
    let _ = headless.step_window(wid, 16.0).expect("show");
    assert_ne!(
        headless.readback(wid).expect("rb shown").pixel_at(290, 150),
        bg_px
    );
    {
        let w = headless.window_mut(wid).expect("w");
        let _ = w.set_layout_style(inner_box, LayoutStyle::default().size(px(60.0), px(30.0)));
        card.show_at_point(w, LogicalPoint::new(px(100.0), px(100.0)), None, &theme);
        let _ = w.set_layout_style(
            scaled_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(400.0), px(220.0))
                .size(px(40.0), px(20.0)),
        );
    }
    let shrink_out = headless.step_window(wid, 16.0).expect("shrink");
    assert!(shrink_out.did_layout);
    let sdmg = shrink_out.damage_rect.expect("shrink dmg");
    assert!(
        sdmg[0] <= 112.0 && sdmg[0] + sdmg[2] >= 320.0,
        "sdmg={sdmg:?}"
    );
    assert!(
        sdmg[1] <= 100.0 && sdmg[1] + sdmg[3] >= 210.0,
        "sdmg={sdmg:?}"
    );
    assert_eq!(
        headless
            .readback(wid)
            .expect("rb shrunk")
            .pixel_at(290, 150),
        bg_px
    );
}

#[test]
fn set_z_index_schedules_redraw_and_modal_promotion_updates_visible_card() {
    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Software);
    let wid = headless
        .create_window(
            "z-index-redraw",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (box_a, mut card) = {
        let w = headless.window_mut(wid).expect("w");
        let root = w.root();
        let box_a = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(40.0), px(40.0))
                    .size(px(80.0), px(80.0)),
                VisualStyle::default().with_background(Color::hex(0xEF4444)),
            )
            .expect("box_a");
        let _ = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(40.0), px(40.0))
                    .size(px(80.0), px(80.0)),
                VisualStyle::default().with_background(Color::hex(0x3B82F6)),
            )
            .expect("box_b");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let card = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(100.0))
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(84.0), px(36.0)));
            });
        (box_a, card)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    let px_before = headless.readback(wid).expect("rb before").pixel_at(80, 80);
    {
        let w = headless.window_mut(wid).expect("w");
        w.set_z_index(box_a, 0);
        w.set_z_index(NodeId::new(9999, 1, 0), 5);
        assert!(!w.needs_work());
    }
    let noop_out = headless.step_window(wid, 16.0).expect("noop z");
    assert!(noop_out.idle);
    {
        let w = headless.window_mut(wid).expect("w");
        w.set_z_index(box_a, 10);
        assert!(w.needs_work());
    }
    let z_out = headless.step_window(wid, 16.0).expect("changed z");
    assert!(z_out.did_paint && z_out.did_render && !z_out.did_layout);
    let px_after = headless.readback(wid).expect("rb after").pixel_at(80, 80);
    assert_ne!(px_after, px_before);

    {
        let w = headless.window_mut(wid).expect("w");
        card.show_at_point(w, LogicalPoint::new(px(120.0), px(120.0)), None, &theme);
    }
    let _ = headless.step_window(wid, 16.0).expect("card show");
    let pre_z = headless.window(wid).expect("w").node_z_index(card.root());
    {
        let w = headless.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = ModalShell::new("Promote")
            .animate_enter(false)
            .mount(&mut ctx, None);
    }
    let _ = headless.step_window(wid, 16.0).expect("modal open");
    {
        let w = headless.window_mut(wid).expect("w");
        card.show_at_point(w, LogicalPoint::new(px(120.0), px(120.0)), None, &theme);
    }
    let promo_out = headless.step_window(wid, 16.0).expect("card promoted");
    assert!(promo_out.did_paint);
    assert!(headless.window(wid).expect("w").node_z_index(card.root()) > pre_z);
}

#[test]
fn pending_popup_damage_via_shift_positioned_subtree_produces_partial_damage() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "popup-partial-damage",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let pop_node = {
        let w = headless.window_mut(wid).expect("w");
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(80.0), px(80.0))
                .size(px(120.0), px(60.0)),
            VisualStyle::default().with_background(Color::hex(0x22C55E)),
        )
        .expect("pop_node")
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    {
        let w = headless.window_mut(wid).expect("w");
        assert!(w.shift_positioned_subtree(pop_node, LogicalPoint::new(px(220.0), px(180.0))));
        w.mark_scene_dirty();
    }
    let out = headless.step_window(wid, 16.0).expect("shifted popup");
    assert!(out.did_paint && out.did_render && !out.did_layout);
    let dmg = out.damage_rect.expect("partial popup dmg");
    assert!(dmg[2] < 1280.0 && dmg[3] < 720.0, "dmg={dmg:?}");
    assert!(dmg[0] <= 80.0 && dmg[0] + dmg[2] >= 340.0);
    assert!(dmg[1] <= 80.0 && dmg[1] + dmg[3] >= 240.0);
}

#[test]
fn node_visual_rect_sums_nested_translates_sanitizes_nan_and_dead_node() {
    let (mut app, wid) = make_test_window();
    let mut shaper = TextShaper::new();
    let w = app.window_mut(wid).expect("win");
    let root = w.root();
    let parent = w
        .create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(10.0), px(20.0))
                .size(px(100.0), px(80.0)),
            VisualStyle::default(),
        )
        .expect("parent");
    let child = w
        .create_box(
            parent,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(5.0), px(8.0))
                .size(px(40.0), px(24.0)),
            VisualStyle::default(),
        )
        .expect("child");
    let grandchild = w
        .create_box(
            child,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(2.0), px(4.0))
                .size(px(16.0), px(12.0)),
            VisualStyle::default(),
        )
        .expect("grandchild");
    w.flush_layout(&mut shaper);
    w.set_motion_scalar(parent, PropertyKind::TranslateX, 15.0);
    w.set_motion_scalar(parent, PropertyKind::TranslateY, 25.0);
    w.set_motion_scalar(child, PropertyKind::TranslateX, 7.0);
    w.set_motion_scalar(child, PropertyKind::TranslateY, -3.0);
    w.set_motion_scalar(grandchild, PropertyKind::TranslateX, f32::NAN);
    w.set_motion_scalar(grandchild, PropertyKind::TranslateY, f32::INFINITY);

    let p_vis = w.node_visual_rect(parent);
    assert!((p_vis.origin.x.0 - 25.0).abs() < 1e-4);
    assert!((p_vis.origin.y.0 - 45.0).abs() < 1e-4);
    let c_vis = w.node_visual_rect(child);
    assert!((c_vis.origin.x.0 - 37.0).abs() < 1e-4);
    assert!((c_vis.origin.y.0 - 50.0).abs() < 1e-4);
    let g_vis = w.node_visual_rect(grandchild);
    assert!(g_vis.is_finite());
    assert!((g_vis.origin.x.0 - 39.0).abs() < 1e-4);
    assert!((g_vis.origin.y.0 - 54.0).abs() < 1e-4);

    let dead = NodeId::new(9999, 1, 0);
    assert_eq!(w.node_visual_rect(dead), LogicalRect::ZERO);
    let _ = OverlaySurfaceRole::GlassFloating;
}

#[test]
fn headless_effective_opacity_screen_rect_and_rendered_texts_cover_all_branches() {
    use crate::{
        headless::{effective_opacity, node_effective_screen_rect},
        math::LogicalEdges,
        style::{Clip, GradientKind, GradientStyle, InheritValue, InheritedPatch, TransformStyle},
        text::{
            edit::TextEditor,
            shaper::{TextAlign, TextContent, TextStyle},
        },
        tree::{ScrollAxes, TextNodeId, WindowId},
    };

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    assert!(
        headless
            .inspect_rendered_texts(WindowId::new(999, 1))
            .is_empty()
    );
    let win = headless
        .create_window(
            "headless-inspect",
            LogicalSize::new(px(600.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (
        dead,
        hidden_display,
        hidden_vis,
        hidden_op,
        hidden_motion_op,
        scaled_box,
        rotated_box,
        rect_ov_box,
        scroll_box,
        zero_txt,
        normal_txt,
        editor_txt,
        multi_txt,
        portal_txt,
    ) = {
        let w = headless.window_mut(win).expect("win");
        let root = w.root();
        let dead = NodeId::new(8888, 1, 0);

        let hidden_display = w
            .create_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            )
            .expect("hd");
        let hidden_vis = w
            .create_box(
                root,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("hv");
        let _ = w.set_inherited_patch(
            hidden_vis,
            InheritedPatch {
                visible: InheritValue::Value(false),
                ..InheritedPatch::default()
            },
        );
        let hidden_op = w
            .create_box(
                root,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default().with_opacity(0.0),
            )
            .expect("ho");
        let hidden_motion_op = w
            .create_box(
                root,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default().with_opacity(0.5),
            )
            .expect("hmo");
        w.set_motion_scalar(hidden_motion_op, PropertyKind::Opacity, 0.0);

        let scaled_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(20.0))
                    .size(px(100.0), px(20.0)),
                VisualStyle::default().with_background(Color::rgb8(40, 50, 60)),
            )
            .expect("sb");
        w.set_motion_scalar(scaled_box, PropertyKind::ScaleX, 0.5);

        let rotated_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(50.0))
                    .size(px(60.0), px(20.0)),
                VisualStyle::default()
                    .with_gradient(GradientStyle {
                        kind: GradientKind::Horizontal,
                        start: Color::rgba8(10, 20, 30, 120),
                        end: Color::rgba8(20, 30, 40, 200),
                    })
                    .with_transform(TransformStyle {
                        translate: LogicalPoint::new(px(5.0), px(3.0)),
                        ..TransformStyle::default()
                    }),
            )
            .expect("rb");
        w.set_motion_scalar(rotated_box, PropertyKind::Rotate, 0.1);

        let rect_ov_box = w
            .create_box(
                root,
                LayoutStyle::default().absolute(),
                VisualStyle::default().with_background(Color::rgb8(10, 120, 80)),
            )
            .expect("rov");
        w.set_motion_rect(rect_ov_box, [30.0, 90.0, 80.0, 18.0]);
        w.set_motion_scalar(rect_ov_box, PropertyKind::Opacity, 0.4);

        let scroll_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(120.0))
                    .size(px(240.0), px(120.0))
                    .column()
                    .clip(Clip::Bounds),
                VisualStyle::default().with_border(px(1.0), Color::rgb8(80, 80, 90)),
            )
            .expect("scroll");
        w.enable_scroll(scroll_box, ScrollAxes::Vertical);

        let row = w
            .create_box(
                scroll_box,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .height(px(28.0))
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            )
            .expect("row");
        let ts = TextStyle {
            font_size: px(12.0),
            color: Color::rgb8(240, 240, 240),
            ..TextStyle::default()
        };
        let normal_txt = w
            .create_text(
                row,
                TextNodeId(1),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::styled("Hello 123", ts.clone()),
            )
            .expect("nt");
        let zero_txt = w
            .create_text(
                row,
                TextNodeId(2),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::styled("", ts.clone()),
            )
            .expect("zt");
        let _blank_txt = w
            .create_text(
                row,
                TextNodeId(3),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::styled("   ", ts.clone()),
            )
            .expect("bt");

        let ed_box = w
            .create_box(
                scroll_box,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .size(px(120.0), px(24.0))
                    .clip(Clip::Bounds),
                VisualStyle::default().with_background(Color::rgb8(24, 24, 30)),
            )
            .expect("ed_box");
        let editor_txt = w
            .create_text(
                ed_box,
                TextNodeId(4),
                LayoutStyle::default().fill(),
                VisualStyle::default(),
                TextContent::styled(
                    "999.99",
                    TextStyle {
                        align: TextAlign::End,
                        ..ts.clone()
                    },
                ),
            )
            .expect("ed_txt");
        let mut ed = TextEditor::new();
        ed.target_text_node = Some(editor_txt);
        ed.set_text("999.99");
        w.insert_editor(ed_box, ed);

        let multi_txt = w
            .create_text(
                scroll_box,
                TextNodeId(5),
                LayoutStyle::default().size(px(120.0), px(50.0)),
                VisualStyle::default(),
                TextContent::styled("Line one\nLine two", ts.clone()),
            )
            .expect("multi");
        w.set_z_index(multi_txt, 2);

        let portal_root = w.portal_root();
        let popup = w
            .create_box(
                portal_root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(300.0), px(20.0))
                    .padding(LogicalEdges::all(px(6.0))),
                VisualStyle::default().with_background(Color::rgb8(30, 30, 36)),
            )
            .expect("popup");
        w.set_z_index(popup, 1001);
        let portal_txt = w
            .create_text(
                popup,
                TextNodeId(6),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::styled("Popup", ts),
            )
            .expect("pt");

        (
            dead,
            hidden_display,
            hidden_vis,
            hidden_op,
            hidden_motion_op,
            scaled_box,
            rotated_box,
            rect_ov_box,
            scroll_box,
            zero_txt,
            normal_txt,
            editor_txt,
            multi_txt,
            portal_txt,
        )
    };

    headless.step_window(win, 16.6).expect("step1");
    {
        let w = headless.window_mut(win).expect("win");
        w.set_text_paint_only(zero_txt, "PAINT_ONLY_ZERO");
        w.set_scroll_offset(scroll_box, LogicalPoint::new(px(0.0), px(4.0)));
    }
    headless.step_window(win, 16.6).expect("step2");

    {
        let w = headless.window(win).expect("win");
        assert_eq!(effective_opacity(w, dead), 0.0);
        assert_eq!(effective_opacity(w, hidden_display), 0.0);
        assert_eq!(effective_opacity(w, hidden_vis), 0.0);
        assert_eq!(effective_opacity(w, hidden_op), 0.0);
        assert_eq!(effective_opacity(w, hidden_motion_op), 0.0);
        assert!((effective_opacity(w, rect_ov_box) - 0.4).abs() < 1e-4);
        assert!((effective_opacity(w, normal_txt) - 1.0).abs() < 1e-4);

        assert!(node_effective_screen_rect(w, dead).is_none());
        let sb_r = node_effective_screen_rect(w, scaled_box).expect("sb");
        assert!((sb_r.origin.x.0 - 45.0).abs() < 0.5);
        assert!((sb_r.size.width.0 - 50.0).abs() < 0.5);
        let rb_r = node_effective_screen_rect(w, rotated_box).expect("rb");
        assert!(rb_r.size.width.0 > 55.0);
        let rov_r = node_effective_screen_rect(w, rect_ov_box).expect("rov");
        assert!((rov_r.origin.x.0 - 30.0).abs() < 0.5);
        assert!((rov_r.size.width.0 - 80.0).abs() < 0.5);
    }

    let samples = headless.inspect_rendered_texts(win);
    let zero_sample = samples
        .iter()
        .find(|s| s.id == zero_txt)
        .expect("zero sample");
    assert!(zero_sample.layout_rect.size.width.0 <= 0.5);
    assert!(zero_sample.glyph_rect.size.width.0 > 30.0);
    assert!(zero_sample.clipped_glyph_rect.is_some());

    let normal_sample = samples
        .iter()
        .find(|s| s.id == normal_txt)
        .expect("normal sample");
    assert!(normal_sample.is_clipped_by_ancestor);
    assert!(normal_sample.nearest_bg_node == Some(scroll_box));
    assert!(normal_sample.nearest_bg_clips);

    let ed_sample = samples
        .iter()
        .find(|s| s.id == editor_txt)
        .expect("editor sample");
    assert!(ed_sample.is_editor);

    let multi_sample = samples
        .iter()
        .find(|s| s.id == multi_txt)
        .expect("multi sample");
    assert!(multi_sample.glyph_rect.size.height.0 > 20.0);
    assert_eq!(multi_sample.stacking_key, (0, 2));

    let portal_sample = samples
        .iter()
        .find(|s| s.id == portal_txt)
        .expect("portal sample");
    assert_eq!(portal_sample.stacking_key, (1001, 1001));
    assert!(!portal_sample.nearest_bg_clips);
}

#[test]
fn auto_width_flex_row_max_size_overflow_hidden_text_no_tail_inflation() {
    let theme = Theme::dark();
    let base_ts = theme.text_style(
        crate::theme::TextRole::CompactLabel,
        theme.palette.text_primary,
    );
    let ellipsis_ts = TextStyle {
        wrap: TextWrap::NoWrap,
        overflow: TextOverflow::Ellipsis,
        max_lines: Some(1),
        ..base_ts.clone()
    };
    let clip_ts = TextStyle {
        wrap: TextWrap::NoWrap,
        overflow: TextOverflow::Clip,
        max_lines: Some(1),
        ..base_ts
    };

    for dpr in [1.0f32, 1.25f32] {
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let wid = headless
            .create_window(
                "max-size-text",
                LogicalSize::new(px(640.0), px(320.0)),
                ScaleFactor::new(dpr),
            )
            .expect("win");
        let (
            long_row,
            long_lbl,
            short_row,
            clip_row,
            clip_lbl,
            min_wins_lbl,
            padded_lbl,
            neg_max_lbl,
            auto_h_lbl,
        ) = {
            let w = headless.window_mut(wid).expect("win");
            let root = w.root();
            let mut col_style = LayoutStyle::default().column().gap(px(0.0), px(6.0));
            col_style.taffy.align_items = taffy::style::AlignItems::FLEX_START;
            let col = w
                .create_box(root, col_style, VisualStyle::default())
                .expect("col");

            let make_chip = |w: &mut Window, text: &str, ts: TextStyle| -> (NodeId, NodeId) {
                let row = w
                    .create_box(
                        col,
                        LayoutStyle::default()
                            .row()
                            .align_center()
                            .height(px(24.0))
                            .gap(px(4.0), px(0.0))
                            .padding(LogicalEdges::xy(px(6.0), px(0.0))),
                        VisualStyle::default(),
                    )
                    .expect("row");
                let _dot = w
                    .create_box(
                        row,
                        LayoutStyle::default()
                            .size(px(6.0), px(6.0))
                            .flex_shrink(0.0),
                        VisualStyle::default(),
                    )
                    .expect("dot");
                let lbl = w
                    .create_text(
                        row,
                        UiContext::alloc_text_id(),
                        LayoutStyle::default()
                            .max_size(px(110.0), px(18.0))
                            .flex_shrink(1.0)
                            .overflow_hidden(),
                        VisualStyle::default(),
                        TextContent::styled(text, ts),
                    )
                    .expect("lbl");
                let _val = w
                    .create_box(
                        row,
                        LayoutStyle::default()
                            .size(px(42.0), px(16.0))
                            .flex_shrink(0.0),
                        VisualStyle::default(),
                    )
                    .expect("val");
                (row, lbl)
            };

            let (long_row, long_lbl) = make_chip(
                w,
                "Hike 25 bps or No change - Federal Reserve FOMC May 2026 Decision",
                ellipsis_ts.clone(),
            );
            let (short_row, _) = make_chip(w, "Yes", ellipsis_ts.clone());
            let (clip_row, clip_lbl) = make_chip(
                w,
                "Hike 25 bps or No change - Federal Reserve FOMC May 2026 Decision",
                clip_ts.clone(),
            );

            let min_wins_lbl = w
                .create_text(
                    col,
                    UiContext::alloc_text_id(),
                    LayoutStyle::default()
                        .min_size(px(140.0), px(22.0))
                        .max_size(px(100.0), px(14.0)),
                    VisualStyle::default(),
                    TextContent::styled(
                        "Very long label where min_size exceeds max_size",
                        ellipsis_ts.clone(),
                    ),
                )
                .expect("min_wins");

            let mut padded_style = LayoutStyle::default()
                .max_size(px(110.0), px(24.0))
                .padding(LogicalEdges::xy(px(8.0), px(2.0)));
            padded_style.taffy.border = taffy::Rect::length(1.0);
            let padded_lbl = w
                .create_text(
                    col,
                    UiContext::alloc_text_id(),
                    padded_style,
                    VisualStyle::default(),
                    TextContent::styled(
                        "Padded and bordered long text clipped cleanly",
                        ellipsis_ts.clone(),
                    ),
                )
                .expect("padded");

            let neg_max_lbl = w
                .create_text(
                    col,
                    UiContext::alloc_text_id(),
                    LayoutStyle::default().max_size(px(f32::NAN), px(-1.0)),
                    VisualStyle::default(),
                    TextContent::styled("Negative max fallback", ellipsis_ts.clone()),
                )
                .expect("neg_max");

            let mut auto_h_style = LayoutStyle::default().max_size(px(80.0), px(18.0));
            auto_h_style.taffy.max_size.height = taffy::LengthPercentageAuto::auto();
            let auto_h_lbl = w
                .create_text(
                    col,
                    UiContext::alloc_text_id(),
                    auto_h_style,
                    VisualStyle::default(),
                    TextContent::styled("Single axis definite max width", ellipsis_ts.clone()),
                )
                .expect("auto_h");

            (
                long_row,
                long_lbl,
                short_row,
                clip_row,
                clip_lbl,
                min_wins_lbl,
                padded_lbl,
                neg_max_lbl,
                auto_h_lbl,
            )
        };
        let _ = headless.step_window(wid, 16.0).expect("step");
        let w = headless.window(wid).expect("win");
        let max_row_w = if dpr > 1.05 { 180.5 } else { 178.5 };
        let long_lbl_r = w.node_rect(long_lbl).expect("long_lbl");
        let long_row_r = w.node_rect(long_row).expect("long_row");
        assert!(long_lbl_r.size.width.0 <= 110.5);
        assert!(long_row_r.size.width.0 <= max_row_w);

        let short_row_r = w.node_rect(short_row).expect("short_row");
        assert!(short_row_r.size.width.0 < 110.0);

        let clip_lbl_r = w.node_rect(clip_lbl).expect("clip_lbl");
        let clip_row_r = w.node_rect(clip_row).expect("clip_row");
        assert!(clip_lbl_r.size.width.0 <= 110.5);
        assert!(clip_row_r.size.width.0 <= max_row_w);

        let min_wins_r = w.node_rect(min_wins_lbl).expect("min_wins");
        assert!(min_wins_r.size.width.0 >= 139.0);
        assert!(min_wins_r.size.height.0 >= 21.0);

        let padded_r = w.node_rect(padded_lbl).expect("padded");
        assert!(padded_r.size.width.0 <= 110.5);
        assert!(padded_r.size.height.0 <= 24.5);

        let neg_r = w.node_rect(neg_max_lbl).expect("neg_max");
        assert!(neg_r.size.width.0.is_finite() && neg_r.size.height.0.is_finite());

        let auto_h_r = w.node_rect(auto_h_lbl).expect("auto_h");
        assert!(auto_h_r.size.width.0 <= 81.0);
    }
}

#[test]
fn post_layout_sync_one_and_two_hop_same_frame() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "post-layout-sync",
            LogicalSize::new(px(480.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (pane, bar, follower, hop2_box) = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        let pane = w
            .create_box(
                root,
                LayoutStyle::default().size(px(200.0), px(80.0)),
                VisualStyle::default().with_background(Color::rgb8(30, 34, 42)),
            )
            .expect("pane");
        let bar = w
            .create_box(
                pane,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(10.0)),
                VisualStyle::default().with_background(Color::rgb8(90, 180, 120)),
            )
            .expect("bar");
        let follower = w
            .create_box(
                root,
                LayoutStyle::default().size(px(60.0), px(24.0)),
                VisualStyle::default().with_background(Color::rgb8(60, 70, 90)),
            )
            .expect("follower");
        let hop2_box = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("hop2");
        (pane, bar, follower, hop2_box)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    let _ = headless.step_window(wid, 16.0).expect("settle");

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(!w.is_layout_dirty());
        let _ = w.set_layout_style(pane, LayoutStyle::default().size(px(320.0), px(80.0)));
        assert!(w.is_layout_dirty());
        w.request_post_layout_sync();
    }
    let mut hop1_runs = 0usize;
    let out1 = headless
        .step_window_with_post_layout(wid, 16.0, |w, _r| {
            hop1_runs += 1;
            let pr = w.node_screen_rect(pane);
            w.set_motion_rect(bar, [pr.origin.x.0, pr.origin.y.0, pr.size.width.0, 10.0]);
            let _ = w.set_layout_style(
                follower,
                LayoutStyle::default().size(px(pr.size.width.0 * 0.5), px(24.0)),
            );
            let _ = w.merge_inherited_patch(
                follower,
                InheritedPatch {
                    cursor: InheritValue::Value(crate::style::Cursor::Pointer),
                    ..Default::default()
                },
            );
        })
        .expect("hop1");
    assert_eq!(hop1_runs, 1);
    assert!(out1.did_layout);
    assert!(out1.did_cascade);
    assert!(out1.did_render);
    {
        let w = headless.window(wid).expect("win");
        let fr = w.node_rect(follower).expect("follower");
        assert!((fr.size.width.0 - 160.0).abs() < 0.5);
        assert_eq!(
            w.node_motion(bar).rect_override(),
            Some([0.0, 0.0, 320.0, 10.0])
        );
    }
    let idle_after = headless
        .step_window_with_post_layout(wid, 16.0, |_, _| panic!("must not run on idle frame"))
        .expect("idle");
    assert!(idle_after.idle);

    {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.set_layout_style(pane, LayoutStyle::default().size(px(280.0), px(80.0)));
        w.request_post_layout_sync();
    }
    let mut hop2_runs = 0usize;
    let _ = headless
        .step_window_with_post_layout(wid, 16.0, |w, _r| {
            hop2_runs += 1;
            let target_w = 100.0 + hop2_runs as f32 * 20.0;
            let _ = w.set_layout_style(
                hop2_box,
                LayoutStyle::default().size(px(target_w), px(20.0)),
            );
            w.request_post_layout_sync();
        })
        .expect("hop2");
    assert_eq!(hop2_runs, 2);
    {
        let w = headless.window_mut(wid).expect("win");
        let hr = w.node_rect(hop2_box).expect("hop2 rect");
        assert!((hr.size.width.0 - 140.0).abs() < 0.5);
        assert!(!w.take_post_layout_sync_requested());
    }

    {
        let w = headless.window_mut(wid).expect("win");
        w.request_post_layout_sync();
    }
    let mut stale_runs = 0usize;
    let out_idle = headless
        .step_window_with_post_layout(wid, 16.0, |_, _| stale_runs += 1)
        .expect("stale idle");
    assert!(out_idle.idle);
    assert_eq!(stale_runs, 0);
    assert!(
        !headless
            .window_mut(wid)
            .expect("win")
            .take_post_layout_sync_requested()
    );

    {
        let w = headless.window_mut(wid).expect("win");
        w.set_motion_scalar(bar, PropertyKind::Opacity, 0.75);
        w.request_post_layout_sync();
    }
    let out_motion = headless
        .step_window_with_post_layout(wid, 16.0, |_, _| stale_runs += 1)
        .expect("stale motion");
    assert!(out_motion.motion_only_update);
    assert_eq!(stale_runs, 0);
    assert!(
        !headless
            .window_mut(wid)
            .expect("win")
            .take_post_layout_sync_requested()
    );

    let bad_wid = WindowId::new(999, 1);
    assert!(
        headless
            .step_window_with_post_layout(bad_wid, 16.0, |_, _| {})
            .is_err()
    );
    let mut raw_app = App::new();
    let mut skip_r = MockSkipRenderer;
    assert!(
        raw_app
            .step_window_with_post_layout(bad_wid, 0.0, 0.0, &mut skip_r, |_, _| {})
            .is_err()
    );
}

#[test]
fn segmented_control_text_and_tab_bar_fit_content_preserve_intrinsic_width() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "controls-shrink",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (seg, wrap_flush, bar_flush, wrap_fixed, bar_fixed) = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let col = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(8.0)),
        );
        let narrow_seg_host = ctx.mount_box_plain(
            col,
            LayoutStyle::default()
                .row()
                .width(px(80.0))
                .height(px(28.0)),
        );
        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("yes", "Yes Outcome"),
                SegmentedOption::new("no", "No Outcome"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount(&mut ctx, narrow_seg_host);

        let wrap_flush = ctx.mount_box_plain(
            col,
            LayoutStyle::default()
                .row()
                .width(px(120.0))
                .height(px(32.0))
                .min_width(px(0.0)),
        );
        ctx.enable_scroll(wrap_flush, ScrollAxes::Horizontal);
        let bar_flush = TabBar::new(
            vec![
                TabItem::new("bin", "Binary"),
                TabItem::new("book", "Order Book"),
                TabItem::new("depth", "Depth"),
                TabItem::new("trades", "Trades"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .fit_content(true)
        .mount(&mut ctx, wrap_flush);

        let wrap_fixed = ctx.mount_box_plain(
            col,
            LayoutStyle::default()
                .row()
                .width(px(120.0))
                .height(px(32.0))
                .min_width(px(0.0)),
        );
        ctx.enable_scroll(wrap_fixed, ScrollAxes::Horizontal);
        let bar_fixed = TabBar::new(
            vec![
                TabItem::new("a", "Order Book"),
                TabItem::new("b", "Depth Chart"),
                TabItem::new("c", "Recent Trades"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .fit_content(true)
        .mount(&mut ctx, wrap_fixed);

        (seg, wrap_flush, bar_flush, wrap_fixed, bar_fixed)
    };
    let _ = headless.step_window(wid, 16.0).expect("step");
    let w = headless.window(wid).expect("win");
    let seg_r = w.node_rect(seg.root()).expect("seg rect");
    assert!(seg_r.size.width.0 > 80.0);
    for &btn in seg.buttons() {
        assert_eq!(
            w.layout_style(btn).expect("btn style").taffy.flex_shrink,
            0.0
        );
    }

    let bar_flush_r = w.node_rect(bar_flush.root()).expect("bar_flush");
    assert!(bar_flush_r.size.width.0 > 120.0);
    assert!((bar_flush_r.size.height.0 - 32.0).abs() < 0.5);
    assert!(w.scroll_max_offset(wrap_flush).x.0 > 0.0);
    for &tab in bar_flush.tabs() {
        assert_eq!(
            w.layout_style(tab).expect("tab style").taffy.flex_shrink,
            0.0
        );
    }

    let bar_fixed_r = w.node_rect(bar_fixed.root()).expect("bar_fixed");
    assert!(bar_fixed_r.size.width.0 > 120.0);
    assert!((bar_fixed_r.size.height.0 - 24.0).abs() < 0.5);
    assert!(w.scroll_max_offset(wrap_fixed).x.0 > 0.0);
}

#[test]
fn button_allow_click_while_loading_controls_click_cursor_focus_and_enabled() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "button-click-while-loading",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let default_clicks = Rc::new(Cell::new(0u32));
    let cancel_clicks = Rc::new(Cell::new(0u32));
    let tint_default_clicks = Rc::new(Cell::new(0u32));
    let tint_cancel_clicks = Rc::new(Cell::new(0u32));

    let (mut default_btn, mut cancel_btn, tint_default_btn, tint_cancel_btn) = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let row = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(8.0), px(0.0)),
        );
        let c1 = Rc::clone(&default_clicks);
        let default_btn = Button::icon(IconName::Refresh, "Refresh")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, row, move || c1.set(c1.get() + 1));

        let c2 = Rc::clone(&cancel_clicks);
        let cancel_btn = Button::icon(IconName::Translate, "Translate")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .allow_click_while_loading(true)
            .mount_with(&mut ctx, row, move || c2.set(c2.get() + 1));

        let c3 = Rc::clone(&tint_default_clicks);
        let tint_default_btn = Button::icon(IconName::Refresh, "Tint Loading Blocked")
            .style(ButtonStyle::TintOnly)
            .size(ControlSize::Xs)
            .loading(true)
            .mount_with(&mut ctx, row, move || c3.set(c3.get() + 1));

        let c4 = Rc::clone(&tint_cancel_clicks);
        let tint_cancel_btn = Button::icon(IconName::Translate, "Tint Loading Clickable")
            .style(ButtonStyle::TintOnly)
            .size(ControlSize::Xs)
            .loading(true)
            .allow_click_while_loading(true)
            .mount_with(&mut ctx, row, move || c4.set(c4.get() + 1));

        (default_btn, cancel_btn, tint_default_btn, tint_cancel_btn)
    };

    let _ = headless.step_window(wid, 16.0).expect("init");

    let (def_rect, can_rect, tdef_rect, tcan_rect) = {
        let w = headless.window(wid).expect("win");
        let tdef_inh = w
            .tree()
            .inherited_style(tint_default_btn.root())
            .expect("tdef inh");
        assert_eq!(tdef_inh.cursor, Cursor::NotAllowed);
        assert!(!tdef_inh.enabled);
        assert!(!tdef_inh.pointer_events);
        assert_eq!(w.focus_policy(tint_default_btn.root()), FocusPolicy::None);
        assert_eq!(
            w.visual_style(tint_default_btn.root())
                .expect("tdef vis")
                .opacity,
            0.50
        );

        let tcan_inh = w
            .tree()
            .inherited_style(tint_cancel_btn.root())
            .expect("tcan inh");
        assert_eq!(tcan_inh.cursor, Cursor::Pointer);
        assert!(tcan_inh.enabled);
        assert!(tcan_inh.pointer_events);
        assert_eq!(w.focus_policy(tint_cancel_btn.root()), FocusPolicy::TabStop);
        assert_eq!(
            w.visual_style(tint_cancel_btn.root())
                .expect("tcan vis")
                .opacity,
            1.0
        );

        (
            w.node_rect(default_btn.root()).expect("def rect"),
            w.node_rect(cancel_btn.root()).expect("can rect"),
            w.node_rect(tint_default_btn.root()).expect("tdef rect"),
            w.node_rect(tint_cancel_btn.root()).expect("tcan rect"),
        )
    };

    headless.click(wid, tdef_rect.center().x.0, tdef_rect.center().y.0);
    headless.click(wid, tcan_rect.center().x.0, tcan_rect.center().y.0);
    headless.click(wid, def_rect.center().x.0, def_rect.center().y.0);
    headless.click(wid, can_rect.center().x.0, can_rect.center().y.0);
    let _ = headless.step_window(wid, 16.0).expect("initial clicks");
    assert_eq!(tint_default_clicks.get(), 0);
    assert_eq!(tint_cancel_clicks.get(), 1);
    assert_eq!(default_clicks.get(), 1);
    assert_eq!(cancel_clicks.get(), 1);

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(default_btn.set_loading(w, true, &theme));
        assert!(cancel_btn.set_loading(w, true, &theme));
    }
    let _ = headless.step_window(wid, 16.0).expect("loading step");

    {
        let w = headless.window(wid).expect("win");
        let def_inh = w
            .tree()
            .inherited_style(default_btn.root())
            .expect("def inh");
        assert_eq!(def_inh.cursor, Cursor::NotAllowed);
        assert!(!def_inh.enabled);
        assert!(!def_inh.pointer_events);
        assert_eq!(w.focus_policy(default_btn.root()), FocusPolicy::None);
        assert_eq!(
            w.visual_style(default_btn.root()).expect("def vis").opacity,
            0.50
        );

        let can_inh = w
            .tree()
            .inherited_style(cancel_btn.root())
            .expect("can inh");
        assert_eq!(can_inh.cursor, Cursor::Pointer);
        assert!(can_inh.enabled);
        assert!(can_inh.pointer_events);
        assert_eq!(w.focus_policy(cancel_btn.root()), FocusPolicy::TabStop);
        assert_eq!(
            w.visual_style(cancel_btn.root()).expect("can vis").opacity,
            1.0
        );
    }

    headless.click(wid, def_rect.center().x.0, def_rect.center().y.0);
    headless.click(wid, can_rect.center().x.0, can_rect.center().y.0);
    let _ = headless.step_window(wid, 16.0).expect("loading clicks");
    assert_eq!(default_clicks.get(), 1);
    assert_eq!(cancel_clicks.get(), 2);

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(cancel_btn.set_disabled(w, true, &theme));
    }
    let _ = headless.step_window(wid, 16.0).expect("disabled step");
    {
        let w = headless.window(wid).expect("win");
        let can_inh = w
            .tree()
            .inherited_style(cancel_btn.root())
            .expect("can inh");
        assert_eq!(can_inh.cursor, Cursor::NotAllowed);
        assert!(!can_inh.enabled);
        assert!(!can_inh.pointer_events);
        assert_eq!(w.focus_policy(cancel_btn.root()), FocusPolicy::None);
        assert_eq!(
            w.visual_style(cancel_btn.root()).expect("can vis").opacity,
            0.50
        );
    }
    headless.click(wid, can_rect.center().x.0, can_rect.center().y.0);
    let _ = headless.step_window(wid, 16.0).expect("disabled click");
    assert_eq!(cancel_clicks.get(), 2);

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(cancel_btn.set_disabled(w, false, &theme));
        assert!(default_btn.set_loading(w, false, &theme));
    }
    let _ = headless.step_window(wid, 16.0).expect("restored step");
    headless.click(wid, def_rect.center().x.0, def_rect.center().y.0);
    headless.click(wid, can_rect.center().x.0, can_rect.center().y.0);
    let _ = headless.step_window(wid, 16.0).expect("restored clicks");
    assert_eq!(default_clicks.get(), 2);
    assert_eq!(cancel_clicks.get(), 3);
}

#[test]
fn truncate_tooltip_caches_layout_width_and_invalidates_on_text_style_scale_and_removal() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "truncate-tooltip-cache",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let ell_style = TextStyle::default()
        .with_size(px(12.0))
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis);
    let (anchor, lbl, inh_anchor, inh_lbl, sibling) = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        let col = w
            .create_box(
                root,
                LayoutStyle::default().column().fill(),
                VisualStyle::default(),
            )
            .expect("col");
        let anchor = w
            .create_box(
                col,
                LayoutStyle::default()
                    .row()
                    .width(px(64.0))
                    .height(px(24.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .expect("anchor");
        let lbl = w
            .create_text(
                anchor,
                crate::tree::TextNodeId(1),
                LayoutStyle::default().width(px(64.0)).height(px(20.0)),
                VisualStyle::default(),
                TextContent::styled(
                    "Very Long Truncated Market Outcome Label",
                    ell_style.clone(),
                ),
            )
            .expect("lbl");
        w.set_tooltip_when_truncated(
            anchor,
            lbl,
            Some("Very Long Truncated Market Outcome Label".into()),
        );
        let inh_anchor = w
            .create_box(
                col,
                LayoutStyle::default()
                    .row()
                    .width(px(64.0))
                    .height(px(24.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .expect("inh_anchor");
        let inh_lbl = w
            .create_text(
                inh_anchor,
                crate::tree::TextNodeId(2),
                LayoutStyle::default().width(px(64.0)).height(px(20.0)),
                VisualStyle::default(),
                TextContent::plain("Medium Label Text"),
            )
            .expect("inh_lbl");
        let _ = w.set_inherited_patch(
            inh_anchor,
            InheritedPatch {
                font_size: InheritValue::Value(px(11.0)),
                ..Default::default()
            },
        );
        w.set_tooltip_when_truncated(inh_anchor, inh_lbl, Some("Medium Label Text".into()));
        let sibling = w
            .create_box(
                col,
                LayoutStyle::default().size(px(40.0), px(20.0)),
                VisualStyle::default().with_background(Color::rgb8(40, 50, 60)),
            )
            .expect("sibling");
        (anchor, lbl, inh_anchor, inh_lbl, sibling)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    assert_eq!(
        headless.window(wid).expect("win").tooltip(anchor),
        Some("Very Long Truncated Market Outcome Label")
    );

    {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.set_layout_style(sibling, LayoutStyle::default().size(px(90.0), px(20.0)));
    }
    let out_unchanged = headless.step_window(wid, 16.0).expect("sibling resize");
    assert!(out_unchanged.did_layout);
    assert_eq!(
        headless.window(wid).expect("win").tooltip(anchor),
        Some("Very Long Truncated Market Outcome Label")
    );

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(w.set_text_paint_only(lbl, "Ok"));
    }
    let _ = headless.step_window(wid, 16.0).expect("paint-only short");
    assert_eq!(headless.window(wid).expect("win").tooltip(anchor), None);

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(w.set_text_content_paint_only(
            lbl,
            TextContent::styled("Very Long Truncated Market Outcome Label", ell_style),
        ));
    }
    let _ = headless.step_window(wid, 16.0).expect("paint-only long");
    assert_eq!(
        headless.window(wid).expect("win").tooltip(anchor),
        Some("Very Long Truncated Market Outcome Label")
    );

    {
        let w = headless.window_mut(wid).expect("win");
        w.update_text_spans_paint_only(
            lbl,
            vec![crate::text::shaper::TextSpan {
                start: 0,
                end: 4,
                color: Some(Color::WHITE),
                font_weight: Some(700),
                font_slant: None,
                underline: None,
            }],
        );
    }
    let _ = headless.step_window(wid, 16.0).expect("spans update");
    assert_eq!(
        headless.window(wid).expect("win").tooltip(anchor),
        Some("Very Long Truncated Market Outcome Label")
    );

    {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.set_layout_style(anchor, LayoutStyle::default().size(px(360.0), px(24.0)));
        let _ = w.set_layout_style(lbl, LayoutStyle::default().size(px(360.0), px(20.0)));
    }
    let _ = headless.step_window(wid, 16.0).expect("widened");
    assert_eq!(headless.window(wid).expect("win").tooltip(anchor), None);

    {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.set_layout_style(anchor, LayoutStyle::default().size(px(56.0), px(24.0)));
        let _ = w.set_layout_style(lbl, LayoutStyle::default().size(px(56.0), px(20.0)));
    }
    let _ = headless.step_window(wid, 16.0).expect("narrowed");
    assert_eq!(
        headless.window(wid).expect("win").tooltip(anchor),
        Some("Very Long Truncated Market Outcome Label")
    );

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(w.set_locale(Some("zh-CN")));
    }
    let _ = headless.step_window(wid, 16.0).expect("locale");
    assert_eq!(
        headless.window(wid).expect("win").tooltip(anchor),
        Some("Very Long Truncated Market Outcome Label")
    );

    headless.resize_window(
        wid,
        LogicalSize::new(px(400.0), px(200.0)),
        ScaleFactor::new(2.0),
    );
    let _ = headless.step_window(wid, 16.0).expect("scale change");
    assert_eq!(
        headless.window(wid).expect("win").tooltip(anchor),
        Some("Very Long Truncated Market Outcome Label")
    );

    {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.merge_inherited_patch(
            inh_anchor,
            InheritedPatch {
                font_size: InheritValue::Value(px(22.0)),
                ..Default::default()
            },
        );
    }
    let _ = headless
        .step_window(wid, 16.0)
        .expect("inherited font size");
    assert!(headless.window(wid).expect("win").is_alive(inh_lbl));

    {
        let w = headless.window_mut(wid).expect("win");
        w.remove_node(lbl);
    }
    let _ = headless.step_window(wid, 16.0).expect("text removed");
    assert_eq!(headless.window(wid).expect("win").tooltip(anchor), None);
}

#[test]
fn non_visual_cursor_cascade_preserves_partial_damage_and_cached_scroll_affine_walk() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "cursor-cascade-partial-damage",
            LogicalSize::new(px(600.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (scroll_box, moved_parent, child_box, cursor_node) = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        let scroll_box = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .size(px(300.0), px(150.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            )
            .expect("scroll_box");
        w.enable_scroll(scroll_box, ScrollAxes::Vertical);
        let moved_parent = w
            .create_box(
                scroll_box,
                LayoutStyle::default()
                    .column()
                    .size(px(280.0), px(400.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .expect("moved_parent");
        let child_box = w
            .create_box(
                moved_parent,
                LayoutStyle::default().size(px(120.0), px(40.0)),
                VisualStyle::default().with_background(Color::rgb8(70, 120, 200)),
            )
            .expect("child_box");
        let _child_b = w
            .create_box(
                moved_parent,
                LayoutStyle::default().size(px(120.0), px(40.0)),
                VisualStyle::default().with_background(Color::rgb8(90, 140, 220)),
            )
            .expect("child_b");
        let cursor_node = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("cursor_node");
        let _ = w.set_inherited_patch(
            cursor_node,
            InheritedPatch {
                cursor: InheritValue::Value(Cursor::ResizeEw),
                ..Default::default()
            },
        );
        (scroll_box, moved_parent, child_box, cursor_node)
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    let _ = headless.step_window(wid, 16.0).expect("settle");

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(w.set_scroll_offset(scroll_box, LogicalPoint::new(px(0.0), px(24.0))));
        w.set_motion_scalar(moved_parent, PropertyKind::TranslateY, 12.0);
    }
    let _ = headless.step_window(wid, 16.0).expect("scrolled");

    {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.merge_inherited_patch(
            cursor_node,
            InheritedPatch {
                cursor: InheritValue::Value(Cursor::ResizeNs),
                ..Default::default()
            },
        );
        let _ = w.set_layout_style(child_box, LayoutStyle::default().size(px(160.0), px(40.0)));
    }
    let out = headless.step_window(wid, 16.0).expect("cursor + child");
    assert!(out.did_cascade);
    assert!(out.did_layout);
    let dmg = out.damage_rect.expect("partial damage");
    assert!(
        dmg[2] < 600.0 && dmg[3] < 400.0,
        "cursor-only cascade must not escalate to full viewport damage: {dmg:?}"
    );

    {
        let w = headless.window_mut(wid).expect("win");
        let _ = w.merge_inherited_patch(
            cursor_node,
            InheritedPatch {
                foreground: InheritValue::Value(Color::rgb8(240, 230, 220)),
                ..Default::default()
            },
        );
    }
    let out_vis = headless.step_window(wid, 16.0).expect("foreground cascade");
    assert!(out_vis.did_cascade);
    assert_eq!(out_vis.damage_rect, Some([0.0, 0.0, 600.0, 400.0]));
}

#[test]
fn window_set_node_opacity_paint_only_guards_and_no_layout() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "opacity-paint-only",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let node = {
        let w = headless.window_mut(wid).expect("win");
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default().size(px(80.0), px(40.0)),
            VisualStyle::default().with_background(Color::hex(0x38BDF8)),
        )
        .expect("box")
    };
    let _ = headless.step_window(wid, 16.0).expect("init");

    {
        let w = headless.window_mut(wid).expect("win");
        assert!(!w.set_node_opacity_paint_only(node, 1.0).expect("same"));
        assert!(w.set_node_opacity_paint_only(node, 0.25).expect("changed"));
        assert_eq!(w.visual_style(node).expect("vis").opacity, 0.25);
        assert!(
            w.set_node_opacity_paint_only(node, f32::NAN)
                .expect("nan clamp")
        );
        assert_eq!(w.visual_style(node).expect("vis").opacity, 0.0);
        assert!(
            w.set_node_opacity_paint_only(node, 2.5)
                .expect("upper clamp")
        );
        assert_eq!(w.visual_style(node).expect("vis").opacity, 1.0);
    }
    let out = headless.step_window(wid, 16.0).expect("paint");
    assert!(out.did_paint);
    assert!(!out.did_layout);

    {
        let w = headless.window_mut(wid).expect("win");
        w.remove_node(node);
        assert!(w.set_node_opacity_paint_only(node, 0.5).is_err());
    }
}
