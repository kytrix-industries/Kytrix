use std::{cell::Cell, rc::Rc};

use smol_str::format_smolstr;
use ui::{
    color::Color,
    controls::{
        button::{
            Button, ButtonStyle, ButtonTintColors, ButtonTone, SegmentedControl, SegmentedOption,
        },
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader, ProgressBar, RatioBar, Spinner,
        },
        forms::{FormField, Kbd, SectionCard, SettingRow},
        input::{NumberInput, SearchInput, SecretInput, TextInput},
        navigation::ScrollArea,
        pane::{FloatingCanvasToolbar, PaneFooter, PaneHeader, PaneToolbar},
        slider::Slider,
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, RadioCard, RadioGroup, RadioOption, Switch},
    },
    error::NodeError,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    finance::{
        metric::{FeedStatus, FeedStatusPill},
        mode_glyph::{MarketModeGlyph, MarketModeGlyphKind},
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{
            OverlayDirection, OverlayTransition, attach_input_motion, attach_row_motion,
            wire_click_handler,
        },
        surface::CanvasRoot,
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{FontFamilyRole, LayoutStyle, VisualStyle},
    theme::{ControlSize, MarketColorScheme, Theme, ThemeConfig},
    tree::ScrollAxes,
};

#[test]
fn button_icon_button_checkbox_switch_radio_controls_exhaustive() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "controls-inputs",
            LogicalSize::new(px(640.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicks = Rc::new(Cell::new(0u32));
    let cb_toggles = Rc::new(Cell::new(0u32));
    let sw_toggles = Rc::new(Cell::new(0u32));
    let (mut buy_btn, mut disabled_btn, mut cb, mut sw, mut rg, rc, mut ib, mut ib_tint) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(6.0)),
        );

        let c1 = Rc::clone(&clicks);
        let buy_btn = Button::new("Buy")
            .tone(ButtonTone::Buy)
            .size(ControlSize::Md)
            .leading_icon(IconName::Check)
            .trailing_icon(IconName::ChevronRight)
            .tabular(true)
            .mount_with(&mut ctx, root, move || c1.set(c1.get() + 1));

        let c2 = Rc::clone(&clicks);
        let disabled_btn =
            Button::new("Disabled")
                .disabled(true)
                .mount_with(&mut ctx, root, move || c2.set(c2.get() + 100));

        for tone in [
            ButtonTone::Default,
            ButtonTone::Primary,
            ButtonTone::Sell,
            ButtonTone::Success,
            ButtonTone::Danger,
            ButtonTone::Ghost,
        ] {
            Button::new("Tone")
                .tone(tone)
                .size(ControlSize::Xs)
                .active(true)
                .full_width(true)
                .mount(&mut ctx, root);
        }

        let ib = Button::icon(IconName::Settings, "Settings")
            .style(ButtonStyle::Surface)
            .active(true)
            .tooltip("Settings")
            .mount_with(&mut ctx, root, || {});

        let ib_tint = Button::icon(IconName::Close, "Close")
            .style(ButtonStyle::TintOnly)
            .tint_colors(ButtonTintColors::accent(&theme))
            .disabled(true)
            .mount(&mut ctx, root);
        let _ = (
            ButtonTintColors::neutral(&theme),
            ButtonTintColors::muted(&theme),
            ButtonTintColors::danger(&theme),
            ButtonTintColors::buy(&theme),
            ButtonTintColors::sell(&theme),
            ButtonTintColors::success(&theme),
        );

        let cbt = Rc::clone(&cb_toggles);
        let cb = Checkbox::new("Agree", CheckState::Unchecked)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, root, move || cbt.set(cbt.get() + 1));
        Checkbox::new("Indet", CheckState::Indeterminate)
            .size(ControlSize::Md)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});

        let swt = Rc::clone(&sw_toggles);
        let sw = Switch::new(false)
            .label("Turbo")
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, root, move || swt.set(swt.get() + 1));
        Switch::new(true)
            .size(ControlSize::Md)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});

        let rg = RadioGroup::new(
            vec![
                RadioOption::new("m1", "Limit").description("Maker"),
                RadioOption::new("m2", "Market").disabled(true),
                RadioOption::new("m3", "Stop"),
            ],
            Some(0),
        )
        .horizontal(true)
        .mount_with(&mut ctx, root, |_| {});

        let rc = RadioCard::new("Pro")
            .description("Low fee")
            .selected(false)
            .mount_with(&mut ctx, root, || {});
        (buy_btn, disabled_btn, cb, sw, rg, rc, ib, ib_tint)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let br = app
        .window(wid)
        .expect("w")
        .node_rect(buy_btn.root())
        .expect("br");
    app.click(wid, br.center().x.0, br.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("click buy");
    assert_eq!(clicks.get(), 1);

    let dr = app
        .window(wid)
        .expect("w")
        .node_rect(disabled_btn.root())
        .expect("dr");
    app.click(wid, dr.center().x.0, dr.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("click disabled");
    assert_eq!(clicks.get(), 1);

    {
        let w = app.window_mut(wid).expect("w");
        let _ = (
            buy_btn.label_node(),
            buy_btn.icon_node(),
            buy_btn.trailing_icon_node(),
            buy_btn.tone(),
            buy_btn.style(),
            buy_btn.active(),
            buy_btn.disabled(),
            buy_btn.loading(),
            ib.root(),
            ib.icon_node(),
            ib.disabled(),
            ib.loading(),
            ib.active(),
            ib.icon(),
        );
        assert!(buy_btn.set_label(w, "Confirm Buy"));
        assert!(buy_btn.set_tone(w, ButtonTone::Primary, &theme));
        assert!(buy_btn.set_active(w, true, &theme));
        assert!(buy_btn.set_loading(w, true, &theme));
        assert!(buy_btn.set_loading(w, false, &theme));
        assert!(disabled_btn.set_disabled(w, false, &theme));

        assert!(ib.set_icon(w, IconName::Check, &theme));
        assert!(ib.set_active(w, false, &theme));
        assert!(ib.set_tone(w, ButtonTone::Primary, &theme));
        assert!(ib.set_loading(w, true, &theme));
        assert!(ib.set_loading(w, false, &theme));
        assert!(ib_tint.set_disabled(w, false, &theme));
    }

    let cbr = app
        .window(wid)
        .expect("w")
        .node_rect(cb.root())
        .expect("cbr");
    app.click(wid, cbr.center().x.0, cbr.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("cb click");
    assert_eq!(cb_toggles.get(), 1);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb.set_state(w, CheckState::Checked, &theme));
        assert!(cb.set_state(w, CheckState::Indeterminate, &theme));
        assert!(cb.set_disabled(w, true, &theme));
        assert!(cb.disabled());
        let _ = (cb.box_node(), cb.check_node(), cb.dash_node());
    }

    let swr = app
        .window(wid)
        .expect("w")
        .node_rect(sw.root())
        .expect("swr");
    app.click(wid, swr.center().x.0, swr.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("sw click");
    assert_eq!(sw_toggles.get(), 1);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sw.set_checked(w, true, &theme));
        assert!(sw.set_disabled(w, true, &theme));
        assert!(sw.disabled());
        let _ = (sw.track(), sw.thumb());
    }
    for _ in 0..20 {
        let _ = app.step_window(wid, 16.0).expect("sw settle");
    }
    assert!(sw.checked());

    {
        let w = app.window_mut(wid).expect("w");
        assert_eq!(rg.selected(), Some(0));
        assert!(rg.set_selected(w, Some(2), &theme));
        assert!(rg.set_disabled(w, true, &theme));
        assert!(rg.disabled());
        let dead = rc.root();
        w.remove_node(dead);
        assert!(!buy_btn.set_disabled(w, false, &theme) || !w.is_alive(dead));
    }
}

#[test]
fn segmented_tab_bar_display_badges_forms_pane_glyph_and_brand_loader() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "segmented-tabs-forms",
            LogicalSize::new(px(720.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });
    let (
        seg_xs,
        seg_sm,
        mut seg_md,
        mut tabs,
        mut badge,
        mut alert,
        mut prog,
        mut ratio,
        mut field,
        mut glyph,
        loader,
    ) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(6.0)),
        );

        let (_hdr_root, hdr_left, _hdr_right) = PaneHeader::new()
            .title("Terminal")
            .icon(IconName::Settings)
            .bottom_divider(true)
            .mount(&mut ctx, root);
        let tabs = TabBar::new(
            vec![
                TabItem::new("orders", "Orders"),
                TabItem::new("trades", "Trades"),
                TabItem::new("bal", "Balances"),
            ],
            0,
        )
        .flush_bottom(true)
        .mount_with(&mut ctx, hdr_left, |_| {});
        PaneToolbar::default();
        PaneFooter::default();
        let fct = FloatingCanvasToolbar::default()
            .inset_x(px(8.0))
            .inset_y(px(8.0))
            .mount(&mut ctx, root);
        assert!(ctx.window.is_alive(fct));

        let seg_xs = SegmentedControl::new(
            vec![
                SegmentedOption::icon("1m", IconName::Clock, "1m").tooltip("1m"),
                SegmentedOption::new("5m", "5m"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount_with(&mut ctx, root, |_| {});
        let seg_sm = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .size(ControlSize::Sm)
        .mount(&mut ctx, root);
        let seg_md = SegmentedControl::new(
            vec![
                SegmentedOption::new("x", "X"),
                SegmentedOption::new("y", "Y"),
                SegmentedOption::new("z", "Z"),
            ],
            0,
        )
        .size(ControlSize::Md)
        .mount_with(&mut ctx, root, |_| {});
        SegmentedControl::new(vec![SegmentedOption::new("c1", "C1")], 0).mount_custom_with(
            &mut ctx,
            root,
            |ctx, slot, _, _| ctx.mount_box(slot, LayoutStyle::default(), Default::default()),
            |_| {},
        );

        let badge = Badge::new("LIVE")
            .tone(BadgeTone::Success)
            .live_dot(true)
            .tabular(true)
            .mount(&mut ctx, root);
        for t in [
            BadgeTone::Neutral,
            BadgeTone::Accent,
            BadgeTone::Warning,
            BadgeTone::Danger,
            BadgeTone::Info,
        ] {
            Badge::new("T").tone(t).mount(&mut ctx, root);
        }
        let prog = ProgressBar::new(0.65)
            .height(px(6.0))
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, root);
        let ratio = RatioBar::new(0.6).height(px(6.0)).mount(&mut ctx, root);
        Spinner::new(px(16.0))
            .color(Color::WHITE)
            .mount(&mut ctx, root);
        let alert = AlertBanner::new("Margin", AlertTone::Warning)
            .detail("Check collateral")
            .mount(&mut ctx, root);
        for t in [AlertTone::Info, AlertTone::Success, AlertTone::Danger] {
            AlertBanner::new("A", t).mount(&mut ctx, root);
        }
        Kbd::new("Ctrl+K").mount(&mut ctx, root);

        let sec = SectionCard::new()
            .title("Sec")
            .description("Desc")
            .padding(LogicalEdges::all(px(8.0)))
            .gap(px(6.0))
            .mount(&mut ctx, root);
        let (_srow, _slot) = SettingRow::new("Opt")
            .description("Help")
            .control_width(px(100.0))
            .mount_with(&mut ctx, sec, |_, _| {});
        let (field, _) = FormField::new("Field")
            .required(true)
            .helper("Helper text")
            .error("Err text")
            .mount_with(&mut ctx, sec, |ctx, slot| {
                ctx.mount_box(slot, LayoutStyle::default(), Default::default())
            });
        let _ = (field.root(), field.slot());

        for st in [
            FeedStatus::Connected {
                latency_ms: 12,
                hz: 60,
            },
            FeedStatus::Reconnecting { attempt: 1, max: 5 },
            FeedStatus::Stale,
            FeedStatus::Disconnected,
        ] {
            FeedStatusPill::new(st).mount(&mut ctx, root);
        }

        let glyph = MarketModeGlyph::new(MarketModeGlyphKind::OrderBookBoth)
            .active(true)
            .mount(&mut ctx, root);
        for kind in [
            MarketModeGlyphKind::StreamUnified,
            MarketModeGlyphKind::StreamSplit,
            MarketModeGlyphKind::UpOnly,
            MarketModeGlyphKind::DownOnly,
        ] {
            MarketModeGlyph::new(kind)
                .active(false)
                .mount(&mut ctx, root);
        }

        let loader = BrandLoader::new(px(10.0)).mount(&mut ctx, root);
        assert!(matches!(
            ctx.window
                .create_box(loader, LayoutStyle::default(), Default::default()),
            Err(NodeError::LeafParent)
        ));
        (
            seg_xs, seg_sm, seg_md, tabs, badge, alert, prog, ratio, field, glyph, loader,
        )
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_rect(seg_xs.root()).expect("xs").size.height.0, 24.0);
        assert_eq!(w.node_rect(seg_sm.root()).expect("sm").size.height.0, 28.0);
        assert_eq!(w.node_rect(seg_md.root()).expect("md").size.height.0, 32.0);
        assert!(w.node_rect(loader).expect("loader").size.width.0 >= 16.0);
        assert_eq!(glyph.kind(), MarketModeGlyphKind::OrderBookBoth);
        assert!(glyph.active());
        assert_eq!(field.error(), Some("Err text"));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(!seg_md.disabled());
        assert_eq!(seg_md.buttons().len(), 3);
        let _ = w.focus_node(seg_md.buttons()[0], true);
        let mut ictx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let interactive_box = ictx.mount_box(
            ictx.root(),
            LayoutStyle::default().size(px(20.0), px(20.0)),
            Default::default(),
        );
        attach_row_motion(&mut ictx, interactive_box, Color::TRANSPARENT, false);
        attach_row_motion(&mut ictx, interactive_box, Color::hex(0x111111), true);
        attach_input_motion(
            &mut ictx,
            interactive_box,
            Color::hex(0x111111),
            Color::hex(0x222222),
            true,
            true,
        );
        wire_click_handler(&mut ictx, interactive_box, true, || {});
        wire_click_handler(&mut ictx, interactive_box, false, || {});
        let ov_box = ictx.mount_box(
            ictx.root(),
            LayoutStyle::default().size(px(20.0), px(20.0)),
            Default::default(),
        );
        OverlayTransition::animate_enter(&mut ictx, ov_box, OverlayDirection::FromLeft);
        OverlayTransition::animate_enter(&mut ictx, ov_box, OverlayDirection::FromRight);
        ictx.window.remove_node(ov_box);
        OverlayTransition::animate_exit_and_remove(
            ictx.window,
            ov_box,
            &theme,
            OverlayDirection::Center,
        );
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowLeft, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    app.key_tap(wid, KeyCode::Tab, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("roving keys");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(seg_md.set_selected(w, 1, &theme));
        assert!(!seg_md.set_selected(w, 1, &theme));
        assert!(seg_md.set_selected(w, 99, &theme));
        assert_eq!(seg_md.selected(), 2);
        assert!(seg_md.set_disabled(w, true, &theme));
        assert!(seg_md.disabled());

        assert_eq!(tabs.tabs().len(), 3);
        assert_eq!(tabs.active(), 0);
        assert!(tabs.set_active(w, 1, &theme));
        assert!(tabs.set_disabled(w, true, &theme));
        assert!(tabs.disabled());

        badge.set_content(w, "OFFLINE", BadgeTone::Danger, &theme);
        let _ = badge.tone();
        alert.set_content(w, AlertTone::Success, "Ok", Some("All good".into()), &theme);
        let _ = (alert.root(), alert.tone());
        assert!(prog.set_value(w, 0.9));
        let _ = (prog.root(), prog.value());
        assert!(ratio.set_ratio(w, f32::NAN));
        let _ = (ratio.root(), ratio.up_ratio());
        field.set_error(w, None, &theme);
        field.set_helper(w, Some("Updated".into()), &theme);
        field.set_helper(w, None, &theme);
        assert!(glyph.sync(w, &theme, false));
        let _ = glyph.node();
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("key");
}

#[test]
fn kbd_handle_updates_active_keys_and_theme_in_place() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "kbd-handle",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let p = theme.palette;
    let mut handle = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row());
        Kbd::new("Shift").mount_handle(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.is_alive(handle.node()));
        assert!(w.is_alive(handle.label_node()));
        let vis0 = w.visual_style(handle.node()).expect("vis0");
        assert_eq!(vis0.background, p.control);
        assert_eq!(vis0.border.width, px(0.0));
        assert_eq!(vis0.corner_radius.top_left, theme.radius.base);
        let txt0 = w.text_content(handle.label_node()).expect("txt0");
        assert_eq!(txt0.text, "Shift");
        assert_eq!(
            txt0.style_override.as_ref().expect("style0").color,
            p.text_secondary
        );

        handle.set_active(w, false, &theme);
        let vis_noop = w.visual_style(handle.node()).expect("vis_noop");
        assert_eq!(vis_noop.background, p.control);

        handle.set_active(w, true, &theme);
        let vis_act = w.visual_style(handle.node()).expect("vis_act");
        assert_eq!(vis_act.background, p.accent_soft);
        assert_eq!(vis_act.border.width, px(0.0));
        let txt_act = w.text_content(handle.label_node()).expect("txt_act");
        assert_eq!(
            txt_act.style_override.as_ref().expect("style_act").color,
            p.accent
        );

        handle.set_active(w, true, &theme);
        handle.set_keys(w, "Ctrl+Shift");
        assert_eq!(
            w.text_content(handle.label_node()).expect("keys").text,
            "Ctrl+Shift"
        );

        let asia = Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::Asia,
            reduce_motion: false,
        });
        handle.refresh_theme(w, &asia);
        assert_eq!(
            w.visual_style(handle.node()).expect("vis_asia").background,
            asia.palette.accent_soft
        );

        handle.set_active(w, false, &theme);
        let vis_rest = w.visual_style(handle.node()).expect("vis_rest");
        assert_eq!(vis_rest.background, p.control);
        assert_eq!(vis_rest.border.width, px(0.0));
        assert_eq!(
            w.text_content(handle.label_node())
                .expect("txt_rest")
                .style_override
                .as_ref()
                .expect("style_rest")
                .color,
            p.text_secondary
        );

        w.remove_node(handle.node());
        handle.refresh_theme(w, &theme);
    }
}

#[test]
fn slider_pointer_drag_keyboard_a11y_scroll_and_handle_updates() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "slider-controls",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let last_change = Rc::new(Cell::new(-1.0f32));
    let last_commit = Rc::new(Cell::new(-1.0f32));
    let change_count = Rc::new(Cell::new(0u32));
    let commit_count = Rc::new(Cell::new(0u32));

    let (mut sl_main, mut sl_xs, sl_cont, sl_dis, mut sl_scroll, scroll_vp) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );

        let lc = Rc::clone(&last_change);
        let lcm = Rc::clone(&last_commit);
        let cc = Rc::clone(&change_count);
        let cmc = Rc::clone(&commit_count);
        let sl_main = Slider::new(0.0, 100.0, 20.0)
            .step(5.0)
            .page_step(20.0)
            .size(ControlSize::Sm)
            .width(px(280.0))
            .label("Master")
            .value_text(|v| format_smolstr!("{v:.0}%"))
            .mount_with_commit(
                &mut ctx,
                root,
                move |v| {
                    lc.set(v);
                    cc.set(cc.get() + 1);
                },
                move |v| {
                    lcm.set(v);
                    cmc.set(cmc.get() + 1);
                },
            );

        let sl_xs = Slider::new(100.0, 0.0, 150.0)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, root, |_| {});

        let sl_cont = Slider::new(f32::NAN, f32::INFINITY, f32::NAN)
            .step(0.0)
            .page_step(-1.0)
            .size(ControlSize::Md)
            .width(px(200.0))
            .mount(&mut ctx, root);

        let sl_dis = Slider::new(0.0, 100.0, 40.0)
            .width(px(200.0))
            .disabled(true)
            .mount_with_commit(&mut ctx, root, |_| {}, |_| {});

        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(240.0), px(80.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let vp = sa.viewport();
        let sl_scroll = Slider::new(0.0, 100.0, 50.0)
            .width(px(200.0))
            .value_text(|v| format_smolstr!("{v:.0}%"))
            .mount(&mut ctx, vp);
        ctx.mount_box(
            vp,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(300.0))
                .flex_shrink(0.0),
            Default::default(),
        );

        Icon::new(IconName::ArrowCounterClockwise)
            .size(px(16.0))
            .mount(&mut ctx, root);

        (sl_main, sl_xs, sl_cont, sl_dis, sl_scroll, vp)
    };

    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(sl_main.value(), 20.0);
    assert_eq!(sl_xs.value(), 100.0);
    assert_eq!(sl_cont.value(), 0.0);
    assert!(sl_dis.disabled());
    assert!(!sl_main.is_dragging());

    let track_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(sl_main.track());
    let hit_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(sl_main.hit_node());
    assert!(track_r.size.width.0 > 100.0);
    assert_eq!(hit_r.size.height.0, theme.control_geom.slider_hit_height.0);
    assert_eq!(
        track_r.size.height.0,
        theme.control_geom.slider_track_height.0
    );

    {
        let w = app.window(wid).expect("w");
        assert_eq!(
            w.a11y_role(sl_main.hit_node()),
            Some(accesskit::Role::Slider)
        );
        assert_eq!(w.a11y_label(sl_main.hit_node()), Some("Master"));
        assert_eq!(w.a11y_value(sl_main.hit_node()), Some("20%"));
        let dump = ui::headless::dump_dom_nodes(w);
        let hit_dump = dump
            .iter()
            .find(|n| n.id == sl_main.hit_node())
            .expect("hit dump");
        assert_eq!(hit_dump.a11y_numeric, Some((20.0, 0.0, 100.0)));
    }

    let mid_x = track_r.origin.x.0 + track_r.size.width.0 * 0.5;
    let mid_y = hit_r.center().y.0;
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(mid_x), px(mid_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("down");
    assert!(sl_main.is_dragging());
    assert_eq!(sl_main.value(), 50.0);
    assert_eq!(last_change.get(), 50.0);
    assert_eq!(commit_count.get(), 0);
    assert!(!app.focus_visible(wid));

    let three_quarter_x = track_r.origin.x.0 + track_r.size.width.0 * 0.75;
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(three_quarter_x), px(mid_y + 40.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("drag move");
    assert!(sl_main.is_dragging());
    assert!((sl_main.value() - 75.0).abs() <= 5.0);

    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(three_quarter_x), px(mid_y + 40.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("up");
    assert!(!sl_main.is_dragging());
    assert_eq!(commit_count.get(), 1);
    assert_eq!(last_commit.get(), sl_main.value());

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(track_r.origin.x.0), px(mid_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(sl_main.is_dragging());
    app.inject_input(wid, InputKind::PointerCancel);
    let _ = app.step_window(wid, 16.0).expect("cancel");
    assert!(!sl_main.is_dragging());
    assert_eq!(sl_main.value(), 0.0);
    assert_eq!(commit_count.get(), 2);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.focus_node(sl_main.hit_node(), true));
    }
    assert!(app.focus_visible(wid));

    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    assert_eq!(sl_main.value(), 5.0);
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    assert_eq!(sl_main.value(), 10.0);
    app.key_tap(wid, KeyCode::PageUp, Modifiers::empty());
    assert_eq!(sl_main.value(), 30.0);
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    assert_eq!(sl_main.value(), 25.0);
    app.key_tap(wid, KeyCode::ArrowLeft, Modifiers::empty());
    assert_eq!(sl_main.value(), 20.0);
    app.key_tap(wid, KeyCode::PageDown, Modifiers::empty());
    assert_eq!(sl_main.value(), 0.0);
    let commits_at_min = commit_count.get();
    app.key_tap(wid, KeyCode::ArrowLeft, Modifiers::empty());
    assert_eq!(sl_main.value(), 0.0);
    assert_eq!(commit_count.get(), commits_at_min);
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    assert_eq!(sl_main.value(), 100.0);
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    assert_eq!(sl_main.value(), 0.0);
    app.key_tap(wid, KeyCode::KeyA, Modifiers::empty());

    let dis_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(sl_dis.hit_node());
    app.click(wid, dis_r.center().x.0, dis_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("disabled click");
    assert_eq!(sl_dis.value(), 40.0);

    let thumb_before = app
        .window(wid)
        .expect("w")
        .node_motion(sl_scroll.thumb())
        .rect_override()
        .expect("scroll thumb rect");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.set_scroll_offset(scroll_vp, LogicalPoint::new(px(0.0), px(24.0))));
    }
    let _ = app.step_window(wid, 16.0).expect("scroll sync");
    let thumb_after = app
        .window(wid)
        .expect("w")
        .node_motion(sl_scroll.thumb())
        .rect_override()
        .expect("scroll thumb rect after");
    assert!((thumb_before[1] - thumb_after[1] - 24.0).abs() < 0.5);

    {
        let w = app.window_mut(wid).expect("w");
        let ch_before = change_count.get();
        assert!(sl_main.set_value(w, 65.0, &theme));
        assert!(!sl_main.set_value(w, 65.0, &theme));
        assert_eq!(sl_main.value(), 65.0);
        assert_eq!(change_count.get(), ch_before);
        assert!(sl_main.set_disabled(w, true, &theme));
        assert!(!sl_main.set_disabled(w, true, &theme));
        assert!(sl_main.disabled());
        assert!(sl_main.set_disabled(w, false, &theme));
        assert!(!sl_main.disabled());
        let _ = (sl_xs.fill(), sl_scroll.set_value(w, 25.0, &theme));

        w.remove_node(sl_xs.root());
        assert!(!sl_xs.set_value(w, 10.0, &theme));
        assert!(!sl_xs.set_disabled(w, true, &theme));
    }
}

#[test]
fn slider_boundary_cases_min_eq_max_negative_fractional_cancel_and_mid_drag_disable() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "slider-boundaries",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let change_count = Rc::new(Cell::new(0u32));
    let commit_count = Rc::new(Cell::new(0u32));

    let (mut sl_eq, mut sl_neg, sl_frac, mut sl_mid_dis, mut sl_scroll, scroll_vp) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );

        let sl_eq = Slider::new(50.0, 50.0, 25.0)
            .width(px(180.0))
            .mount_with_commit(&mut ctx, root, |_| {}, |_| {});

        let sl_neg = Slider::new(-10.0, 5.0, -0.5)
            .step(0.5)
            .page_step(2.0)
            .width(px(180.0))
            .mount(&mut ctx, root);

        let sl_frac = Slider::new(0.0, 1.0, 0.25)
            .step(0.05)
            .page_step(0.2)
            .width(px(180.0))
            .mount(&mut ctx, root);

        let cc = Rc::clone(&change_count);
        let cmc = Rc::clone(&commit_count);
        let sl_mid_dis = Slider::new(0.0, 100.0, 20.0)
            .step(1.0)
            .width(px(180.0))
            .mount_with_commit(
                &mut ctx,
                root,
                move |_| cc.set(cc.get() + 1),
                move |_| cmc.set(cmc.get() + 1),
            );

        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(240.0), px(80.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let vp = sa.viewport();
        let sl_scroll = Slider::new(0.0, 100.0, 60.0)
            .width(px(200.0))
            .mount(&mut ctx, vp);
        ctx.mount_box(
            vp,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(300.0))
                .flex_shrink(0.0),
            Default::default(),
        );

        (sl_eq, sl_neg, sl_frac, sl_mid_dis, sl_scroll, vp)
    };

    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(sl_eq.value(), 50.0);
    assert_eq!(sl_neg.value(), -0.5);
    assert!((sl_frac.value() - 0.25).abs() < 1e-6);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(!sl_eq.set_value(w, 100.0, &theme));
        assert_eq!(sl_eq.value(), 50.0);
        assert!(w.focus_node(sl_eq.hit_node(), true));
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(wid, KeyCode::PageUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    assert_eq!(sl_eq.value(), 50.0);

    let eq_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(sl_eq.hit_node());
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(eq_r.origin.x.0 + 10.0), px(eq_r.center().y.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(sl_eq.is_dragging());
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(eq_r.origin.x.0 + 900.0), px(eq_r.center().y.0 + 400.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(sl_eq.value(), 50.0);
    app.inject_input(wid, InputKind::PointerCancel);
    assert!(!sl_eq.is_dragging());
    assert_eq!(sl_eq.value(), 50.0);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.focus_node(sl_neg.hit_node(), true));
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    assert_eq!(sl_neg.value().to_bits(), 0.0f32.to_bits());
    app.key_tap(wid, KeyCode::ArrowLeft, Modifiers::empty());
    assert_eq!(sl_neg.value(), -0.5);
    app.key_tap(wid, KeyCode::PageDown, Modifiers::empty());
    assert_eq!(sl_neg.value(), -2.5);
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    assert_eq!(sl_neg.value(), -10.0);
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    assert_eq!(sl_neg.value(), 5.0);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sl_neg.set_value(w, -99.0, &theme));
        assert_eq!(sl_neg.value(), -10.0);
        assert!(sl_neg.set_value(w, 99.0, &theme));
        assert_eq!(sl_neg.value(), 5.0);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.focus_node(sl_frac.hit_node(), true));
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    assert!((sl_frac.value() - 0.30).abs() < 1e-5);
    app.key_tap(wid, KeyCode::PageUp, Modifiers::empty());
    assert!((sl_frac.value() - 0.50).abs() < 1e-5);
    app.key_tap(wid, KeyCode::PageDown, Modifiers::empty());
    assert!((sl_frac.value() - 0.30).abs() < 1e-5);

    let mid_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(sl_mid_dis.track());
    let mid_y = app
        .window(wid)
        .expect("w")
        .node_screen_rect(sl_mid_dis.hit_node())
        .center()
        .y
        .0;
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(mid_r.origin.x.0 + mid_r.size.width.0 * 0.5), px(mid_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(sl_mid_dis.is_dragging());
    let val_before_disable = sl_mid_dis.value();
    let ch_before_disable = change_count.get();
    let cmt_before_disable = commit_count.get();
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sl_mid_dis.set_disabled(w, true, &theme));
    }
    assert!(!sl_mid_dis.is_dragging());
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(mid_r.origin.x.0 + mid_r.size.width.0), px(mid_y)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(mid_r.origin.x.0 + mid_r.size.width.0), px(mid_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("disabled mid-drag up");
    assert_eq!(sl_mid_dis.value(), val_before_disable);
    assert_eq!(change_count.get(), ch_before_disable);
    assert_eq!(commit_count.get(), cmt_before_disable);

    let fill_before = app
        .window(wid)
        .expect("w")
        .node_motion(sl_scroll.fill())
        .rect_override()
        .expect("scroll fill rect");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.set_scroll_offset(scroll_vp, LogicalPoint::new(px(0.0), px(20.0))));
    }
    let _ = app.step_window(wid, 16.0).expect("scroll fill sync");
    let fill_after = app
        .window(wid)
        .expect("w")
        .node_motion(sl_scroll.fill())
        .rect_override()
        .expect("scroll fill rect after");
    assert!((fill_before[1] - fill_after[1] - 20.0).abs() < 0.5);
    let _ = sl_scroll.set_value(app.window_mut(wid).expect("w"), 80.0, &theme);
}

#[test]
fn badge_leading_icon_mount_and_in_place_updates() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "badge-leading-icon",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let p = theme.palette;
    let (mut pin_badge, plain_badge, mut mono_badge) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(8.0), px(0.0)));
        let pin_badge = Badge::new("4/5")
            .leading_icon(IconName::Pin)
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(&mut ctx, root);
        let plain_badge = Badge::new("PLAIN")
            .tone(BadgeTone::Neutral)
            .tabular(false)
            .mount(&mut ctx, root);
        let mono_badge = Badge::new("XNYS")
            .tone(BadgeTone::Neutral)
            .mono(true)
            .mount(&mut ctx, root);
        (pin_badge, plain_badge, mono_badge)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    assert_eq!(plain_badge.icon_node(), None);
    let ic_node = pin_badge.icon_node().expect("pin icon node");
    let label_node = {
        let w = app.window(wid).expect("w");
        assert!(w.is_alive(ic_node));
        assert!(w.is_pointer_transparent(ic_node));
        let ic_rect = w.node_rect(ic_node).expect("ic rect");
        assert_eq!(ic_rect.size.width.0, 12.0);
        assert_eq!(ic_rect.size.height.0, 12.0);
        let children = w.children(pin_badge.root());
        assert_eq!(children.len(), 2);
        assert_eq!(children[0], ic_node);
        let label_node = children[1];
        assert_eq!(w.text(label_node), Some("4/5"));
        assert_eq!(
            w.visual_style(pin_badge.root()).expect("vis0").background,
            p.control
        );
        let img0 = w.image_content(ic_node).expect("img0");
        assert_eq!(img0.resource_id, IconName::Pin.resource_id());
        assert_eq!(img0.tint, p.text_secondary);
        assert_eq!(w.text_content(label_node).expect("tc0").version, 1);
        label_node
    };

    let img_ptr_before = std::sync::Arc::clone(
        &app.window(wid)
            .expect("w")
            .image_content(ic_node)
            .expect("img")
            .image,
    );

    {
        let w = app.window_mut(wid).expect("w");
        pin_badge.set_content(w, "5/5", BadgeTone::Neutral, &theme);
        assert_eq!(pin_badge.tone(), BadgeTone::Neutral);
        assert_eq!(pin_badge.icon_node(), Some(ic_node));
        assert_eq!(w.text(label_node), Some("5/5"));
        let tc1 = w.text_content(label_node).expect("tc1");
        assert_eq!(tc1.version, 2);
        assert_eq!(
            tc1.style_override.as_ref().expect("style1").color,
            p.text_secondary
        );
        assert_eq!(
            w.visual_style(pin_badge.root()).expect("vis1").background,
            p.control
        );
        let img1 = w.image_content(ic_node).expect("img1");
        assert_eq!(img1.tint, p.text_secondary);
        assert!(std::sync::Arc::ptr_eq(&img_ptr_before, &img1.image));
    }
    let _ = app.step_window(wid, 16.0).expect("same tone text update");

    {
        let w = app.window_mut(wid).expect("w");
        pin_badge.set_content(w, "5/5", BadgeTone::Neutral, &theme);
        assert_eq!(w.text_content(label_node).expect("tc_noop").version, 2);
    }
    let noop_frame = app.step_window(wid, 16.0).expect("same tone same text");
    assert!(!noop_frame.did_layout);
    assert!(!noop_frame.did_paint);

    {
        let w = app.window_mut(wid).expect("w");
        pin_badge.set_content(w, "OPEN", BadgeTone::Success, &theme);
        assert_eq!(pin_badge.tone(), BadgeTone::Success);
        assert_eq!(pin_badge.icon_node(), Some(ic_node));
        assert_eq!(w.text(label_node), Some("OPEN"));
        assert_eq!(
            w.visual_style(pin_badge.root()).expect("vis2").background,
            p.success_soft
        );
        let img2 = w.image_content(ic_node).expect("img2");
        assert_eq!(img2.resource_id, IconName::Pin.resource_id());
        assert_eq!(img2.tint, p.success);
        let tc2 = w.text_content(label_node).expect("tc2");
        assert_eq!(
            tc2.style_override.as_ref().expect("style2").color,
            p.success
        );

        w.remove_node(pin_badge.root());
        pin_badge.set_content(w, "DEAD", BadgeTone::Danger, &theme);
        assert_eq!(pin_badge.tone(), BadgeTone::Success);

        let mono_label = w.children(mono_badge.root())[0];
        let mono_style0 = w
            .text_content(mono_label)
            .and_then(|c| c.style_override.as_ref())
            .expect("mono badge style");
        assert_eq!(mono_style0.family_role, FontFamilyRole::Mono);
        assert_eq!(mono_style0.font_weight, 500);
        mono_badge.set_content(w, "XNAS", BadgeTone::Info, &theme);
        let mono_style1 = w
            .text_content(mono_label)
            .and_then(|c| c.style_override.as_ref())
            .expect("mono badge style after tone update");
        assert_eq!(mono_style1.family_role, FontFamilyRole::Mono);
        assert_eq!(mono_style1.font_weight, 500);
        assert_eq!(mono_style1.color, p.info);
    }
}

#[test]
fn badge_truncate_ellipsis_and_conditional_tooltip() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "badge_truncate",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (short_badge, mut long_badge, sibling_node) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let canvas = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let root = ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .column()
                .width(px(220.0))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        let row_short = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let short_badge = Badge::new("圣诞节休市")
            .tone(BadgeTone::Warning)
            .truncate(true)
            .mount(&mut ctx, row_short);

        let row_long = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        let long_badge = Badge::new("Special Hours · Pre-Holiday Overnight Closed")
            .tone(BadgeTone::Info)
            .truncate(true)
            .mount(&mut ctx, row_long);
        let sibling_node = ctx.mount_box(
            row_long,
            LayoutStyle::default()
                .size(px(80.0), px(16.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        (short_badge, long_badge, sibling_node)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let (short_center, long_center) = {
        let w = app.window(wid).expect("w");
        assert_eq!(w.tooltip(short_badge.root()), None);
        assert_eq!(
            w.tooltip(long_badge.root()),
            Some("Special Hours · Pre-Holiday Overnight Closed")
        );
        let long_rect = w.node_rect(long_badge.root()).expect("long rect");
        let sib_rect = w.node_rect(sibling_node).expect("sib rect");
        assert!(long_rect.origin.x.0 + long_rect.size.width.0 <= sib_rect.origin.x.0 + 0.5);
        assert!(long_rect.size.width.0 <= 135.0);
        (
            w.node_rect(short_badge.root())
                .expect("short rect")
                .center(),
            long_rect.center(),
        )
    };

    let _ = app.inject_input(
        wid,
        InputKind::PointerMove {
            position: short_center,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 600.0).expect("hover short");
    assert!(app.window(wid).expect("w").active_tooltip().is_none());

    let _ = app.inject_input(
        wid,
        InputKind::PointerMove {
            position: long_center,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 600.0).expect("hover long");
    {
        let w = app.window(wid).expect("w");
        let (anchor, _) = w.active_tooltip().expect("truncated tooltip visible");
        assert_eq!(anchor, long_badge.root());
        let tip_lbl = w.active_tooltip_label().expect("tip label");
        assert_eq!(
            w.text(tip_lbl),
            Some("Special Hours · Pre-Holiday Overnight Closed")
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        long_badge.set_content(w, "Holiday", BadgeTone::Danger, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("shrink to fit");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.tooltip(long_badge.root()), None);
        assert!(w.active_tooltip().is_none());
    }

    {
        let w = app.window_mut(wid).expect("w");
        long_badge.set_content(
            w,
            "Halted · Emergency Market Wide Circuit Breaker Triggered",
            BadgeTone::Danger,
            &theme,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("grow to truncate");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(
            w.tooltip(long_badge.root()),
            Some("Halted · Emergency Market Wide Circuit Breaker Triggered")
        );
    }
}

#[test]
fn button_tint_only_text_and_icon_states_and_layout() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "button-tint-only",
            LogicalSize::new(px(640.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let p = theme.palette;
    let (
        mut tint_text,
        mut tint_danger,
        mut tint_buy,
        mut tint_sell,
        mut tint_success,
        mut tint_primary,
        mut icon_btn,
        mut surf_btn,
    ) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let tint_text = Button::new("Save")
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Check)
            .trailing_icon(IconName::ChevronRight)
            .tooltip("Save action")
            .mount_with(&mut ctx, root, || {});
        let tint_danger = Button::new("Delete")
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let tint_buy = Button::new("Buy")
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Buy)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let tint_sell = Button::new("Sell")
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Sell)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let tint_success = Button::new("Success")
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Success)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let tint_primary = Button::new("Primary")
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let icon_btn = Button::icon(IconName::Settings, "Settings")
            .style(ButtonStyle::TintOnly)
            .icon_color(p.danger)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let surf_btn = Button::new("Surface")
            .style(ButtonStyle::Surface)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Star)
            .trailing_icon(IconName::ChevronRight)
            .icon_color(p.accent)
            .mount(&mut ctx, root);
        (
            tint_text,
            tint_danger,
            tint_buy,
            tint_sell,
            tint_success,
            tint_primary,
            icon_btn,
            surf_btn,
        )
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    assert_eq!(tint_text.style(), ButtonStyle::TintOnly);
    assert_eq!(icon_btn.label_node(), None);
    assert_eq!(icon_btn.icon(), Some(IconName::Settings));
    assert_eq!(surf_btn.style(), ButtonStyle::Surface);

    let (tint_rect, danger_rect) = {
        let w = app.window(wid).expect("w");
        let tint_vis = w.visual_style(tint_text.root()).expect("tint vis");
        assert!(tint_vis.background.is_transparent());
        let tint_lay = w.layout_style(tint_text.root()).expect("tint lay");
        let surf_lay = w.layout_style(surf_btn.root()).expect("surf lay");
        assert_eq!(
            tint_lay.taffy.padding.left,
            taffy::style::LengthPercentage::length(theme.spacing.xs.0)
        );
        assert_eq!(
            surf_lay.taffy.padding.left,
            taffy::style::LengthPercentage::length(ControlSize::Sm.pad_x().0)
        );
        let ic_r = w.node_rect(icon_btn.root()).expect("icon rect");
        assert_eq!(ic_r.size.width, ControlSize::Xs.height());
        assert_eq!(ic_r.size.height, ControlSize::Xs.height());
        (
            w.node_rect(tint_text.root()).expect("tint rect"),
            w.node_rect(tint_danger.root()).expect("danger rect"),
        )
    };

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: tint_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("hover start");
    let _ = app.step_window(wid, 200.0).expect("hover settle");
    {
        let w = app.window(wid).expect("w");
        assert!(
            w.visual_style(tint_text.root())
                .expect("vis")
                .background
                .is_transparent()
        );
        let lbl = tint_text.label_node().expect("lbl");
        let lead = tint_text.icon_node().expect("lead");
        let trail = tint_text.trailing_icon_node().expect("trail");
        assert_eq!(w.node_motion(lbl).fill, Some(p.text_primary));
        assert_eq!(w.node_motion(lead).fill, Some(p.text_primary));
        assert_eq!(w.node_motion(trail).fill, Some(p.text_primary));
    }

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: tint_rect.center(),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("press start");
    let _ = app.step_window(wid, 200.0).expect("press settle");
    {
        let w = app.window(wid).expect("w");
        let lbl = tint_text.label_node().expect("lbl");
        assert_eq!(
            w.node_motion(lbl).fill,
            Some(p.text_primary.with_opacity(0.72))
        );
    }
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: tint_rect.center(),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("release");

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: danger_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("danger hover");
    let _ = app.step_window(wid, 200.0).expect("danger hover settle");
    {
        let w = app.window(wid).expect("w");
        let lbl = tint_danger.label_node().expect("danger lbl");
        assert_eq!(w.node_motion(lbl).fill, Some(p.danger));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tint_text.set_style(w, ButtonStyle::Surface, &theme));
        assert!(!tint_text.set_style(w, ButtonStyle::Surface, &theme));
        assert_eq!(tint_text.style(), ButtonStyle::Surface);
        assert_eq!(
            w.layout_style(tint_text.root())
                .expect("surf lay2")
                .taffy
                .padding
                .left,
            taffy::style::LengthPercentage::length(ControlSize::Sm.pad_x().0)
        );
        assert!(tint_text.set_style(w, ButtonStyle::TintOnly, &theme));
        assert!(tint_text.set_tint_colors(w, Some(ButtonTintColors::accent(&theme)), &theme));
        assert!(!tint_text.set_tint_colors(w, Some(ButtonTintColors::accent(&theme)), &theme));
        assert!(tint_buy.set_active(w, true, &theme));
        assert!(tint_sell.set_disabled(w, true, &theme));
        assert!(tint_success.set_tone(w, ButtonTone::Primary, &theme));
        assert!(tint_primary.set_loading(w, true, &theme));
        assert!(tint_primary.set_loading(w, false, &theme));
        assert!(icon_btn.set_label(w, "Updated Settings"));
        assert!(surf_btn.set_style(w, ButtonStyle::TintOnly, &theme));
        assert!(surf_btn.set_style(w, ButtonStyle::Surface, &theme));
        assert!(tint_danger.set_tone(w, ButtonTone::Primary, &theme));
    }
    let _ = app.step_window(wid, 200.0).expect("post toggle");
    let idle = app.step_window(wid, 16.0).expect("idle check");
    assert!(!idle.did_paint);
}

#[test]
fn input_hover_focus_invalid_colors_for_prefix_suffix_and_placeholder() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "input-accent-adornments",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let p = theme.palette;
    let (mut txt, mut srch, mut sec, mut num) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(12.0)),
        );
        let txt = TextInput::new("")
            .placeholder("Enter ticker")
            .leading_icon(IconName::Search)
            .width(px(260.0))
            .mount(&mut ctx, root);
        let srch = SearchInput::new("BTC")
            .placeholder("Search...")
            .width(px(260.0))
            .mount(&mut ctx, root);
        let sec = SecretInput::new("")
            .placeholder("Secret key")
            .width(px(260.0))
            .mount(&mut ctx, root);
        let num = NumberInput::new(42.0)
            .unit("USDT")
            .width(px(260.0))
            .mount(&mut ctx, root);
        (txt, srch, sec, num)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let (txt_lead, srch_clear_icon, sec_lead, sec_eye_btn, sec_eye_icon, num_unit, num_dec_icon) = {
        let w = app.window(wid).expect("w");
        let txt_lead = w
            .children(txt.root())
            .into_iter()
            .find(|&c| w.image_content(c).is_some())
            .expect("txt lead");
        let srch_clear_icon = w
            .children(srch.clear_button())
            .into_iter()
            .find(|&c| w.image_content(c).is_some())
            .expect("srch clear icon");
        let sec_lead = w
            .children(sec.root())
            .into_iter()
            .find(|&c| w.image_content(c).is_some())
            .expect("sec lead");
        let sec_eye_btn = sec.toggle_button();
        let sec_eye_icon = w
            .children(sec_eye_btn)
            .into_iter()
            .find(|&c| w.image_content(c).is_some())
            .expect("sec eye icon");
        let num_unit = w
            .children(num.root())
            .into_iter()
            .find(|&c| w.text(c) == Some("USDT"))
            .expect("num unit");
        let step_wrap = *w.children(num.root()).last().expect("step wrap");
        let dec_btn = w.children(step_wrap)[0];
        let num_dec_icon = w
            .children(dec_btn)
            .into_iter()
            .find(|&c| w.image_content(c).is_some())
            .expect("dec icon");
        (
            txt_lead,
            srch_clear_icon,
            sec_lead,
            sec_eye_btn,
            sec_eye_icon,
            num_unit,
            num_dec_icon,
        )
    };

    let (txt_rect, sec_rect, sec_eye_rect, num_rect) = {
        let w = app.window(wid).expect("w");
        (
            w.node_rect(txt.root()).expect("txt rect"),
            w.node_rect(sec.root()).expect("sec rect"),
            w.node_rect(sec_eye_btn).expect("eye rect"),
            w.node_rect(num.root()).expect("num rect"),
        )
    };

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: txt_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("txt hover");
    let _ = app.step_window(wid, 200.0).expect("txt hover settle");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(txt_lead).fill, Some(p.accent));
        assert_eq!(w.node_motion(txt.text_node()).fill, Some(p.accent));
    }

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sec_rect.origin.x.0 + 40.0), sec_rect.center().y),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("sec hover");
    let _ = app.step_window(wid, 200.0).expect("sec hover settle");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(sec_lead).fill, Some(p.accent));
        assert_eq!(w.node_motion(sec.text_node()).fill, Some(p.accent));
        assert_eq!(w.node_motion(sec_eye_icon).fill, Some(p.accent));
    }

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sec_rect.origin.x.0 + 40.0), sec_rect.center().y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("sec body press");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(sec_eye_icon).fill, Some(p.accent));
    }
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sec_rect.origin.x.0 + 40.0), sec_rect.center().y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("sec body up");

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: sec_eye_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("eye hover");
    let _ = app.step_window(wid, 200.0).expect("eye hover settle");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(sec_eye_icon).fill, Some(p.accent_hover));
    }

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: sec_eye_rect.center(),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("eye press");
    let _ = app.step_window(wid, 200.0).expect("eye press settle");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(sec_eye_icon).fill, Some(p.accent_press));
    }
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: sec_eye_rect.center(),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("eye click toggle");
    assert!(!sec.is_masked());

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(1.0), px(1.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("focus without hover");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(sec_lead).fill, Some(p.accent));
        assert_eq!(w.node_motion(sec.text_node()).fill, Some(p.accent));
        assert_eq!(w.node_motion(sec_eye_icon).fill, Some(p.accent));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(sec.set_invalid(w, true, &theme));
        assert!(sec.set_masked(w, true, &theme));
    }
    let _ = app.step_window(wid, 200.0).expect("sec invalid focus");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(sec_lead).fill, Some(p.danger));
        assert_eq!(w.node_motion(sec.text_node()).fill, Some(p.danger));
        assert_eq!(w.node_motion(sec_eye_icon).fill, Some(p.danger));
    }

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: num_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("num hover");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(num_unit).fill, Some(p.accent));
        assert_eq!(w.node_motion(num_dec_icon).fill, Some(p.accent));
    }
    {
        let w = app.window_mut(wid).expect("w");
        assert!(num.set_invalid(w, true, &theme));
    }
    let _ = app.step_window(wid, 200.0).expect("num invalid hover");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(num_unit).fill, Some(p.danger));
        assert_eq!(w.node_motion(num_dec_icon).fill, Some(p.danger));
    }
    {
        let w = app.window_mut(wid).expect("w");
        assert!(srch.focus(w));
    }
    let _ = app.step_window(wid, 16.0).expect("srch focus start");
    let _ = app.step_window(wid, 200.0).expect("srch focus settle");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(srch_clear_icon).fill, Some(p.accent));
    }
    {
        let w = app.window_mut(wid).expect("w");
        assert!(srch.set_invalid(w, true, &theme));
    }
    let _ = app.step_window(wid, 200.0).expect("srch invalid focus");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(srch_clear_icon).fill, Some(p.danger));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(txt.set_disabled(w, true, &theme));
        assert!(srch.set_loading(w, true, &theme));
        assert!(sec.set_disabled(w, true, &theme));
        assert!(num.set_disabled(w, true, &theme));
    }
    let _ = app.step_window(wid, 200.0).expect("disabled settle");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_motion(txt_lead).fill, None);
        assert_eq!(w.node_motion(srch_clear_icon).fill, None);
        assert_eq!(w.node_motion(sec_eye_icon).fill, None);
        assert_eq!(w.node_motion(num_unit).fill, None);
        assert_eq!(w.node_motion(num_dec_icon).fill, None);
    }
}

#[test]
fn button_tone_success_visuals_motion_and_new_icon_variants() {
    assert!(IconName::ALL.len() <= u8::MAX as usize);
    let new_icons = [
        IconName::GearSix,
        IconName::NumberSquareOneFill,
        IconName::NumberSquareTwoFill,
        IconName::NumberSquareThreeFill,
        IconName::NumberSquareFourFill,
        IconName::NumberSquareFiveFill,
        IconName::NumberSquareSixFill,
        IconName::NumberSquareSevenFill,
        IconName::NumberSquareEightFill,
        IconName::NumberSquareNineFill,
        IconName::BlueprintFill,
        IconName::BrandGoogle,
        IconName::BrandGitHub,
        IconName::BrandMicrosoft,
        IconName::BrandTelegram,
        IconName::BrandDiscord,
        IconName::BrandX,
        IconName::ArrowUUpLeft,
        IconName::SquareHalfFill,
        IconName::SquareHalfBottomFill,
        IconName::SquareSplitHorizontalFill,
        IconName::SquareSplitVerticalFill,
    ];
    for icon in new_icons {
        assert_eq!(IconName::from_resource_id(icon.resource_id()), Some(icon));
        let img_1x = Icon::new(icon).size(px(16.0)).rasterize(ScaleFactor::ONE);
        let img_2x = Icon::new(icon)
            .size(px(16.0))
            .rasterize(ScaleFactor::new(2.0));
        assert_eq!(img_1x.width, 16);
        assert_eq!(img_1x.height, 16);
        assert_eq!(img_2x.width, 32);
        assert_eq!(img_2x.height, 32);
        assert!(img_1x.pixels.iter().skip(3).step_by(4).any(|&a| a > 0));
    }

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "button-tone-success",
            LogicalSize::new(px(480.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let p = theme.palette;
    assert_eq!(theme.chrome.titlebar, px(36.0));
    let (succ_btn, succ_tint) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(8.0), px(0.0)));
        let succ_btn = Button::new("New version: v1.2.3")
            .tone(ButtonTone::Success)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let succ_tint = Button::new("Success Tint")
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Success)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        (succ_btn, succ_tint)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let succ_rect = {
        let w = app.window(wid).expect("w");
        assert_eq!(
            w.visual_style(succ_btn.root()).expect("vis").background,
            p.success_soft
        );
        let lbl = succ_btn.label_node().expect("lbl");
        let ts = w
            .text_content(lbl)
            .and_then(|c| c.style_override.as_ref())
            .expect("ts");
        assert_eq!(ts.color, p.success);
        assert_eq!(ts.font_weight, 600);
        let tint_lbl = succ_tint.label_node().expect("tint lbl");
        let tint_ts = w
            .text_content(tint_lbl)
            .and_then(|c| c.style_override.as_ref())
            .expect("tint ts");
        assert_eq!(tint_ts.color, p.success);
        assert_eq!(tint_ts.font_weight, 600);
        assert_eq!(
            ButtonTintColors::success(&theme),
            ButtonTintColors::solid(p.success)
        );
        w.node_rect(succ_btn.root()).expect("succ rect")
    };

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: succ_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("hover settle");
    assert_eq!(
        app.window(wid)
            .expect("w")
            .node_motion(succ_btn.root())
            .fill,
        Some(p.success.with_opacity(0.11))
    );

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: succ_rect.center(),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("press settle");
    assert_eq!(
        app.window(wid)
            .expect("w")
            .node_motion(succ_btn.root())
            .fill,
        Some(p.success.with_opacity(0.035))
    );
}

#[test]
fn chrome_well_text_and_search_inputs_subtractive_hover_and_focus() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "chrome-well-inputs",
            LogicalSize::new(px(640.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let p = theme.palette;
    let (mut text_cw, mut search_cw, standard_search) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let text_cw = TextInput::new("")
            .placeholder("Chrome text")
            .width(px(240.0))
            .chrome_well(true)
            .mount(&mut ctx, root);
        let search_cw = SearchInput::new("")
            .placeholder("Search symbols...")
            .width(px(280.0))
            .chrome_well(true)
            .mount(&mut ctx, root);
        let standard_search = SearchInput::new("")
            .placeholder("Panel search")
            .width(px(280.0))
            .mount(&mut ctx, root);
        (text_cw, search_cw, standard_search)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    assert!(text_cw.chrome_well());
    assert!(search_cw.chrome_well());
    assert!(!standard_search.chrome_well());

    let (search_rect, std_rect) = {
        let w = app.window(wid).expect("w");
        let t_vis = w.visual_style(text_cw.root()).expect("t_vis");
        assert_eq!(t_vis.background, p.chrome_well);
        assert_eq!(t_vis.border.width, px(1.0));
        assert_eq!(t_vis.border.color, p.border_glass_rim);

        let s_vis = w.visual_style(search_cw.root()).expect("s_vis");
        assert_eq!(s_vis.background, p.chrome_well);
        assert_eq!(s_vis.border.width, px(1.0));
        assert_eq!(s_vis.border.color, p.border_glass_rim);

        let std_vis = w.visual_style(standard_search.root()).expect("std_vis");
        assert_eq!(std_vis.background, p.input_well);
        assert_eq!(std_vis.border.color, Color::TRANSPARENT);

        (
            w.node_rect(search_cw.root()).expect("s rect"),
            w.node_rect(standard_search.root()).expect("std rect"),
        )
    };

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: search_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("cw hover");
    {
        let m = app.window(wid).expect("w").node_motion(search_cw.root());
        assert_eq!(m.fill, Some(p.chrome_well_hover));
        assert_eq!(m.border_color, Some(p.border_glass_rim));
    }

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: std_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 200.0).expect("std hover");
    assert_eq!(
        app.window(wid)
            .expect("w")
            .node_motion(standard_search.root())
            .fill,
        Some(p.input_hover)
    );

    {
        let w = app.window_mut(wid).expect("w");
        assert!(search_cw.focus(w));
    }
    let _ = app.step_window(wid, 16.0).expect("cw focus start");
    let _ = app.step_window(wid, 200.0).expect("cw focus settle");
    {
        let m = app.window(wid).expect("w").node_motion(search_cw.root());
        assert_eq!(m.fill, Some(p.chrome_well));
        assert_eq!(m.border_color, Some(p.accent));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(text_cw.set_invalid(w, true, &theme));
        assert_eq!(
            w.visual_style(text_cw.root()).expect("inv").border.color,
            p.danger
        );
        assert!(text_cw.set_invalid(w, false, &theme));
        assert_eq!(
            w.visual_style(text_cw.root()).expect("rest").border.color,
            p.border_glass_rim
        );
        assert!(search_cw.set_disabled(w, true, &theme));
        assert!((w.visual_style(search_cw.root()).expect("dis").opacity - 0.45).abs() < 1e-4);
    }
}

#[test]
fn button_icon_inline_label_toggles_layout_and_preserves_state() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "button-inline-label",
            LogicalSize::new(px(320.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (mut filter_btn, mut tint_btn, plain_btn) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let narrow_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(110.0))
                .gap(px(4.0), px(0.0)),
            Default::default(),
        );
        ctx.mount_box(
            narrow_row,
            LayoutStyle::default().width(px(72.0)).height(px(24.0)),
            Default::default(),
        );
        let filter_btn = Button::icon(IconName::Filter, "Filters")
            .inline_label(None)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .mount(&mut ctx, narrow_row);
        let tint_btn = Button::icon(IconName::Filter, "TintFilters")
            .inline_label(Some("3".into()))
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .mount(&mut ctx, root);
        let plain_btn = Button::icon(IconName::BellSlash, "Muted")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        (filter_btn, tint_btn, plain_btn)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let bell_slash_img = Icon::new(IconName::BellSlash).rasterize(ScaleFactor::ONE);
    assert!(bell_slash_img.width > 0 && bell_slash_img.height > 0);
    assert!(!bell_slash_img.pixels.is_empty());

    assert!(plain_btn.is_icon_only());
    assert_eq!(plain_btn.label_node(), None);

    let root_id = filter_btn.root();
    let lbl_node = filter_btn.label_node().expect("inline label node");
    let base_live = app.window(wid).expect("w").live_node_count();
    {
        let w = app.window_mut(wid).expect("w");
        assert!(filter_btn.is_icon_only());
        let r0 = w.node_rect(root_id).expect("r0");
        assert_eq!(r0.size.width.0, 24.0);
        assert_eq!(r0.size.height.0, 24.0);
        assert_eq!(
            w.layout_style(lbl_node).expect("lbl style").taffy.display,
            taffy::style::Display::None
        );
        assert_eq!(w.a11y_label(root_id), Some("Filters"));
        assert!(w.focus_node(root_id, true));
    }
    let _ = app.step_window(wid, 16.0).expect("focused");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(filter_btn.set_inline_label(w, Some("2".into()), &theme));
        assert!(filter_btn.set_active(w, true, &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("expand 2");

    let w_2 = {
        let w = app.window(wid).expect("w");
        assert!(!filter_btn.is_icon_only());
        assert_eq!(filter_btn.root(), root_id);
        assert_eq!(w.live_node_count(), base_live);
        assert_eq!(w.focused_node(), Some(root_id));
        assert_eq!(w.a11y_label(root_id), Some("Filters"));
        let r2 = w.node_rect(root_id).expect("r2");
        assert!(r2.size.width.0 > 24.0);
        assert_eq!(r2.size.height.0, 24.0);
        let lr = w.node_rect(lbl_node).expect("lr");
        assert!(lr.size.width.0 > 0.0);
        r2.size.width.0
    };

    {
        let w = app.window_mut(wid).expect("w");
        assert!(!filter_btn.set_inline_label(w, Some("2".into()), &theme));
        assert!(filter_btn.set_inline_label(w, Some("10".into()), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("expand 10");

    {
        let w = app.window(wid).expect("w");
        let r10 = w.node_rect(root_id).expect("r10");
        assert!(r10.size.width.0 > w_2);
        assert_eq!(r10.size.height.0, 24.0);
        assert_eq!(w.text(lbl_node), Some("10"));
        assert_eq!(w.live_node_count(), base_live);
    }

    let asia_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });
    {
        let w = app.window_mut(wid).expect("w");
        filter_btn.sync_theme(w, &asia_theme);
        assert!(filter_btn.set_style(w, ButtonStyle::TintOnly, &asia_theme));
        assert!(filter_btn.set_style(w, ButtonStyle::Surface, &asia_theme));
        assert!(tint_btn.set_inline_label(w, None, &asia_theme));
        tint_btn.sync_theme(w, &asia_theme);
        assert!(tint_btn.set_inline_label(w, Some("12".into()), &asia_theme));
    }
    let _ = app.step_window(wid, 16.0).expect("theme sync");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(filter_btn.set_inline_label(w, None, &theme));
        assert!(filter_btn.set_active(w, false, &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("fold back");

    {
        let w = app.window(wid).expect("w");
        assert!(filter_btn.is_icon_only());
        let r_back = w.node_rect(root_id).expect("r_back");
        assert_eq!(r_back.size.width.0, 24.0);
        assert_eq!(r_back.size.height.0, 24.0);
        assert_eq!(w.live_node_count(), base_live);
        assert_eq!(w.focused_node(), Some(root_id));
        assert_eq!(w.a11y_label(root_id), Some("Filters"));
        assert_eq!(
            w.layout_style(lbl_node).expect("lbl hidden").taffy.display,
            taffy::style::Display::None
        );
    }
}

#[test]
fn button_icon_inline_label_empty_320px_multidigit_and_folded_style_theme_transitions() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "button-inline-boundaries",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let asia_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });
    let (mut empty_btn, mut style_btn) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .width(px(320.0))
                .gap(px(0.0), px(8.0)),
        );
        let narrow_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(320.0))
                .gap(px(4.0), px(0.0)),
            Default::default(),
        );
        ctx.mount_box(
            narrow_row,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height(px(24.0)),
            Default::default(),
        );
        let empty_btn = Button::icon(IconName::Filter, "Filters")
            .inline_label(Some(smol_str::SmolStr::new_inline("")))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .mount(&mut ctx, narrow_row);
        let style_btn = Button::icon(IconName::Filter, "StyledFilters")
            .inline_label(None)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .mount(&mut ctx, narrow_row);
        (empty_btn, style_btn)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let empty_lbl = empty_btn.label_node().expect("empty lbl");
    {
        let w = app.window(wid).expect("w");
        assert!(empty_btn.is_icon_only());
        let r = w.node_rect(empty_btn.root()).expect("empty r");
        assert_eq!(r.size.width.0, 24.0);
        assert_eq!(r.size.height.0, 24.0);
        assert_eq!(
            w.layout_style(empty_lbl).expect("lbl hidden").taffy.display,
            taffy::style::Display::None
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(empty_btn.set_inline_label(w, Some("9".into()), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("9");
    let (w9, lbl_w9) = {
        let w = app.window(wid).expect("w");
        let r = w.node_rect(empty_btn.root()).expect("r9");
        let lr = w.node_rect(empty_lbl).expect("lr9");
        assert!(r.size.width.0 > 24.0);
        assert_eq!(r.size.height.0, 24.0);
        assert!(lr.size.width.0 > 0.0);
        (r.size.width.0, lr.size.width.0)
    };

    {
        let w = app.window_mut(wid).expect("w");
        assert!(empty_btn.set_inline_label(w, Some("10".into()), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("10");
    let (w10, lbl_w10) = {
        let w = app.window(wid).expect("w");
        let r = w.node_rect(empty_btn.root()).expect("r10");
        let lr = w.node_rect(empty_lbl).expect("lr10");
        assert!(r.size.width.0 > w9);
        assert!(lr.size.width.0 > lbl_w9);
        assert_eq!(r.size.height.0, 24.0);
        (r.size.width.0, lr.size.width.0)
    };

    {
        let w = app.window_mut(wid).expect("w");
        assert!(empty_btn.set_inline_label(w, Some("99".into()), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("99");
    {
        let w = app.window(wid).expect("w");
        let r = w.node_rect(empty_btn.root()).expect("r99");
        let lr = w.node_rect(empty_lbl).expect("lr99");
        assert!(r.size.width.0 >= w10);
        assert!(lr.size.width.0 >= lbl_w10);
        assert_eq!(r.size.height.0, 24.0);
        assert_eq!(w.text(empty_lbl), Some("99"));
        let sr = w.node_rect(style_btn.root()).expect("style r");
        assert!(sr.right().0 <= 320.0 + 0.5);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(empty_btn.set_inline_label(w, Some(smol_str::SmolStr::new_inline("")), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("empty fold");
    {
        let w = app.window(wid).expect("w");
        assert!(empty_btn.is_icon_only());
        let r = w.node_rect(empty_btn.root()).expect("r_empty");
        assert_eq!(r.size.width.0, 24.0);
        assert_eq!(r.size.height.0, 24.0);
    }

    let style_lbl = style_btn.label_node().expect("style lbl");
    {
        let w = app.window_mut(wid).expect("w");
        style_btn.sync_theme(w, &asia_theme);
        assert!(style_btn.set_style(w, ButtonStyle::TintOnly, &asia_theme));
        assert!(style_btn.is_icon_only());
        assert_eq!(
            w.visual_style(style_btn.root())
                .expect("tint vis")
                .background,
            Color::TRANSPARENT
        );
        assert!(style_btn.set_inline_label(w, Some("15".into()), &asia_theme));
    }
    let _ = app
        .step_window(wid, 16.0)
        .expect("folded style then expand");
    {
        let w = app.window(wid).expect("w");
        assert!(!style_btn.is_icon_only());
        assert_eq!(w.text(style_lbl), Some("15"));
        let lbl_col = w
            .text_content(style_lbl)
            .and_then(|c| c.style_override.as_ref())
            .map(|s| s.color);
        assert_eq!(lbl_col, Some(asia_theme.palette.text_secondary));
        assert_eq!(
            w.node_rect(style_btn.root())
                .expect("exp tint")
                .size
                .height
                .0,
            24.0
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(style_btn.set_style(w, ButtonStyle::Surface, &asia_theme));
        style_btn.sync_theme(w, &theme);
    }
    let _ = app
        .step_window(wid, 16.0)
        .expect("expanded style then theme");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(
            w.visual_style(style_btn.root())
                .expect("surf vis")
                .background,
            theme.palette.control
        );
        let lbl_col = w
            .text_content(style_lbl)
            .and_then(|c| c.style_override.as_ref())
            .map(|s| s.color);
        assert_eq!(lbl_col, Some(theme.palette.text_primary));
    }
}

#[test]
fn button_inline_label_tabular_zero_layout_fast_path_and_pane_footer_centering() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "button-inline-tabular-fastpath",
            LogicalSize::new(px(480.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (mut tab_btn, mut nontab_btn, footer_left, footer_right, footer_l_child, footer_r_child) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .width(px(480.0))
                .gap(px(0.0), px(8.0)),
        );
        let row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(8.0), px(0.0)),
            Default::default(),
        );
        let tab_btn = Button::icon(IconName::Refresh, "Refresh")
            .inline_label(Some("59s".into()))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .mount(&mut ctx, row);
        let nontab_btn = Button::icon(IconName::Refresh, "RefreshPlain")
            .inline_label(Some("59s".into()))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(false)
            .mount(&mut ctx, row);
        let (_froot, footer_left, footer_right) = PaneFooter::new().mount(&mut ctx, root);
        let footer_l_child = ctx.mount_box(
            footer_left,
            LayoutStyle::default().size(px(24.0), px(12.0)),
            Default::default(),
        );
        let footer_r_child = ctx.mount_box(
            footer_right,
            LayoutStyle::default().size(px(24.0), px(12.0)),
            Default::default(),
        );
        (
            tab_btn,
            nontab_btn,
            footer_left,
            footer_right,
            footer_l_child,
            footer_r_child,
        )
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window(wid).expect("w");
        let lr = w.node_rect(footer_left).expect("footer_left");
        let rr = w.node_rect(footer_right).expect("footer_right");
        assert_eq!(lr.size.height, theme.chrome.pane_footer);
        assert_eq!(rr.size.height, theme.chrome.pane_footer);
        assert_eq!(lr.origin.y, rr.origin.y);
        let lcr = w.node_rect(footer_l_child).expect("footer_l_child");
        let rcr = w.node_rect(footer_r_child).expect("footer_r_child");
        assert!((lcr.center().y.0 - rcr.center().y.0).abs() < 0.01);
        assert!((lcr.center().y.0 - lr.center().y.0).abs() < 0.01);
    }

    let tab_lbl = tab_btn.label_node().expect("tab lbl");
    let nontab_lbl = nontab_btn.label_node().expect("nontab lbl");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("58s".into()), &theme));
        assert_eq!(w.text(tab_lbl), Some("58s"));
    }
    let tick_s = app.step_window(wid, 16.0).expect("59s -> 58s");
    assert!(!tick_s.did_layout);
    assert!(tick_s.did_paint);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("10m".into()), &theme));
        assert_eq!(w.text(tab_lbl), Some("10m"));
    }
    let unit_chg = app.step_window(wid, 16.0).expect("58s -> 10m");
    assert!(unit_chg.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("09m".into()), &theme));
        assert_eq!(w.text(tab_lbl), Some("09m"));
    }
    let tick_m = app.step_window(wid, 16.0).expect("10m -> 09m");
    assert!(!tick_m.did_layout);
    assert!(tick_m.did_paint);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("10s".into()), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("09m -> 10s");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("9s".into()), &theme));
        assert_eq!(w.text(tab_lbl), Some("9s"));
    }
    let shrink_s = app.step_window(wid, 16.0).expect("10s -> 9s");
    assert!(shrink_s.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("1m".into()), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("9s -> 1m");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("59s".into()), &theme));
    }
    let grow_s = app.step_window(wid, 16.0).expect("1m -> 59s");
    assert!(grow_s.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("5秒".into()), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("ascii -> non-ascii");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("4秒".into()), &theme));
    }
    let non_ascii_step = app.step_window(wid, 16.0).expect("non-ascii -> non-ascii");
    assert!(non_ascii_step.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, None, &theme));
    }
    let collapse = app.step_window(wid, 16.0).expect("Some -> None");
    assert!(collapse.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(tab_btn.set_inline_label(w, Some("59s".into()), &theme));
    }
    let expand = app.step_window(wid, 16.0).expect("None -> Some");
    assert!(expand.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(nontab_btn.set_inline_label(w, Some("58s".into()), &theme));
        assert_eq!(w.text(nontab_lbl), Some("58s"));
    }
    let nontab_tick = app.step_window(wid, 16.0).expect("nontab 59s -> 58s");
    assert!(nontab_tick.did_layout);
}

#[test]
fn switch_re_enable_and_setting_row_disabled_tooltip() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "switch-setting-row-tip",
            LogicalSize::new(px(480.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let toggles = Rc::new(Cell::new(0u32));
    let tip_text = "Area fill is only available for single-outcome line charts";
    let (row, mut sw) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0))),
        );
        let t = Rc::clone(&toggles);
        let (row, sw) = SettingRow::new("Area Fill").mount_with(&mut ctx, root, |ctx, slot| {
            Switch::new(false)
                .disabled(true)
                .mount_with(ctx, slot, move || t.set(t.get() + 1))
        });
        ctx.window.set_tooltip(row, Some(tip_text.into()));
        (row, sw)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let sw_center = {
        let w = app.window_mut(wid).expect("w");
        assert!(sw.disabled());
        assert!(!sw.set_disabled(w, true, &theme));
        w.node_rect(sw.root()).expect("sw rect").center()
    };

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: sw_center,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("hover start");
    let _ = app.step_window(wid, 500.0).expect("tooltip delay");
    {
        let w = app.window(wid).expect("w");
        let (anchor, _) = w
            .active_tooltip()
            .expect("setting row tooltip shown over disabled switch");
        assert_eq!(anchor, row);
        let tip_lbl = w.active_tooltip_label().expect("tip label");
        assert_eq!(w.text(tip_lbl), Some(tip_text));
    }

    app.click(wid, sw_center.x.0, sw_center.y.0);
    let _ = app.step_window(wid, 16.0).expect("disabled click ignored");
    assert_eq!(toggles.get(), 0);
    assert!(!sw.checked());

    {
        let w = app.window_mut(wid).expect("w");
        assert!(sw.set_disabled(w, false, &theme));
        assert!(!sw.set_disabled(w, false, &theme));
        assert!(!sw.disabled());
        w.set_tooltip(row, None);
    }
    let _ = app.step_window(wid, 16.0).expect("re-enabled");
    app.click(wid, sw_center.x.0, sw_center.y.0);
    let _ = app.step_window(wid, 16.0).expect("click re-enabled");
    assert_eq!(toggles.get(), 1);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sw.set_checked(w, true, &theme));
        assert!(sw.set_disabled(w, true, &theme));
        assert!(sw.set_disabled(w, false, &theme));
        w.remove_node(sw.root());
        assert!(!sw.set_disabled(w, true, &theme));
    }
}

#[test]
fn badge_set_content_noop_and_paint_only_fast_paths() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "badge-set-content-fast-paths",
            LogicalSize::new(px(400.0), px(200.0)),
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
    let (mut dot_badge, mut plain_badge, mut market_badge) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(8.0), px(0.0)));
        let dot_badge = Badge::new("LIVE")
            .tone(BadgeTone::Success)
            .live_dot(true)
            .mount(&mut ctx, root);
        let plain_badge = Badge::new("REST")
            .tone(BadgeTone::Info)
            .live_dot(false)
            .mount(&mut ctx, root);
        let market_badge = Badge::new("+4.2%")
            .tone(BadgeTone::Up)
            .truncate(true)
            .mount(&mut ctx, root);
        (dot_badge, plain_badge, market_badge)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let (base_live, dot_node, dot_label, plain_label, market_label) = {
        let w = app.window(wid).expect("w");
        let dot_children = w.children(dot_badge.root());
        assert_eq!(dot_children.len(), 2);
        let dot_node = dot_children[0];
        let dot_label = dot_children[1];
        assert!(w.is_pointer_transparent(dot_node));
        let dr = w.node_rect(dot_node).expect("dot rect");
        assert!((dr.size.width.0 - 6.0).abs() < 0.5);
        assert!((dr.size.height.0 - 6.0).abs() < 0.5);
        assert_eq!(
            w.visual_style(dot_node).expect("dot vis").background,
            theme.palette.success
        );

        let plain_children = w.children(plain_badge.root());
        assert_eq!(plain_children.len(), 1);
        let plain_label = plain_children[0];

        let market_children = w.children(market_badge.root());
        assert_eq!(market_children.len(), 1);
        let market_label = market_children[0];

        (
            w.live_node_count(),
            dot_node,
            dot_label,
            plain_label,
            market_label,
        )
    };

    let dot_ver0 = app
        .window(wid)
        .expect("w")
        .text_content(dot_label)
        .expect("dot tc0")
        .version;
    let market_ver0 = app
        .window(wid)
        .expect("w")
        .text_content(market_label)
        .expect("market tc0")
        .version;

    {
        let w = app.window_mut(wid).expect("w");
        dot_badge.set_content(w, "LIVE", BadgeTone::Success, &theme);
        plain_badge.set_content(w, "REST", BadgeTone::Info, &theme);
        market_badge.set_content(w, "+4.2%", BadgeTone::Up, &theme);
    }
    let noop = app.step_window(wid, 16.0).expect("noop");
    assert!(!noop.did_layout);
    assert!(!noop.did_paint);
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.live_node_count(), base_live);
        assert_eq!(
            w.text_content(dot_label).expect("dot tc noop").version,
            dot_ver0
        );
        assert_eq!(
            w.text_content(market_label)
                .expect("market tc noop")
                .version,
            market_ver0
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        dot_badge.set_content(w, "LIVE", BadgeTone::Warning, &theme);
    }
    let tone_paint_only = app.step_window(wid, 16.0).expect("tone paint only");
    assert!(!tone_paint_only.did_layout);
    assert!(tone_paint_only.did_paint);
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.live_node_count(), base_live);
        assert_eq!(dot_badge.tone(), BadgeTone::Warning);
        assert_eq!(
            w.visual_style(dot_badge.root())
                .expect("warn root")
                .background,
            theme.palette.warning_soft
        );
        assert_eq!(
            w.visual_style(dot_node).expect("warn dot").background,
            theme.palette.warning
        );
        let tc = w.text_content(dot_label).expect("warn label");
        assert_eq!(tc.version, dot_ver0 + 1);
        assert_eq!(
            tc.style_override.as_ref().expect("warn style").color,
            theme.palette.warning
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        market_badge.set_content(w, "+4.2%", BadgeTone::Up, &asia_theme);
    }
    let scheme_out = app.step_window(wid, 16.0).expect("asia scheme repaint");
    assert!(!scheme_out.did_layout);
    assert!(scheme_out.did_paint);
    {
        let w = app.window(wid).expect("w");
        assert_eq!(
            w.visual_style(market_badge.root())
                .expect("asia bg")
                .background,
            asia_theme.palette.market_up_soft
        );
        let tc = w.text_content(market_label).expect("asia label");
        assert_eq!(tc.version, market_ver0 + 1);
        assert_eq!(
            tc.style_override.as_ref().expect("asia style").color,
            asia_theme.palette.market_up
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        market_badge.set_content(w, "-1.8%", BadgeTone::Down, &asia_theme);
        dot_badge.set_content(w, "SYNC", BadgeTone::Info, &theme);
        plain_badge.set_content(w, "POLL", BadgeTone::Info, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("text and tone updates");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.live_node_count(), base_live);
        assert_eq!(market_badge.tone(), BadgeTone::Down);
        assert_eq!(w.text(market_label), Some("-1.8%"));
        assert_eq!(
            w.visual_style(market_badge.root())
                .expect("down bg")
                .background,
            asia_theme.palette.market_down_soft
        );
        assert_eq!(
            w.text_content(market_label)
                .expect("down label")
                .style_override
                .as_ref()
                .expect("down style")
                .color,
            asia_theme.palette.market_down
        );
        assert_eq!(dot_badge.tone(), BadgeTone::Info);
        assert_eq!(w.text(dot_label), Some("SYNC"));
        assert_eq!(
            w.visual_style(dot_node).expect("info dot").background,
            theme.palette.info
        );
        assert_eq!(plain_badge.tone(), BadgeTone::Info);
        assert_eq!(w.text(plain_label), Some("POLL"));
    }

    {
        let w = app.window_mut(wid).expect("w");
        w.remove_node(dot_badge.root());
        dot_badge.set_content(w, "DEAD", BadgeTone::Danger, &theme);
        assert_eq!(dot_badge.tone(), BadgeTone::Info);
    }
}
