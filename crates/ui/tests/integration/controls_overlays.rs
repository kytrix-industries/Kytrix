use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ui::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        button::ButtonTone,
        feedback::{ToastHost, ToastItem, ToastTone},
        icon::IconName,
        menu::{ContextMenu, DropdownMenu, MenuEntry, MenuItem},
        overlay::{ConfirmDialog, HoverCard, ModalPreset, ModalShell, Popover},
        select::{Combobox, MultiCombobox, MultiSelect, Select, SelectOption},
        tooltip::Tooltip,
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    interaction::{PopupAlign, PopupSide},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{ControlSize, MarketColorScheme, Theme, ThemeConfig},
    tooltip::{TooltipContent, TooltipSource, TooltipStyle},
    tree::FocusPolicy,
};

#[test]
fn portal_survival_modal_confirm_dialog_and_toast_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "overlays-portal",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let confirmed = Rc::new(Cell::new(0u32));
    let cancelled = Rc::new(Cell::new(0u32));
    let theme = Theme::dark();
    let (mut toasts, t1_id, modal, non_dism_dlg, dlg) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut toasts = ToastHost::mount(&mut ctx);
        assert!(toasts.is_empty());
        let t1_id = toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Info, "Msg 1")
                .detail("Details")
                .duration_s(1.0),
            &theme,
        );
        toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Success, "Msg 2"),
            &theme,
        );
        toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Warning, "Msg 3"),
            &theme,
        );
        toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Danger, "Msg 4"),
            &theme,
        );
        assert_eq!(toasts.len(), 3);

        let modal = ModalShell::new("Order Confirm")
            .subtitle("Verify fields")
            .preset(ModalPreset::Form)
            .width(px(320.0))
            .max_height(px(300.0))
            .show_footer(true)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let _ = (
            modal.id(),
            modal.scrim(),
            modal.panel(),
            modal.body(),
            modal.footer(),
        );

        let non_dism_dlg = ConfirmDialog::new("Locked")
            .dismissible(false)
            .show_confirm(false)
            .cancel_label("Back")
            .animate_enter(false)
            .mount_with(&mut ctx, || {}, || {}, None);

        let c = Rc::clone(&confirmed);
        let x = Rc::clone(&cancelled);
        let dlg = ConfirmDialog::new("Delete?")
            .description("Cannot undo")
            .confirm_label("Yes", ButtonTone::Danger)
            .animate_enter(false)
            .mount_with(
                &mut ctx,
                move || c.set(c.get() + 1),
                move || x.set(x.get() + 1),
                None,
            );
        (toasts, t1_id, modal, non_dism_dlg, dlg)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let _ = toasts.root();
    {
        let w = app.window_mut(wid).expect("w");
        let root = w.root();
        w.clear_children(root);
        assert!(w.top_popup_root().is_some());
        let _ = toasts.dismiss(w, t1_id, &theme);
        toasts.tick(w, 10.0, &theme);
    }
    app.key_tap(wid, KeyCode::Escape, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("esc peel");
    {
        let w = app.window_mut(wid).expect("w");
        let _ = non_dism_dlg.dismiss(w);
        let _ = dlg.dismiss(w);
        let _ = modal.dismiss(w);
    }
    let _ = app.step_window(wid, 16.0).expect("dismissed");
    assert_eq!(confirmed.get(), 0);
    assert_eq!(cancelled.get(), 0);
    toasts.clear(app.window_mut(wid).expect("w"), &theme);

    assert_eq!(ModalPreset::Confirm.clamp_width(px(f32::NAN)), px(400.0));
    assert_eq!(ModalPreset::SplitPicker.clamp_width(px(800.0)), px(800.0));
    let (btn_conf, btn_canc) = (Rc::clone(&confirmed), Rc::clone(&cancelled));
    let dlg_ok = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ConfirmDialog::new("Confirm Action")
            .animate_enter(false)
            .mount_with(
                &mut ctx,
                move || btn_conf.set(btn_conf.get() + 1),
                move || btn_canc.set(btn_canc.get() + 1),
                None,
            )
    };
    let _ = app.step_window(wid, 16.0).expect("dlg_ok layout");
    let ok_footer = dlg_ok.footer().expect("footer");
    let ok_btns = app.window(wid).expect("w").children(ok_footer);
    let ok_confirm_rect = app
        .window(wid)
        .expect("w")
        .node_rect(ok_btns[1])
        .expect("confirm rect");
    app.click(
        wid,
        ok_confirm_rect.center().x.0,
        ok_confirm_rect.center().y.0,
    );
    let _ = app.step_window(wid, 16.0).expect("confirm click");
    assert_eq!(confirmed.get(), 1);

    let (btn_conf2, btn_canc2) = (Rc::clone(&confirmed), Rc::clone(&cancelled));
    let dlg_cancel = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ConfirmDialog::new("Cancel Action")
            .animate_enter(false)
            .mount_with(
                &mut ctx,
                move || btn_conf2.set(btn_conf2.get() + 1),
                move || btn_canc2.set(btn_canc2.get() + 1),
                None,
            )
    };
    let _ = app.step_window(wid, 16.0).expect("dlg_cancel layout");
    let cancel_footer = dlg_cancel.footer().expect("footer");
    let cancel_btns = app.window(wid).expect("w").children(cancel_footer);
    let cancel_rect = app
        .window(wid)
        .expect("w")
        .node_rect(cancel_btns[0])
        .expect("cancel rect");
    app.click(wid, cancel_rect.center().x.0, cancel_rect.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("cancel click");
    assert_eq!(cancelled.get(), 1);

    let scrim_modal = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ModalShell::new("Scrim Dismiss")
            .preset(ModalPreset::SplitPicker)
            .dismissible(true)
            .show_close_button(true)
            .animate_enter(false)
            .mount(&mut ctx, None)
    };
    let _ = app.step_window(wid, 16.0).expect("scrim modal");
    assert!(app.window(wid).expect("w").is_alive(scrim_modal.panel()));
    app.click(wid, 4.0, 4.0);
    let _ = app.step_window(wid, 16.0).expect("scrim click");
}

#[test]
fn select_combobox_multiselect_and_multicombobox_exhaustive() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "select-multi",
            LogicalSize::new(px(900.0), px(640.0)),
            ScaleFactor::new(1.5),
        )
        .expect("win");
    let theme: Arc<Theme> = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: false,
    });
    let opts: Vec<SelectOption> = (0..40)
        .map(|i| {
            SelectOption::new(format!("id-{i}"), format!("Venue #{i:02}"))
                .trigger_label(format!("V{i}"))
                .icon(IconName::Settings)
                .meta(format!("Tier-{}", i % 3))
        })
        .collect();
    let (mut sel, icon_sel, mut cb, mut ms, mut mc) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
        );
        let sel = Select::new(opts.clone(), Some(0))
            .placeholder("Choose")
            .popup_min_width(px(180.0))
            .max_popup_height(px(220.0))
            .popup_side(PopupSide::Top)
            .popup_align(PopupAlign::End)
            .leading_icon(IconName::Search)
            .tooltip("Venue select")
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, root, |_| {});
        let icon_sel = Select::new(opts.clone(), Some(0))
            .icon_only_trigger(true)
            .fit_content(true)
            .size(ControlSize::Sm)
            .mount(&mut ctx, root);
        let cb = Combobox::new(opts.clone(), Some(0))
            .size(ControlSize::Md)
            .mount_with(&mut ctx, root, |_| {});
        let ms = MultiSelect::new(opts.clone(), vec![0, 1])
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(&mut ctx, root, |_| {});
        let mc = MultiCombobox::new(opts.clone(), vec![0, 1, 2])
            .size(ControlSize::Md)
            .mount_with(&mut ctx, root, |_| {});
        Select::new(Vec::new(), None)
            .disabled(true)
            .mount(&mut ctx, root);
        (sel, icon_sel, cb, ms, mc)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window(wid).expect("w");
        let wr = w.node_rect(sel.root()).expect("wr").size.width.0;
        let ir = w.node_rect(icon_sel.root()).expect("ir").size.width.0;
        assert!(ir < wr);
        assert_eq!(w.node_rect(ms.root()).expect("msr").size.height.0, 24.0);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel.open(w, true));
        assert!(sel.is_open());
    }
    let _ = app.step_window(wid, 16.0).expect("sel open");
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("sel nav");
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("sel choose");
    assert_eq!(sel.selected(), Some(opts.len() - 1));
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("sel click open");
    if let Some(panel) = app.window(wid).expect("w").top_popup_root() {
        let mut hit = None;
        let mut stack = vec![panel];
        while let Some(n) = stack.pop() {
            if let Some(r) = app.window(wid).expect("w").node_rect(n)
                && r.size.height.0 <= 36.0
                && r.size.height.0 >= 16.0
                && app
                    .window(wid)
                    .expect("w")
                    .children(n)
                    .iter()
                    .any(|c| app.window(wid).expect("w").text(*c).is_some())
            {
                hit = Some(r.center());
                break;
            }
            stack.extend(app.window(wid).expect("w").children(n));
        }
        if let Some(pt) = hit {
            app.click(wid, pt.x.0, pt.y.0);
            let _ = app.step_window(wid, 16.0).expect("sel row click");
        }
    }
    {
        let w = app.window_mut(wid).expect("w");
        let _ = sel.close(w);
        assert!(sel.set_selected(w, None, &theme));
        assert!(sel.set_selected(w, Some(2), &theme));
        sel.set_options(w, opts.clone(), Some(0), &theme);
        assert!(sel.set_disabled(w, true, &theme));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(mc.open(w, false));
        assert!(mc.is_open());
    }
    let _ = app.step_window(wid, 16.0).expect("mc open");
    if let Some(panel) = app.window(wid).expect("w").top_popup_root() {
        let mut stack = vec![panel];
        let mut search_node = None;
        while let Some(n) = stack.pop() {
            if app.window(wid).expect("w").editor(n).is_some() {
                search_node = Some(n);
                break;
            }
            stack.extend(app.window(wid).expect("w").children(n));
        }
        if let Some(sn) = search_node {
            app.window_mut(wid)
                .expect("w")
                .set_editor_text_undoable(sn, "Venue #0", true);
            let _ = app.step_window(wid, 16.0);
            app.window_mut(wid)
                .expect("w")
                .set_editor_text_undoable(sn, "", true);
            let _ = app.step_window(wid, 16.0);
        }
    }
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("mc enter");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(mc.toggle(w, 4, &theme));
        assert!(mc.set_selected(w, vec![0, 5], &theme));
        mc.set_options(w, opts.clone(), vec![1], &theme);
        assert!(ms.set_selected(w, vec![0, 1, 2], &theme));
        assert!(ms.toggle(w, 3, &theme));
        assert!(ms.select_all(w, &theme));
        assert!(ms.clear(w, &theme));
        assert!(ms.set_selected(w, vec![2, 1, 0, 2], &theme));
        assert!(ms.open(w, false));
        let _ = mc.close(w);
    }
    let _ = app.step_window(wid, 16.0).expect("ms open");
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("ms keys");
    let ms_r = app
        .window(wid)
        .expect("w")
        .node_rect(ms.root())
        .expect("ms rect");
    app.click(wid, ms_r.right().0 - 10.0, ms_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("ms clear click");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(ms.close(w) || !ms.is_open());
        assert!(cb.set_selected(w, Some(4), &theme));
        assert!(cb.set_selected(w, None, &theme));
        assert!(cb.open(w, false));
        assert!(cb.is_open());
    }
    let _ = app.step_window(wid, 16.0).expect("cb open");
    if let Some(panel) = app.window(wid).expect("w").top_popup_root() {
        let mut stack = vec![panel];
        let mut search_node = None;
        while let Some(n) = stack.pop() {
            if app.window(wid).expect("w").editor(n).is_some() {
                search_node = Some(n);
                break;
            }
            stack.extend(app.window(wid).expect("w").children(n));
        }
        if let Some(sn) = search_node {
            app.window_mut(wid)
                .expect("w")
                .set_editor_text_undoable(sn, "Venue #1", true);
            app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
            let _ = app.step_window(wid, 16.0);
            app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
            app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
            app.key_tap(wid, KeyCode::Home, Modifiers::empty());
            app.key_tap(wid, KeyCode::End, Modifiers::empty());
            app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
            let _ = app.step_window(wid, 16.0);
        }
    }
    {
        let w = app.window_mut(wid).expect("w");
        let _ = (cb.root(), cb.selected());
        cb.set_options(w, opts.clone(), Some(2), &theme);
        assert!(cb.set_disabled(w, true, &theme));
        let _ = ms.selected();
        let _ = ms.is_open();
        assert!(ms.select_all(w, &theme));
        assert!(ms.clear(w, &theme));
        ms.set_options(w, opts, vec![0], &theme);
        let _ = ms.set_disabled(w, true, &theme);
        let _ = (mc.root(), mc.selected());
        let _ = mc.select_all(w, &theme);
        let _ = mc.clear(w, &theme);
        let _ = mc.set_disabled(w, true, &theme);
        let _ = cb.close(w);
        let _ = ms.close(w);
    }
    let _ = app.step_window(wid, 16.0).expect("multi settle");
}

#[test]
fn dropdown_context_menu_popover_hover_card_and_tooltip_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "menus-popovers",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let triggered = Rc::new(Cell::new(0u32));
    let theme = Theme::dark();
    let (anchor, ctx_target, dd, ctx_menu, pop_once, mut pop, mut hc) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let anchor = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(32.0)),
            Default::default(),
        );
        let ctx_target = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(32.0)),
            Default::default(),
        );
        let c = Rc::clone(&triggered);
        let dd = DropdownMenu::new(vec![
            MenuEntry::Item(
                MenuItem::new("copy", "Copy")
                    .icon(IconName::Copy)
                    .shortcut("Ctrl+C")
                    .checked(true),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(MenuItem::new("del", "Delete").danger(true)),
            MenuEntry::Item(MenuItem::new("off", "Off").disabled(true)),
        ])
        .side(PopupSide::Bottom)
        .align(PopupAlign::Start)
        .min_width(px(180.0))
        .open(&mut ctx, anchor, move |_| c.set(c.get() + 1));

        let cm = ContextMenu::new(vec![MenuEntry::Item(MenuItem::new("close", "Close"))])
            .min_width(px(160.0));
        cm.attach(&mut ctx, ctx_target, |_| {});
        let ctx_menu = cm.open_at(&mut ctx, LogicalPoint::new(px(100.0), px(100.0)), |_| {});

        let pop_once = Popover::new()
            .width(px(180.0))
            .max_height(px(120.0))
            .padding(LogicalEdges::all(px(8.0)))
            .trap_focus(false)
            .animate_enter(false)
            .open_anchored(&mut ctx, anchor, |_, _| {}, None);
        let pop = Popover::new()
            .side(PopupSide::Bottom)
            .mount_persistent(&mut ctx, |_, _| {});
        let hc_spec = HoverCard::new().width(px(180.0)).animate_enter(false);
        hc_spec.attach(&mut ctx, ctx_target, |_, _| {});
        let hc_once = hc_spec.open_anchored(&mut ctx, anchor, |_, _| {});
        let _ = hc_once.root();
        hc_once.dismiss(ctx.window, &theme);
        let hc = hc_spec.mount_persistent(&mut ctx, |_, _| {});
        Tooltip::plain("Detailed info").attach(&mut ctx, anchor);
        Tooltip::plain("Secondary tip").attach(&mut ctx, ctx_target);
        (anchor, ctx_target, dd, ctx_menu, pop_once, pop, hc)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let rich_tip = TooltipSource::Static(TooltipContent::rich("r", vec![]));
    assert!(format!("{rich_tip:?}").starts_with("Static("));
    assert_eq!(
        format!("{:?}", TooltipSource::Dynamic(Rc::new(|| None))),
        "Dynamic(..)"
    );
    assert_eq!(TooltipSource::Static("hi".into()).static_text(), Some("hi"));
    assert!(
        TooltipContent::default()
            .with_tabular_nums(true)
            .tabular_nums
    );
    let anchor_c = app
        .window(wid)
        .expect("w")
        .node_rect(anchor)
        .expect("ar")
        .center();
    let target_c = app
        .window(wid)
        .expect("w")
        .node_rect(ctx_target)
        .expect("tr")
        .center();
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: anchor_c,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 500.0).expect("tooltip activate");
    {
        let w = app.window_mut(wid).expect("w");
        w.set_tooltip(anchor, Some("Updated tooltip".into()));
        w.set_tooltip_style(TooltipStyle {
            backdrop_blur: px(16.0),
            ..Default::default()
        });
    }
    let _ = app.step_window(wid, 16.0).expect("tooltip style update");
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: target_c,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app
        .step_window(wid, 16.0)
        .expect("warm hover + hovercard enter");
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("hovercard leave");
    {
        let w = app.window_mut(wid).expect("w");
        pop.show_anchored(w, anchor, &theme);
        hc.show_at_point(
            w,
            LogicalPoint::new(px(620.0), px(460.0)),
            Some(LogicalSize::new(px(140.0), px(80.0))),
            &theme,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("show");
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(10.0), px(10.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("pointer enter ignored");
    assert_eq!(triggered.get(), 0);
    let _ = (
        Popover::default(),
        HoverCard::default(),
        pop.root(),
        pop.is_visible(),
        pop_once.id(),
        pop_once.panel(),
        dd.id(),
        dd.panel(),
    );
    {
        let w = app.window_mut(wid).expect("w");
        let _ = pop_once.dismiss(w);
        let _ = ctx_menu.close(w);
        let _ = dd.close(w);
    }
    let dd2 = {
        let c = Rc::clone(&triggered);
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        DropdownMenu::new(vec![
            MenuEntry::Item(MenuItem::new("copy", "Copy")),
            MenuEntry::Item(MenuItem::new("del", "Delete")),
        ])
        .open(&mut ctx, anchor, move |_| c.set(c.get() + 1))
    };
    let _ = app.step_window(wid, 16.0).expect("dd2 layout");
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("dd2 keys");
    let first_dd_row = app.window(wid).expect("w").children(dd2.panel())[0];
    let dd_row_c = app
        .window(wid)
        .expect("w")
        .node_rect(first_dd_row)
        .expect("row rect")
        .center();
    app.click(wid, dd_row_c.x.0, dd_row_c.y.0);
    let _ = app.step_window(wid, 16.0).expect("dd2 click");
    assert_eq!(triggered.get(), 1);
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: target_c,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0);
    {
        let w = app.window_mut(wid).expect("w");
        pop.apply_theme(w, &theme);
        pop.hide(w, &theme);
        pop.unmount(w);
        hc.hide(w, &theme);
        hc.unmount(w);
        let _ = dd2.close(w);
    }
    let _ = app.step_window(wid, 16.0).expect("cleanup");
}

#[test]
fn select_dynamic_trigger_icon_shows_hides_and_tints() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "select-dynamic-icon",
            LogicalSize::new(px(720.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let p = theme.palette;
    let venue_opts = vec![
        SelectOption::new("all", "All Venues"),
        SelectOption::new("poly", "Polymarket").icon(IconName::BrandPolymarket),
        SelectOption::new("kalshi", "Kalshi").icon(IconName::BrandKalshi),
    ];
    let tz_opts = vec![
        SelectOption::new("utc", "UTC"),
        SelectOption::new("ny", "New York").icon(IconName::Clock),
    ];
    let icon_only_opts = vec![
        SelectOption::new("a", "Alpha"),
        SelectOption::new("b", "Beta").icon(IconName::Star),
    ];
    let plain_opts = vec![
        SelectOption::new("p1", "Plain One"),
        SelectOption::new("p2", "Plain Two"),
    ];

    let (mut venue_sel, mut ghost_lead_sel, mut icon_only_sel, mut plain_sel) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .gap(px(8.0), px(0.0))
                .padding(LogicalEdges::all(px(12.0))),
        );
        let venue_sel = Select::new(venue_opts, Some(0))
            .size(ControlSize::Xs)
            .width(px(150.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let ghost_lead_sel = Select::new(tz_opts, Some(0))
            .size(ControlSize::Xs)
            .ghost(true)
            .leading_icon(IconName::Globe)
            .animate_enter(false)
            .mount(&mut ctx, root);
        let icon_only_sel = Select::new(icon_only_opts, None)
            .size(ControlSize::Xs)
            .icon_only_trigger(true)
            .fit_content(true)
            .animate_enter(false)
            .mount(&mut ctx, root);
        let plain_sel = Select::new(plain_opts.clone(), Some(0))
            .size(ControlSize::Xs)
            .animate_enter(false)
            .mount(&mut ctx, root);
        (venue_sel, ghost_lead_sel, icon_only_sel, plain_sel)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let (venue_icon, venue_label, ghost_icon, icon_only_node) = {
        let w = app.window(wid).expect("w");
        let vc = w.children(venue_sel.root());
        assert_eq!(vc.len(), 3);
        assert_eq!(w.node_rect(vc[0]).expect("hidden icon").size.width.0, 0.0);

        let gc = w.children(ghost_lead_sel.root());
        assert_eq!(gc.len(), 3);
        let gimg = w.image_content(gc[0]).expect("ghost lead img");
        assert_eq!(gimg.resource_id, IconName::Globe.resource_id());
        assert_eq!(gimg.tint, p.text_muted);

        let ic = w.children(icon_only_sel.root());
        assert_eq!(ic.len(), 2);
        let iimg = w.image_content(ic[0]).expect("icon only img");
        assert_eq!(iimg.resource_id, IconName::Activity.resource_id());
        assert_eq!(iimg.tint, p.text_muted);

        let pc = w.children(plain_sel.root());
        assert_eq!(pc.len(), 2);

        (vc[0], vc[1], gc[0], ic[0])
    };

    {
        let w = app.window_mut(wid).expect("w");
        assert!(venue_sel.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("open with icon None");
    {
        let w = app.window_mut(wid).expect("w");
        assert_eq!(
            w.node_rect(venue_icon).expect("still hidden").size.width.0,
            0.0
        );
        assert!(venue_sel.close(w));
    }
    let _ = app.step_window(wid, 16.0).expect("close with icon None");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(venue_sel.set_selected(w, Some(1), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("select polymarket");
    {
        let w = app.window(wid).expect("w");
        let r = w.node_rect(venue_icon).expect("shown icon");
        assert_eq!(r.size.width.0, 12.0);
        assert_eq!(r.size.height.0, 12.0);
        let img = w.image_content(venue_icon).expect("poly img");
        assert_eq!(img.resource_id, IconName::BrandPolymarket.resource_id());
        assert_eq!(img.tint, p.text_primary);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(venue_sel.set_selected(w, Some(2), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("select kalshi");
    {
        let w = app.window(wid).expect("w");
        let img = w.image_content(venue_icon).expect("kalshi img");
        assert_eq!(img.resource_id, IconName::BrandKalshi.resource_id());
        assert_eq!(img.tint, p.text_primary);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(venue_sel.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("open tint accent");
    {
        let w = app.window_mut(wid).expect("w");
        assert_eq!(
            w.image_content(venue_icon).expect("open img").tint,
            p.accent
        );
        assert_eq!(
            w.text_content(venue_label)
                .and_then(|c| c.style_override.as_ref())
                .expect("lbl style")
                .color,
            p.accent
        );
        assert!(venue_sel.set_selected(w, Some(1), &theme));
        let img = w.image_content(venue_icon).expect("open swap img");
        assert_eq!(img.resource_id, IconName::BrandPolymarket.resource_id());
        assert_eq!(img.tint, p.accent);
        assert!(venue_sel.set_disabled(w, true, &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("disable closes popup");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(!venue_sel.is_open());
        assert_eq!(
            w.image_content(venue_icon).expect("disabled img").tint,
            p.text_primary
        );
        assert_eq!(w.visual_style(venue_sel.root()).expect("vis").opacity, 0.45);
        assert!(venue_sel.set_disabled(w, false, &theme));
        assert!(venue_sel.set_selected(w, Some(0), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("hide icon again");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.children(venue_sel.root()).len(), 3);
        assert_eq!(
            w.node_rect(venue_icon).expect("re-hidden").size.width.0,
            0.0
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(ghost_lead_sel.open(w, false));
        assert_eq!(
            w.image_content(ghost_icon).expect("ghost open").tint,
            p.accent
        );
        assert!(ghost_lead_sel.close(w));
        assert_eq!(
            w.image_content(ghost_icon).expect("ghost closed").tint,
            p.text_muted
        );
        assert!(ghost_lead_sel.set_selected(w, Some(1), &theme));
        let img = w.image_content(ghost_icon).expect("ghost opt icon");
        assert_eq!(img.resource_id, IconName::Clock.resource_id());
        assert_eq!(img.tint, p.text_secondary);
        assert!(ghost_lead_sel.set_selected(w, None, &theme));
        let fallback = w.image_content(ghost_icon).expect("ghost fallback");
        assert_eq!(fallback.resource_id, IconName::Globe.resource_id());
        assert_eq!(fallback.tint, p.text_muted);

        assert!(icon_only_sel.set_selected(w, Some(0), &theme));
        let io_act = w.image_content(icon_only_node).expect("io activity");
        assert_eq!(io_act.resource_id, IconName::Activity.resource_id());
        assert_eq!(io_act.tint, p.text_primary);
        assert!(icon_only_sel.set_selected(w, Some(1), &theme));
        let io_star = w.image_content(icon_only_node).expect("io star");
        assert_eq!(io_star.resource_id, IconName::Star.resource_id());
        assert_eq!(io_star.tint, p.text_primary);
        assert!(icon_only_sel.open(w, false));
        assert_eq!(
            w.image_content(icon_only_node).expect("io open").tint,
            p.accent
        );
        assert!(icon_only_sel.close(w));

        let upgraded = vec![
            SelectOption::new("h1", "All"),
            SelectOption::new("h2", "Hyperliquid").icon(IconName::BrandHyperliquid),
        ];
        plain_sel.set_options(w, upgraded, Some(1), &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("lazy mount icon");
    {
        let w = app.window_mut(wid).expect("w");
        let pc = w.children(plain_sel.root());
        assert_eq!(pc.len(), 3);
        let lazy_img = w.image_content(pc[0]).expect("lazy icon at index 0");
        assert_eq!(
            lazy_img.resource_id,
            IconName::BrandHyperliquid.resource_id()
        );
        assert_eq!(lazy_img.tint, p.text_primary);
        assert_eq!(w.node_rect(pc[0]).expect("lazy rect").size.width.0, 12.0);
        plain_sel.set_options(w, plain_opts, Some(0), &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("lazy icon hide");
    {
        let w = app.window(wid).expect("w");
        let pc = w.children(plain_sel.root());
        assert_eq!(w.node_rect(pc[0]).expect("hidden lazy").size.width.0, 0.0);
    }
}

#[test]
fn select_fill_width_expands_and_ellipsizes_narrow() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "select-fill-width",
            LogicalSize::new(px(640.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let opts = vec![
        SelectOption::new("all", "All Categories"),
        SelectOption::new(
            "long",
            "Very Long Prediction Market Category Name That Must Ellipsize Cleanly",
        ),
    ];

    let (bar, right_sib, mut fill_sel, mut bare_fill_sel) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .gap(px(0.0), px(12.0))
                .padding(LogicalEdges::all(px(12.0))),
        );
        let bar = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(500.0))
                .height(px(32.0))
                .align_center()
                .gap(px(8.0), px(0.0)),
            Default::default(),
        );
        let _left_sib = ctx.mount_box(
            bar,
            LayoutStyle::default()
                .size(px(80.0), px(24.0))
                .flex_shrink(0.0),
            Default::default(),
        );
        let fill_sel = Select::new(opts.clone(), Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .fill_width(true)
            .popup_min_width(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, bar);
        let right_sib = ctx.mount_box(
            bar,
            LayoutStyle::default()
                .size(px(80.0), px(24.0))
                .flex_shrink(0.0),
            Default::default(),
        );

        let narrow_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(100.0))
                .height(px(32.0))
                .align_center(),
            Default::default(),
        );
        let bare_fill_sel = Select::new(opts, Some(0))
            .size(ControlSize::Xs)
            .fill_width(true)
            .animate_enter(false)
            .mount(&mut ctx, narrow_host);
        (bar, right_sib, fill_sel, bare_fill_sel)
    };
    let _ = app.step_window(wid, 16.0).expect("wide init");

    {
        let w = app.window(wid).expect("w");
        let sel_r = w.node_rect(fill_sel.root()).expect("sel wide");
        let right_r = w.node_rect(right_sib).expect("right wide");
        assert!((sel_r.size.width.0 - 324.0).abs() < 1.0);
        assert!((right_r.origin.x.0 - (sel_r.right().0 + 8.0)).abs() < 1.0);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(fill_sel.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("open wide");
    {
        let w = app.window_mut(wid).expect("w");
        let panel = w.top_popup_root().expect("wide popup");
        let popup_w = w.node_rect(panel).expect("popup rect").size.width.0;
        assert!((popup_w - 324.0).abs() < 1.0);
        assert!(fill_sel.close(w));
        assert!(fill_sel.set_selected(w, Some(1), &theme));
        let _ = w.set_layout_style(
            bar,
            LayoutStyle::default()
                .row()
                .width(px(240.0))
                .height(px(32.0))
                .align_center()
                .gap(px(8.0), px(0.0)),
        );
    }
    let _ = app.step_window(wid, 16.0).expect("narrow shrink");

    {
        let w = app.window(wid).expect("w");
        let bar_r = w.node_rect(bar).expect("bar narrow");
        let sel_r = w.node_rect(fill_sel.root()).expect("sel narrow");
        let right_r = w.node_rect(right_sib).expect("right narrow");
        assert!((sel_r.size.width.0 - 64.0).abs() < 1.0);
        assert!((right_r.size.width.0 - 80.0).abs() < 0.5);
        assert!(right_r.right().0 <= bar_r.right().0 + 0.5);

        let kids = w.children(fill_sel.root());
        let label_node = kids[0];
        let chev_node = kids[1];
        let lbl_r = w.node_rect(label_node).expect("lbl narrow");
        let chev_r = w.node_rect(chev_node).expect("chev narrow");
        assert!(lbl_r.right().0 <= chev_r.origin.x.0 + 0.5);
        let ts = w
            .text_content(label_node)
            .and_then(|c| c.style_override.as_ref())
            .expect("lbl ts");
        assert_eq!(ts.overflow, ui::text::shaper::TextOverflow::Ellipsis);
        assert_eq!(ts.max_lines, Some(1));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(fill_sel.open(w, false));
    }
    let _ = app
        .step_window(wid, 16.0)
        .expect("open narrow with min width");
    {
        let w = app.window_mut(wid).expect("w");
        let panel = w.top_popup_root().expect("narrow popup");
        let popup_w = w.node_rect(panel).expect("popup rect").size.width.0;
        assert!((popup_w - 160.0).abs() < 1.0);
        assert!(fill_sel.close(w));
        assert!(bare_fill_sel.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("open bare fill narrow");
    {
        let w = app.window_mut(wid).expect("w");
        let panel = w.top_popup_root().expect("bare popup");
        let popup_w = w.node_rect(panel).expect("bare popup rect").size.width.0;
        assert!((popup_w - 100.0).abs() < 1.0);
        assert!(bare_fill_sel.close(w));
    }
}

#[test]
fn modal_shell_flush_body_removes_body_padding() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "modal-flush-body",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (default_modal, default_child) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let modal = ModalShell::new("Default")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let child = ctx.mount_box(
            modal.body(),
            LayoutStyle::default().width_percent(1.0).height(px(80.0)),
            Default::default(),
        );
        (modal, child)
    };
    let _ = app.step_window(wid, 16.0).expect("default modal");
    {
        let w = app.window_mut(wid).expect("w");
        let body_r = w.node_rect(default_modal.body()).expect("default body");
        let child_r = w.node_rect(default_child).expect("default child");
        assert!((child_r.origin.x.0 - body_r.origin.x.0 - 12.0).abs() < 0.5);
        assert!((child_r.origin.y.0 - body_r.origin.y.0 - 12.0).abs() < 0.5);
        assert!((body_r.size.width.0 - child_r.size.width.0 - 24.0).abs() < 0.5);
        assert!(default_modal.dismiss(w));
    }
    let _ = app.step_window(wid, 250.0).expect("dismiss default");

    let (flush_modal, flush_child) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let modal = ModalShell::new("Flush")
            .preset(ModalPreset::Form)
            .flush_body(true)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let child = ctx.mount_box(
            modal.body(),
            LayoutStyle::default().width_percent(1.0).height(px(80.0)),
            Default::default(),
        );
        (modal, child)
    };
    let _ = app.step_window(wid, 16.0).expect("flush modal");
    {
        let w = app.window(wid).expect("w");
        let body_r = w.node_rect(flush_modal.body()).expect("flush body");
        let child_r = w.node_rect(flush_child).expect("flush child");
        assert!((child_r.origin.x.0 - body_r.origin.x.0).abs() < 0.5);
        assert!((child_r.origin.y.0 - body_r.origin.y.0).abs() < 0.5);
        assert!((child_r.size.width.0 - body_r.size.width.0).abs() < 0.5);
    }
}

#[test]
fn combobox_clearable_placeholder_sync_theme_and_zero_churn() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "combobox-clearable",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let asia_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: true,
    });
    let opts = vec![
        SelectOption::new("w0", "Alpha Whale"),
        SelectOption::new("w1", "Beta Fund"),
        SelectOption::new("w2", "Gamma Vault"),
    ];
    let changes: Rc<RefCell<Vec<Option<usize>>>> = Rc::new(RefCell::new(Vec::new()));
    let legacy_picks: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));

    let (mut cb, cb_legacy) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
        );
        let ch = Rc::clone(&changes);
        let cb = Combobox::new(opts.clone(), Some(0))
            .placeholder("All wallets")
            .leading_icon(IconName::Wallet)
            .clearable(true)
            .size(ControlSize::Xs)
            .width(px(180.0))
            .animate_enter(false)
            .mount_clearable_with(&mut ctx, root, move |sel| {
                ch.borrow_mut().push(sel);
            });
        let lp = Rc::clone(&legacy_picks);
        let cb_legacy = Combobox::new(opts.clone(), Some(1))
            .placeholder("Legacy")
            .clearable(true)
            .size(ControlSize::Xs)
            .width(px(160.0))
            .animate_enter(false)
            .mount_with(&mut ctx, root, move |idx| {
                lp.borrow_mut().push(idx);
            });
        (cb, cb_legacy)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let (clear_btn, clear_center, legacy_clear_center) = {
        let w = app.window(wid).expect("w");
        let find_clear = |root| {
            w.children(root)
                .into_iter()
                .find(|&c| w.a11y_role(c) == Some(accesskit::Role::Button))
                .expect("clear button")
        };
        let cbtn = find_clear(cb.root());
        assert_eq!(w.focus_policy(cbtn), FocusPolicy::None);
        let r = w.node_rect(cbtn).expect("clear rect");
        assert!((r.size.width.0 - 16.0).abs() < 0.5);
        assert!((r.size.height.0 - 16.0).abs() < 0.5);
        let lbtn = find_clear(cb_legacy.root());
        let lr = w.node_rect(lbtn).expect("legacy clear rect");
        (cbtn, r.center(), lr.center())
    };

    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb.set_selected(w, Some(1), &theme));
        assert_eq!(cb.selected(), Some(1));
    }
    let switch_out = app.step_window(wid, 16.0).expect("switch selected");
    assert!(!switch_out.did_layout);
    assert!(switch_out.did_paint);

    app.click(wid, clear_center.x.0, clear_center.y.0);
    let _ = app.step_window(wid, 16.0).expect("click clear");
    assert_eq!(cb.selected(), None);
    assert!(!cb.is_open());
    assert_eq!(*changes.borrow(), vec![None]);
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.a11y_label(cb.root()), Some("All wallets"));
        assert_eq!(w.a11y_value(cb.root()), None);
        let r = w.node_rect(clear_btn).expect("hidden clear rect");
        assert!(r.size.width.0 <= 0.5);
    }

    app.click(wid, legacy_clear_center.x.0, legacy_clear_center.y.0);
    let _ = app.step_window(wid, 16.0).expect("click legacy clear");
    assert_eq!(cb_legacy.selected(), None);
    assert!(legacy_picks.borrow().is_empty());

    {
        let w = app.window_mut(wid).expect("w");
        assert!(!cb.clear(w));
        assert!(cb.set_placeholder(w, "全部钱包"));
        assert!(!cb.set_placeholder(w, "全部钱包"));
        assert_eq!(w.a11y_label(cb.root()), Some("全部钱包"));
        assert!(cb.open(w, false));
        assert!(cb.is_open());
        cb.sync_theme(w, &asia_theme);
    }
    let _ = app.step_window(wid, 16.0).expect("open + sync_theme");
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("pick option");
    assert_eq!(cb.selected(), Some(1));
    assert!(!cb.is_open());
    assert_eq!(*changes.borrow(), vec![None, Some(1)]);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb.set_placeholder(w, "All wallets v2"));
        assert_eq!(w.a11y_label(cb.root()), Some("Beta Fund"));
        assert!(cb.set_disabled(w, true, &asia_theme));
    }
    let _ = app.step_window(wid, 16.0).expect("disabled hides clear");
    {
        let w = app.window(wid).expect("w");
        assert!(w.node_rect(clear_btn).expect("disabled clear").size.width.0 <= 0.5);
    }
    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb.set_disabled(w, false, &asia_theme));
        assert!(cb.clear(w));
        assert_eq!(cb.selected(), None);
        assert_eq!(w.a11y_label(cb.root()), Some("All wallets v2"));
        cb.set_options(w, opts, Some(2), &asia_theme);
        assert_eq!(cb.selected(), Some(2));
        cb.sync_theme(w, &theme);
        w.remove_node(cb.root());
        assert!(!cb.clear(w));
        assert!(!cb.set_placeholder(w, "dead"));
        cb.sync_theme(w, &asia_theme);
    }
}

#[test]
fn persistent_hover_card_hidden_has_zero_backdrop_blurs_and_accurate_dom_visibility() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "persistent-hc-blur",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let mut hc = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        HoverCard::new()
            .width(px(180.0))
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, root| {
                c.mount_box(
                    root,
                    LayoutStyle::default().size(px(160.0), px(48.0)),
                    Default::default(),
                );
            })
    };
    let _ = app.step_window(wid, 16.0).expect("init hidden");
    assert_eq!(app.inspect_scene(wid).expect("snap").backdrop_blur_count, 0);
    let dom_hidden = dump_dom_nodes(app.window(wid).expect("w"));
    assert!(
        !dom_hidden
            .iter()
            .find(|n| n.id == hc.root())
            .expect("hc")
            .visible
    );

    {
        let w = app.window_mut(wid).expect("w");
        hc.show_at_point(w, LogicalPoint::new(px(100.0), px(100.0)), None, &theme);
    }
    let show_out = app.step_window(wid, 16.0).expect("show");
    assert!(!show_out.did_layout);
    assert_eq!(app.inspect_scene(wid).expect("snap").backdrop_blur_count, 1);
    let dom_shown = dump_dom_nodes(app.window(wid).expect("w"));
    assert!(
        dom_shown
            .iter()
            .find(|n| n.id == hc.root())
            .expect("hc")
            .visible
    );

    {
        let w = app.window_mut(wid).expect("w");
        hc.show_at_point(w, LogicalPoint::new(px(140.0), px(120.0)), None, &theme);
    }
    let move_out = app.step_window(wid, 16.0).expect("move while visible");
    assert!(move_out.motion_only_update);
    assert!(!move_out.did_layout && !move_out.did_paint);

    {
        let w = app.window_mut(wid).expect("w");
        hc.hide(w, &theme);
    }
    let hide_out = app.step_window(wid, 16.0).expect("hide");
    assert!(!hide_out.did_layout);
    assert_eq!(app.inspect_scene(wid).expect("snap").backdrop_blur_count, 0);
    let dom_after_hide = dump_dom_nodes(app.window(wid).expect("w"));
    assert!(
        !dom_after_hide
            .iter()
            .find(|n| n.id == hc.root())
            .expect("hc")
            .visible
    );
}

#[test]
fn hover_card_padding_locked_to_8px_all_sides_across_entry_points_and_dpi() {
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    for scale in [ScaleFactor::ONE, ScaleFactor::new(1.5)] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let wid = app
            .create_window("hc-pad-8px", LogicalSize::new(px(480.0), px(320.0)), scale)
            .expect("win");
        let (hc_persist, persist_child, hc_anchored, anchored_child) = {
            let w = app.window_mut(wid).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let anchor = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(40.0), px(20.0)),
                Default::default(),
            );
            let mut p_child = None;
            let hc_p = HoverCard::cursor_follow()
                .animate_enter(false)
                .mount_persistent(&mut ctx, |c, card_root| {
                    p_child = Some(c.mount_box(
                        card_root,
                        LayoutStyle::default().size(px(120.0), px(40.0)),
                        Default::default(),
                    ));
                });
            let mut a_child = None;
            let hc_a = HoverCard::new().animate_enter(false).open_anchored(
                &mut ctx,
                anchor,
                |c, card_root| {
                    a_child = Some(c.mount_box(
                        card_root,
                        LayoutStyle::default().size(px(100.0), px(32.0)),
                        Default::default(),
                    ));
                },
            );
            (
                hc_p,
                p_child.expect("persist child"),
                hc_a,
                a_child.expect("anchored child"),
            )
        };
        let _ = app.step_window(wid, 16.0).expect("layout");
        let w = app.window(wid).expect("w");
        let pad = theme.spacing.sm.0;
        assert!((pad - 8.0).abs() < 1e-4);

        let p_card_g = w.node_geometry(hc_persist.root()).expect("p card geom");
        let p_child_g = w.node_geometry(persist_child).expect("p child geom");
        assert!((p_child_g.local_rect.origin.x.0 - pad).abs() < 0.05);
        assert!((p_child_g.local_rect.origin.y.0 - pad).abs() < 0.05);
        assert!((p_card_g.local_rect.size.width.0 - (120.0 + pad * 2.0)).abs() < 0.05);
        assert!((p_card_g.local_rect.size.height.0 - (40.0 + pad * 2.0)).abs() < 0.05);

        let a_card_g = w.node_geometry(hc_anchored.root()).expect("a card geom");
        let a_child_g = w.node_geometry(anchored_child).expect("a child geom");
        assert!((a_child_g.local_rect.origin.x.0 - pad).abs() < 0.05);
        assert!((a_child_g.local_rect.origin.y.0 - pad).abs() < 0.05);
        assert!((a_card_g.local_rect.size.width.0 - (100.0 + pad * 2.0)).abs() < 0.05);
        assert!((a_card_g.local_rect.size.height.0 - (32.0 + pad * 2.0)).abs() < 0.05);
    }
}
