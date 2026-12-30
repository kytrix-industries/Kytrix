use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        scroll_area::ScrollArea,
        scrollbar::{OverlayScrollbar, WHEEL_HOLD_DELAY_S},
    },
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
    tree::ScrollAxes,
};

#[test]
fn overlay_scrollbar_whitebox_sync_hover_drag_and_invariants() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "scrollbars-whitebox",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::new(2.0),
        )
        .expect("win");
    let theme = Theme::dark();
    let (sa_both, sa_h, rev_sb, manual_sb) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
        );
        let sa_both = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(200.0), px(200.0)))
            .axes(ScrollAxes::Both)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa_both.viewport(),
            LayoutStyle::default()
                .size(px(900.0), px(900.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let sa_h = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(160.0), px(80.0)))
            .axes(ScrollAxes::Horizontal)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa_h.viewport(),
            LayoutStyle::default()
                .size(px(600.0), px(80.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let rev_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(200.0), px(200.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let rev_sb = OverlayScrollbar::vertical()
            .reversed(true)
            .mount(&mut ctx, rev_host, |_| {});

        let host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(180.0), px(180.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let manual_sb = OverlayScrollbar::horizontal().mount(&mut ctx, host, |_| {});
        (sa_both, sa_h, rev_sb, manual_sb)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        manual_sb.sync(w, 180.0, 1200.0, 0.0);
        manual_sb.sync(w, 180.0, f32::NAN, 0.0);
        manual_sb.sync(w, 180.0, 100.5, 0.0);
        manual_sb.sync(w, 180.0, 100.51, 0.0);
        manual_sb.sync(w, 180.0, 90.0, 0.0);
        manual_sb.sync(w, 180.0, 1200.0, 50.0);
        manual_sb.sync_theme(w, &theme);
        rev_sb.sync(w, 200.0, 800.0, 100.0);
        sa_h.sync_theme(w, &theme);
        assert!(manual_sb.is_visible());
        assert!(!manual_sb.is_expanded());
        assert!(!manual_sb.is_dragging());
        assert!(w.is_alive(manual_sb.thumb()));
    }
    let _ = app.step_window(wid, 16.0).expect("threshold syncs");

    let mut noop_non_idle = 0u64;
    for delta in [0.0f32, 0.02, 0.08] {
        {
            let w = app.window_mut(wid).expect("w");
            rev_sb.sync(w, 200.0, 800.0 + delta, 100.0);
        }
        if !app.step_window(wid, 16.0).expect("noop").idle {
            noop_non_idle += 1;
        }
    }
    assert_eq!(noop_non_idle, 0);

    let mut toggle_layouts = 0u64;
    for ct in [150.0f32, 800.0] {
        {
            let w = app.window_mut(wid).expect("w");
            rev_sb.sync(w, 200.0, ct, 0.0);
        }
        if app.step_window(wid, 16.0).expect("toggle").did_layout {
            toggle_layouts += 1;
        }
    }
    assert_eq!(toggle_layouts, 0);

    let host_r = app
        .window(wid)
        .expect("w")
        .node_rect(sa_both.outer())
        .expect("hr");
    app.inject_input(
        wid,
        InputKind::Scroll {
            position: LogicalPoint::new(px(host_r.origin.x.0 + 30.0), px(host_r.origin.y.0 + 30.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(40.0), px(90.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    for dt in [16.0, WHEEL_HOLD_DELAY_S * 1000.0 + 20.0, 120.0, 200.0] {
        let out = app.step_window(wid, dt).expect("wheel");
        assert!(!out.did_layout);
    }

    let rev_hit_r = app
        .window(wid)
        .expect("w")
        .node_motion(rev_sb.hit_target())
        .rect_override()
        .expect("hit rect");
    let hx = rev_hit_r[0] + rev_hit_r[2] * 0.5;
    let hy = rev_hit_r[1] + rev_hit_r[3] * 0.5;

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(hx), px(hy)),
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..8 {
        let _ = app.step_window(wid, 20.0).expect("hover");
    }
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("down");
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(hx + 24.0), px(hy + 45.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("drag");
    app.inject_input(wid, InputKind::PointerCancel);
    let _ = app.step_window(wid, 16.0).expect("cancel");
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("up");
    assert!(sa_both.is_vertical_scrollbar_visible());
    assert!(sa_both.is_horizontal_scrollbar_visible());
}
