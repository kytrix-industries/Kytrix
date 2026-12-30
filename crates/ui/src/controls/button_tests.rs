use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;

use crate::{
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::{
        button::{
            Button, ButtonStyle, ButtonTintColors, ButtonTone, SegmentedControl, SegmentedOption,
        },
        icon::{Icon, IconName},
    },
    event::{KeyCode, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::ScrollAxes,
};

#[test]
fn button_mount_custom_surface_tint_only_overrides_and_stop_propagation() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "button-custom-test",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let parent_down_count = Rc::new(Cell::new(0usize));
    let clicks = Rc::new(Cell::new(0usize));
    let blocked_clicks = Rc::new(Cell::new(0usize));

    let (mut custom_surface, slot_icon, mut custom_tint, custom_blocked, mut boxed_stop, boxed_dis) = {
        let win = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(win, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(4.0), px(4.0)),
        );

        let pd_parent = Rc::clone(&parent_down_count);
        ctx.window.on_event(root, EventPhase::Bubble, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                pd_parent.set(pd_parent.get() + 1);
            }
            Propagation::Continue
        });

        let c1 = Rc::clone(&clicks);
        let (h_surf, ic_node) = Button::new("Workspace")
            .size(ControlSize::Sm)
            .tone(ButtonTone::Ghost)
            .width_px(120.0)
            .height_px(28.0)
            .max_width_px(160.0)
            .padding_x_px(8.0)
            .tooltip("Open workspace")
            .stop_pointer_down_propagation(true)
            .mount_custom_with(
                &mut ctx,
                root,
                |c, slot| {
                    let colors = ButtonTintColors::muted(&c.theme);
                    let ic = Icon::new(IconName::Search)
                        .size(IconSize::Xs.px())
                        .color(colors.rest)
                        .mount(c, slot.root());
                    c.window
                        .set_state_style(ic, slot.tint_state_style(colors, &c.theme));
                    ic
                },
                move |_| {
                    c1.set(c1.get() + 1);
                },
            );

        let (h_tint, _) = Button::new("Tint custom")
            .style(ButtonStyle::TintOnly)
            .height_px(24.0)
            .padding_x_px(6.0)
            .mount_custom(&mut ctx, root, |c, slot| {
                c.text_plain(
                    slot.root(),
                    "Custom",
                    c.theme
                        .text_style(TextRole::CompactLabel, c.theme.palette.text_primary),
                )
            });

        let c_blk = Rc::clone(&blocked_clicks);
        let (h_blk, _) = Button::new("Blocked custom")
            .style(ButtonStyle::TintOnly)
            .disabled(true)
            .mount_custom_with(
                &mut ctx,
                root,
                |c, slot| {
                    c.text_plain(
                        slot.root(),
                        "Dis",
                        c.theme
                            .text_style(TextRole::CompactLabel, c.theme.palette.text_muted),
                    )
                },
                move |_| {
                    c_blk.set(c_blk.get() + 1);
                },
            );

        let h_boxed = Button::icon(IconName::Close, "Close")
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .tint_colors(ButtonTintColors::muted(&ctx.theme))
            .width_px(14.0)
            .height_px(14.0)
            .stop_pointer_down_propagation(true)
            .mount_with(&mut ctx, root, || {});

        let c_dis2 = Rc::clone(&blocked_clicks);
        let h_boxed_dis = Button::new("Disabled boxed")
            .disabled(true)
            .trailing_icon(IconName::ChevronDown)
            .leading_icon(IconName::Search)
            .style(ButtonStyle::TintOnly)
            .mount_with(&mut ctx, root, move || {
                c_dis2.set(c_dis2.get() + 1);
            });

        (h_surf, ic_node, h_tint, h_blk, h_boxed, h_boxed_dis)
    };

    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let win = app.window(wid).expect("w");
        assert!(win.is_alive(slot_icon));
        assert_eq!(win.tooltip(custom_surface.root()), Some("Open workspace"));
    }

    let r_surf = app
        .window(wid)
        .expect("w")
        .node_rect(custom_surface.root())
        .expect("rect");
    assert!((r_surf.size.width.0 - 120.0).abs() < 0.5);
    assert!((r_surf.size.height.0 - 28.0).abs() < 0.5);
    app.click(wid, r_surf.center().x.0, r_surf.center().y.0);
    assert_eq!(clicks.get(), 1);
    assert_eq!(parent_down_count.get(), 0);

    custom_surface.sync_theme(app.window_mut(wid).expect("w"), &theme);
    let _ = app.step_window(wid, 16.0).expect("theme");
    let r_after = app
        .window(wid)
        .expect("w")
        .node_rect(custom_surface.root())
        .expect("rect after theme");
    assert!((r_after.size.width.0 - 120.0).abs() < 0.5);
    assert!((r_after.size.height.0 - 28.0).abs() < 0.5);

    let r_box = app
        .window(wid)
        .expect("w")
        .node_rect(boxed_stop.root())
        .expect("box rect");
    assert!((r_box.size.width.0 - 14.0).abs() < 0.5);
    assert!((r_box.size.height.0 - 14.0).abs() < 0.5);
    app.click(wid, r_box.center().x.0, r_box.center().y.0);
    assert_eq!(parent_down_count.get(), 0);

    let new_tint = ButtonTintColors::accent(&theme);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(boxed_stop.set_tint_colors(w, Some(new_tint), &theme));
        assert!(!boxed_stop.set_tint_colors(w, Some(new_tint), &theme));
    }

    let r_blk = app
        .window(wid)
        .expect("w")
        .node_rect(custom_blocked.root())
        .expect("blk");
    app.click(wid, r_blk.center().x.0, r_blk.center().y.0);
    let r_dis = app
        .window(wid)
        .expect("w")
        .node_rect(boxed_dis.root())
        .expect("dis");
    app.click(wid, r_dis.center().x.0, r_dis.center().y.0);
    assert_eq!(blocked_clicks.get(), 0);

    app.window_mut(wid)
        .expect("w")
        .focus_node(custom_surface.root(), true);
    app.key_tap(wid, KeyCode::Escape, Modifiers::empty());
    assert_eq!(clicks.get(), 1);
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    assert_eq!(clicks.get(), 2);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(custom_surface.set_active(w, true, &theme));
        assert!(!custom_surface.set_active(w, true, &theme));
        assert!(custom_tint.set_tone(w, ButtonTone::Primary, &theme));
        assert!(!custom_tint.set_tone(w, ButtonTone::Primary, &theme));
        assert!(custom_tint.set_loading(w, true, &theme));
        assert!(!custom_tint.set_loading(w, true, &theme));
        custom_tint.set_label(w, "Ignored");
        custom_tint.set_inline_label(w, Some(SmolStr::new_static("X")), &theme);

        let dead_node = custom_tint.root();
        w.remove_node(dead_node);
        custom_tint.sync_theme(w, &theme);
        assert!(!custom_tint.set_tone(w, ButtonTone::Danger, &theme));
        assert!(!custom_tint.set_active(w, true, &theme));
        assert!(!custom_tint.set_loading(w, false, &theme));
        assert!(!custom_tint.set_tint_colors(w, Some(ButtonTintColors::danger(&theme)), &theme));
    }
}

#[test]
fn segmented_control_mount_custom_scroll_and_dead_guards() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "seg-custom-test",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let selected_log = Rc::new(RefCell::new(Vec::new()));

    let (scroll_node, mut seg_no_cb, mut seg_with_cb) = {
        let win = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(win, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let sc = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .size(px(300.0), px(80.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.enable_scroll(sc, ScrollAxes::Vertical);

        let (h1, slots1) = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .tabular(true)
        .mount_custom(&mut ctx, sc, |c, btn, idx, _| {
            c.text_plain(
                btn,
                if idx == 0 { "0" } else { "1" },
                c.theme.text_style(TextRole::CompactLabel, Color::WHITE),
            )
        });
        assert_eq!(slots1.len(), 2);

        let log = Rc::clone(&selected_log);
        let (h2, slots2) = SegmentedControl::new(
            vec![
                SegmentedOption::new("x", "X"),
                SegmentedOption::new("y", "Y"),
            ],
            0,
        )
        .size(ControlSize::Sm)
        .mount_custom_with(
            &mut ctx,
            sc,
            |c, btn, idx, _| {
                c.text_plain(
                    btn,
                    if idx == 0 { "X" } else { "Y" },
                    c.theme.text_style(TextRole::CompactLabel, Color::WHITE),
                )
            },
            move |idx| {
                log.borrow_mut().push(idx);
            },
        );
        assert_eq!(slots2.len(), 2);

        let _spacer = ctx.mount_box(
            sc,
            LayoutStyle::default()
                .size(px(100.0), px(400.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        (sc, h1, h2)
    };

    let _ = app.step_window(wid, 16.0).expect("init");
    let seg_btn1 = app.window(wid).expect("w").children(seg_with_cb.root())[2];
    let seg_r = app.window(wid).expect("w").node_screen_rect(seg_btn1);
    app.click(wid, seg_r.center().x.0, seg_r.center().y.0);
    assert_eq!(*selected_log.borrow(), vec![1]);

    let r = app
        .window(wid)
        .expect("w")
        .node_rect(scroll_node)
        .expect("scroll rect");
    app.scroll(wid, r.origin.x.0 + 10.0, r.origin.y.0 + 10.0, 0.0, -40.0);
    let _ = app.step_window(wid, 16.0).expect("scroll");

    {
        let w = app.window_mut(wid).expect("w");
        seg_with_cb.set_selected(w, 1, &theme);
        seg_with_cb.set_disabled(w, true, &theme);
        seg_with_cb.set_labels(w, &[SmolStr::new_static("X"), SmolStr::new_static("Y")]);

        let dead_seg = seg_no_cb.root();
        w.remove_node(dead_seg);
        assert!(!seg_no_cb.set_selected(w, 1, &theme));
        assert!(!seg_no_cb.set_disabled(w, true, &theme));
        seg_no_cb.set_labels(w, &[SmolStr::new_static("A")]);
    }
}

#[test]
fn button_set_icon_active_disabled_surface_and_tint_only_branches() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "button-batch-update",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (mut surf, mut tint_def, mut tint_custom) = {
        let win = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(win, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        let surf = Button::icon(IconName::Star, "Fav")
            .tone(ButtonTone::Ghost)
            .mount(&mut ctx, root);
        let tint_def = Button::icon(IconName::Bell, "Alert")
            .style(ButtonStyle::TintOnly)
            .mount(&mut ctx, root);
        let tint_custom = Button::icon(IconName::Star, "Vis")
            .style(ButtonStyle::TintOnly)
            .tint_colors(ButtonTintColors::accent(&theme))
            .mount(&mut ctx, root);
        (surf, tint_def, tint_custom)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(!surf.set_icon_active_disabled(w, IconName::Star, false, false, &theme));
        assert!(surf.set_icon_active_disabled(w, IconName::Star, false, true, &theme));
        assert!(surf.set_icon_active_disabled(w, IconName::Star, true, true, &theme));
        assert!(surf.set_icon_active_disabled(w, IconName::StarFill, true, true, &theme));
        assert!(surf.set_icon_active_disabled(w, IconName::Star, false, false, &theme));

        assert!(!tint_def.set_icon_active_disabled(w, IconName::Bell, false, false, &theme));
        assert!(tint_def.set_icon_active_disabled(w, IconName::Bell, false, true, &theme));
        assert!(tint_def.set_icon_active_disabled(w, IconName::Bell, false, false, &theme));
        assert!(tint_def.set_icon_active_disabled(w, IconName::Bell, true, false, &theme));
        assert!(tint_def.set_icon_active_disabled(w, IconName::BellSlash, true, false, &theme));

        assert!(tint_custom.set_icon_active_disabled(w, IconName::StarFill, true, false, &theme));
        assert!(tint_custom.set_icon_active_disabled(w, IconName::StarFill, true, true, &theme));
        assert!(tint_custom.set_icon_active_disabled(w, IconName::Star, true, true, &theme));

        let dead = surf.root();
        w.remove_node(dead);
        assert!(!surf.set_icon_active_disabled(w, IconName::StarFill, true, false, &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("after");
}
