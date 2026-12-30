use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use crate::{
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    internal::interactive::{
        apply_disabled_interactive_attrs, attach_button_motion, attach_input_motion,
        attach_row_motion, build_row_state_style, build_surface_card_state_style,
        resolve_glass_interaction_fills, wire_gated_activate, wire_roving_keys,
    },
    math::{LogicalSize, ScaleFactor, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{ControlSurfaceRole, Theme},
};

#[test]
fn internal_interactive_helpers_cover_fills_motion_keys_and_scroll() {
    let theme = Theme::dark();
    let p = theme.palette;
    for bg in [
        p.accent,
        p.control,
        p.accent_soft,
        p.market_up_soft,
        p.market_down_soft,
        p.success_soft,
        p.danger_soft,
        Color::TRANSPARENT,
        p.section_card,
    ] {
        let (h, pr) = resolve_glass_interaction_fills(&theme, bg);
        assert_ne!(h, pr);
    }
    let _ = build_surface_card_state_style(&theme, true);
    let _ = build_surface_card_state_style(&theme, false);
    let _ = build_row_state_style(&theme, Color::TRANSPARENT);
    for role in [
        ControlSurfaceRole::InputWell,
        ControlSurfaceRole::Control,
        ControlSurfaceRole::FlatRow,
    ] {
        let vis = theme.control_surface_visual(role);
        assert_eq!(vis.border.width.0, 0.0);
        assert_eq!(vis.backdrop_blur.0, 0.0);
    }

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "internal-interactive",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let clicks = Rc::new(Cell::new(0u32));
    let roving_idx = Rc::new(Cell::new(0usize));
    let disabled_flag = Rc::new(Cell::new(false));
    let (btn, inp, child_focus) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let btn = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(80.0), px(28.0)),
            VisualStyle::default(),
        );
        attach_button_motion(&mut ctx, btn, Color::TRANSPARENT, None, false);
        attach_button_motion(&mut ctx, btn, Color::TRANSPARENT, None, true);
        attach_row_motion(&mut ctx, btn, Color::TRANSPARENT, false);
        attach_row_motion(&mut ctx, btn, Color::TRANSPARENT, true);
        let c = Rc::clone(&clicks);
        wire_gated_activate(
            &mut ctx,
            btn,
            Rc::clone(&disabled_flag),
            Box::new(move || c.set(c.get() + 1)),
        );

        let inp = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(28.0)),
            VisualStyle::default(),
        );
        attach_input_motion(
            &mut ctx,
            inp,
            p.chrome_well,
            Color::TRANSPARENT,
            false,
            false,
        );
        attach_input_motion(&mut ctx, inp, p.input_well, Color::TRANSPARENT, true, false);
        attach_input_motion(&mut ctx, inp, p.input_well, Color::TRANSPARENT, false, true);

        let child_focus = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(40.0), px(24.0)),
            VisualStyle::default(),
        );
        apply_disabled_interactive_attrs(ctx.window, child_focus, false, Cursor::Pointer);
        wire_roving_keys(
            &mut ctx,
            root,
            1,
            Rc::clone(&roving_idx),
            Rc::new(RefCell::new(|_| {})),
        );
        let r_ref = Rc::clone(&roving_idx);
        wire_roving_keys(
            &mut ctx,
            root,
            3,
            Rc::clone(&roving_idx),
            Rc::new(RefCell::new(move |i| r_ref.set(i))),
        );
        (btn, inp, child_focus)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let br = app.window(wid).expect("w").node_rect(btn).expect("br");
    app.click(wid, br.center().x.0, br.center().y.0);
    assert_eq!(clicks.get(), 1);
    disabled_flag.set(true);
    app.click(wid, br.center().x.0, br.center().y.0);
    assert_eq!(clicks.get(), 1);

    let _ = app
        .window_mut(wid)
        .expect("w")
        .focus_node(child_focus, true);
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    assert_eq!(roving_idx.get(), 1);
    app.key_tap(wid, KeyCode::ArrowLeft, Modifiers::empty());
    assert_eq!(roving_idx.get(), 0);
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    assert_eq!(roving_idx.get(), 2);
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    assert_eq!(roving_idx.get(), 0);
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: br.center(),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    apply_disabled_interactive_attrs(app.window_mut(wid).expect("w"), inp, true, Cursor::Pointer);
}
