use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::plot::{subplot::SubplotStack, viewport::PlotViewport},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn subplot_stack_aligns_panes_and_moves_shared_crosshair_without_layout() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "subplot-stack",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (mut stack, mut fallback) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let stack =
            SubplotStack::mount_with_axes(&mut ctx, root, &[2.0, 1.0, f32::NAN], 48.0, 56.0);
        let fallback = SubplotStack::mount(&mut ctx, root, &[]);
        (stack, fallback)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    assert_eq!(stack.pane_count(), 3);
    assert_eq!(fallback.pane_count(), 1);
    assert_eq!(stack.left_axis_width(), 48.0);
    assert_eq!(stack.right_axis_width(), 56.0);
    assert!(stack.pane_host(0).is_some());
    assert!(stack.pane_host(3).is_none());
    assert!(!stack.is_crosshair_visible());

    let p0 = app
        .window(wid)
        .expect("w")
        .node_rect(stack.pane_host(0).expect("p0"))
        .expect("r0");
    let p1 = app
        .window(wid)
        .expect("w")
        .node_rect(stack.pane_host(1).expect("p1"))
        .expect("r1");
    assert!((p0.size.width.0 - p1.size.width.0).abs() < 0.5);
    assert!(p0.size.height.0 > p1.size.height.0);

    stack.set_viewport(PlotViewport::new(10.0, 200.0));
    assert_eq!(stack.viewport().span(), 190.0);

    {
        let w = app.window_mut(wid).expect("w");
        stack.set_shared_crosshair_x(w, Some(120.0));
    }
    let move1 = app.step_window(wid, 16.0).expect("move1");
    assert!(!move1.did_layout);
    assert!(stack.is_crosshair_visible());

    {
        let w = app.window_mut(wid).expect("w");
        stack.set_shared_crosshair_x(w, Some(185.0));
    }
    let move2 = app.step_window(wid, 16.0).expect("move2");
    assert!(!move2.did_layout);
    assert!(!move2.did_paint);
    assert!(move2.motion_only_update);

    {
        let w = app.window_mut(wid).expect("w");
        stack.set_shared_crosshair_x(w, None);
    }
    let hide = app.step_window(wid, 16.0).expect("hide");
    assert!(!hide.did_layout);
    assert!(!stack.is_crosshair_visible());

    {
        let w = app.window_mut(wid).expect("w");
        stack.sync_theme(w, &theme);
        w.remove_node(stack.root());
        stack.set_shared_crosshair_x(w, Some(50.0));
        stack.sync_theme(w, &theme);
        fallback.set_shared_crosshair_x(w, Some(f32::NAN));
    }
}
