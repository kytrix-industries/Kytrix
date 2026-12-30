use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    canvas::CanvasContent,
    context::{UiContext, WindowBackdropRoot},
    controls::plot::{
        frame::{PlotAxisTick, PlotFrame, PlotFrameConfig, PlotFrameSync},
        viewport::PlotViewport,
    },
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn plot_frame_syncs_canvases_ticks_zoom_pan_and_back_to_latest() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "plot-frame",
            LogicalSize::new(px(640.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let vp_changes = Rc::new(Cell::new(0u32));
    let moves = Rc::new(Cell::new(0u32));
    let leaves = Rc::new(Cell::new(0u32));
    let backs = Rc::new(Cell::new(0u32));

    let mut frame = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let vpc = Rc::clone(&vp_changes);
        let mc = Rc::clone(&moves);
        let lc = Rc::clone(&leaves);
        let bc = Rc::clone(&backs);
        let cfg = PlotFrameConfig::new("Demo Plot")
            .left_axis_width(Some(48.0))
            .right_axis_width(Some(54.0))
            .x_axis_height(24.0)
            .show_grid(true)
            .dashed_grid(true)
            .max_y_ticks(6)
            .max_x_ticks(6)
            .enable_zoom_pan(true)
            .show_back_to_latest(true)
            .back_to_latest_label("Back to Latest")
            .on_viewport_change(move |_| vpc.set(vpc.get() + 1))
            .on_pointer_move(move |_, _, _| mc.set(mc.get() + 1))
            .on_pointer_leave(move || lc.set(lc.get() + 1))
            .on_back_to_latest(move || bc.set(bc.get() + 1));
        PlotFrame::mount(&mut ctx, root, cfg)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert!(frame.left_axis_node().is_some());
    assert!(frame.right_axis_node().is_some());
    assert!(frame.x_axis_node().is_some());
    let _ = (
        frame.root(),
        frame.base_canvas_node(),
        frame.hover_canvas_node(),
    );

    let rect = frame.plot_rect(app.window(wid).expect("w"));
    assert!(rect.is_valid());

    {
        let w = app.window_mut(wid).expect("w");
        frame.set_viewport(w, PlotViewport::new(0.0, 100.0));
        assert_eq!(frame.viewport().span(), 100.0);
        let left_ticks = [
            PlotAxisTick {
                pos_px: 20.0,
                label: "100",
            },
            PlotAxisTick {
                pos_px: 150.0,
                label: "0",
            },
        ];
        let right_ticks = [PlotAxisTick {
            pos_px: 80.0,
            label: "50%",
        }];
        let x_ticks = [
            PlotAxisTick {
                pos_px: 40.0,
                label: "10:00",
            },
            PlotAxisTick {
                pos_px: 240.0,
                label: "12:00",
            },
        ];
        frame.sync_data(
            w,
            PlotFrameSync {
                base_canvas: Some(CanvasContent::new()),
                hover_canvas: Some(CanvasContent::new()),
                left_ticks: &left_ticks,
                right_ticks: &right_ticks,
                x_ticks: &x_ticks,
                show_back_to_latest: false,
            },
        );
    }
    let _ = app.step_window(wid, 16.0).expect("first sync");
    assert_eq!(frame.stats().base_canvas_rebuilds, 1);
    assert_eq!(frame.stats().hover_canvas_rebuilds, 1);
    assert_eq!(frame.stats().tick_text_updates, 5);

    {
        let w = app.window_mut(wid).expect("w");
        frame.sync_data(
            w,
            PlotFrameSync {
                base_canvas: None,
                hover_canvas: Some(CanvasContent::new()),
                left_ticks: &[PlotAxisTick {
                    pos_px: 20.0,
                    label: "100",
                }],
                right_ticks: &[],
                x_ticks: &[PlotAxisTick {
                    pos_px: 60.0,
                    label: "10:30",
                }],
                show_back_to_latest: true,
            },
        );
    }
    let second = app.step_window(wid, 16.0).expect("second sync");
    assert!(!second.did_layout);
    assert_eq!(frame.stats().base_canvas_rebuilds, 1);
    assert_eq!(frame.stats().hover_canvas_rebuilds, 2);

    let host_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(frame.plot_host());
    let cx = host_r.center().x.0;
    let cy = host_r.center().y.0;

    app.inject_input(
        wid,
        InputKind::Scroll {
            position: LogicalPoint::new(px(cx), px(cy)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-120.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(vp_changes.get() >= 1);
    assert!(frame.viewport().span() < 100.0);

    app.inject_input(
        wid,
        InputKind::Scroll {
            position: LogicalPoint::new(px(cx), px(cy)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(20.0), px(0.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(cx), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(cx + 30.0), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(cx + 30.0), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(wid, InputKind::PointerLeave);
    assert!(moves.get() >= 1);
    assert!(leaves.get() >= 1);

    let _ = app.step_window(wid, 16.0).expect("after pan");
    let br_x = host_r.origin.x.0 + host_r.size.width.0 - 20.0;
    let br_y = host_r.origin.y.0 + host_r.size.height.0 - 16.0;
    app.click(wid, br_x, br_y);
    assert_eq!(backs.get(), 1);
    assert!(frame.viewport().is_at_latest());

    {
        let w = app.window_mut(wid).expect("w");
        frame.clear_hover_canvas(w);
        frame.clear_hover_canvas(w);
        frame.sync_theme(w, &theme);
        w.remove_node(frame.root());
        frame.sync_data(w, PlotFrameSync::default());
        frame.sync_theme(w, &theme);
    }

    let mut minimal = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        PlotFrame::mount(
            &mut ctx,
            root,
            PlotFrameConfig::new("Bare")
                .left_axis_width(None)
                .right_axis_width(None)
                .x_axis_height(0.0)
                .enable_zoom_pan(false)
                .show_back_to_latest(false),
        )
    };
    assert!(minimal.left_axis_node().is_none());
    assert!(minimal.right_axis_node().is_none());
    assert!(minimal.x_axis_node().is_none());
    let _ = app.step_window(wid, 16.0).expect("bare");
    {
        let w = app.window_mut(wid).expect("w");
        minimal.set_base_canvas(w, CanvasContent::new());
        minimal.set_hover_canvas(w, CanvasContent::new());
        minimal.clear_base_canvas(w);
        minimal.sync_theme(w, &theme);

        let before_base = minimal.stats().base_canvas_rebuilds;
        let before_hover = minimal.stats().hover_canvas_rebuilds;
        assert_eq!(
            minimal.update_base_canvas_in_place(w, |c| {
                c.layers.clear();
                c.push_bars(Vec::new());
                c.layers.len()
            }),
            Some(1)
        );
        assert_eq!(minimal.stats().base_canvas_rebuilds, before_base + 1);
        assert_eq!(
            minimal.update_hover_canvas_in_place(w, |c| {
                c.layers.clear();
                c.push_bars(Vec::new());
                c.layers.len()
            }),
            Some(1)
        );
        assert_eq!(minimal.stats().hover_canvas_rebuilds, before_hover + 1);
        minimal.clear_hover_canvas(w);
        assert_eq!(
            minimal.update_hover_canvas_in_place(w, |c| {
                c.layers.clear();
                c.layers.len()
            }),
            Some(0)
        );
        w.remove_node(minimal.root());
        assert_eq!(minimal.update_base_canvas_in_place(w, |_| 1usize), None);
        assert_eq!(minimal.update_hover_canvas_in_place(w, |_| 1usize), None);
    }
}
