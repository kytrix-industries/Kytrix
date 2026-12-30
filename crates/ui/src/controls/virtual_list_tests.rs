use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::{SmolStr, format_smolstr};

use crate::{
    app::Window,
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::{
        button::{Button, ButtonHandle},
        overlay::HoverCard,
        row_fill::{RowFill, RowFillAnchor, RowFillHandle},
        row_flash::{RowFlashHandle, RowFlashSpec},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, KeyedSlotPool, ListOverlayState, RowBindMeta, RowClickKind, RowExtent,
            RowSlot, RowSlotHost, StackDirection, StickyGroupSpan, VirtualList, VirtualListConfig,
            VirtualListCore,
        },
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend, RgbaImage},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{Clip, LayoutStyle},
    theme::{ControlSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

struct DemoRowSlot {
    text: RetainedTextHandle,
    fill: RowFillHandle,
    flash: RowFlashHandle,
    deactivations: usize,
    theme_syncs: usize,
}

impl RowSlot for DemoRowSlot {
    type Item<'a> = (&'a str, f32);
    type Context<'a> = usize;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let fill = RowFill::new(p.market_up_soft)
            .anchor(RowFillAnchor::Trailing)
            .mount(ctx, host.backdrop_slot.fill_host);
        let flash = RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, p.accent);
        let text = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Body, p.text_primary)
            .pointer_transparent(true)
            .layout(LayoutStyle::default().flex_grow(1.0).height_percent(1.0))
            .mount(ctx, host.row_node, "");
        Self {
            text,
            fill,
            flash,
            deactivations: 0,
            theme_syncs: 0,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        *user += 1;
        let _ = self.text.set_text(ctx.window, item.0);
        let rect = ctx.window.node_screen_rect(self.text.node());
        self.fill.sync_geometry(
            ctx.window,
            [
                rect.origin.x.0,
                rect.origin.y.0,
                rect.size.width.0,
                rect.size.height.0,
            ],
            item.1,
            false,
        );
        if meta.active {
            self.flash
                .trigger(ctx.window, None, RowFlashSpec::default());
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.deactivations += 1;
        self.fill.hide(window);
        self.flash.reset(window, 0.0);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.theme_syncs += 1;
        self.text
            .sync_theme(window, theme, theme.palette.text_primary);
        self.fill.set_color(window, theme.palette.market_up_soft);
    }
}

#[test]
fn virtual_list_core_uniform_variable_bottom_up_sticky_and_nan_guards() {
    let mut core = VirtualListCore::new(StackDirection::TopDown, RowExtent::Uniform(24.0), 1);
    assert_eq!(core.direction(), StackDirection::TopDown);
    assert!(core.visible_range().is_empty());
    assert!(!core.scroll_by(f32::NAN));
    assert!(core.row_span(0).is_none());
    assert!(core.index_at_viewport_y(5.0).is_none());

    assert!(core.set_viewport_height(100.0));
    assert!(!core.set_viewport_height(100.0));
    core.set_uniform(50_000, f32::NAN, f32::NAN);
    assert_eq!(core.clamped_non_finite_heights(), 1);
    assert_eq!(core.effective_uniform_height(), 1.0);

    core.set_uniform(50_000, 24.0, 1.5);
    assert_eq!(core.row_count(), 50_000);
    assert!(core.total_height() > 1_000_000.0);
    assert_eq!(core.visible_range().start, 0);
    assert!(core.scroll_by(120.0));
    assert!(core.index_at_viewport_y(10.0).is_some());
    assert!(core.index_at_viewport_y(-1.0).is_none());
    assert!(core.index_at_viewport_y(f32::NAN).is_none());
    assert!(core.scroll_offset_to_reveal(0).is_some());
    assert!(core.scroll_offset_to_reveal(20).is_some());
    assert!(core.set_scroll_y(f32::INFINITY));

    let mut var = VirtualListCore::new(StackDirection::TopDown, RowExtent::Variable, 1);
    var.set_viewport_height(100.0);
    var.set_variable(&[30.0, f32::NAN, -5.0, 40.0, 50.0, 60.0], 1.0);
    assert_eq!(var.clamped_non_finite_heights(), 2);
    assert_eq!(var.row_span(0), Some((0.0, 30.0)));
    assert_eq!(var.row_span(1), Some((30.0, 1.0)));
    assert_eq!(var.index_at_viewport_y(35.0), Some(3));
    let groups = [
        StickyGroupSpan {
            start_row: 0,
            label: SmolStr::new_static("Day 1"),
        },
        StickyGroupSpan {
            start_row: 3,
            label: SmolStr::new_static("Day 2"),
        },
    ];
    assert_eq!(
        var.sticky_header_state(&groups, 24.0),
        Some((&groups[0].label, 0.0))
    );
    var.set_scroll_y(20.0);
    let (lbl, push_y) = var.sticky_header_state(&groups, 24.0).expect("sticky");
    assert_eq!(lbl, "Day 1");
    assert!(push_y < 0.0);

    let mut bot = VirtualListCore::new(StackDirection::BottomUp, RowExtent::Uniform(20.0), 1);
    bot.set_viewport_height(100.0);
    bot.set_uniform(50, 20.0, 1.0);
    assert_eq!(bot.row_viewport_y(0), Some((80.0, 20.0)));
    assert_eq!(bot.index_at_viewport_y(90.0), Some(0));
    assert!(bot.scroll_by(-40.0));
    assert!((bot.scroll_y() - 40.0).abs() < 0.01);
    assert!(bot.sticky_header_state(&groups, 24.0).is_none());
}

#[test]
fn virtual_list_uniform_scroll_hover_clicks_keyboard_overlays_and_parked_visibility() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-full",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicks = Rc::new(RefCell::new(Vec::<(u32, usize, RowClickKind)>::new()));
    let ctx_menus = Rc::new(RefCell::new(Vec::<(u32, usize)>::new()));
    let hovers = Rc::new(RefCell::new(Vec::<Option<u32>>::new()));
    let activates = Rc::new(RefCell::new(Vec::<(u32, usize)>::new()));
    let scrolls = Rc::new(RefCell::new(Vec::<f32>::new()));

    let mut list = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let c1 = Rc::clone(&clicks);
        let c2 = Rc::clone(&ctx_menus);
        let c3 = Rc::clone(&hovers);
        let c4 = Rc::clone(&activates);
        let c5 = Rc::clone(&scrolls);
        let cfg = VirtualListConfig::<u32>::new("orders")
            .direction(StackDirection::TopDown)
            .extent(RowExtent::Uniform(24.0))
            .overscan(1)
            .separators(true)
            .hover_overlay(HoverOverlay::SingleRow)
            .on_click(move |k, idx, kind| c1.borrow_mut().push((*k, idx, kind)))
            .on_context_menu(move |k, idx, _| c2.borrow_mut().push((*k, idx)))
            .on_hover(move |ev| c3.borrow_mut().push(ev.map(|e| *e.key)))
            .on_activate(move |k, idx| c4.borrow_mut().push((*k, idx)))
            .on_scroll(move |y| c5.borrow_mut().push(y));
        VirtualList::<u32, DemoRowSlot>::mount(&mut ctx, root, cfg)
    };

    let _ = app.step_window(wid, 16.0).expect("layout");
    let keys: Vec<u32> = (0..100).collect();
    let labels: Vec<SmolStr> = keys.iter().map(|k| format_smolstr!("Row {k}")).collect();
    let mut bind_count = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(
            &mut ctx,
            &keys,
            |i| (labels[i].as_str(), (i % 10) as f32 * 0.1),
            &mut bind_count,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("first paint");
    assert!(bind_count > 0);
    assert!(list.stats().slot_mounts > 0);
    assert!(list.is_scrollbar_visible());
    assert!(list.slot_for_key(&0).is_some());
    assert!(list.slot_for_key_mut(&0).is_some());
    assert!(
        list.row_screen_rect(app.window(wid).expect("w"), 0)
            .is_some()
    );

    let node_count_before = app.window(wid).expect("w").live_node_count();
    let list_rect = list.viewport_rect(app.window(wid).expect("w"));
    assert_eq!(
        app.window(wid).expect("w").focus_policy(list.root()),
        FocusPolicy::TabStop
    );
    for child in app.window(wid).expect("w").children(list.rows_layer()) {
        assert_eq!(
            app.window(wid).expect("w").focus_policy(child),
            FocusPolicy::None
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(list.set_scroll_y(w, 8.0));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(
            &mut ctx,
            &keys,
            |i| (labels[i].as_str(), 0.2),
            &mut bind_count,
        );
    }
    let sub_out = app.step_window(wid, 16.0).expect("subrow");
    assert!(!sub_out.did_layout);
    assert_eq!(
        app.window(wid).expect("w").live_node_count(),
        node_count_before
    );
    assert!(list.stats().slot_reuses > 0);

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(list_rect.origin.x.0 + 20.0),
                px(list_rect.origin.y.0 + 30.0),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(hovers.borrow().iter().any(|h| h.is_some()));

    app.click(
        wid,
        list_rect.origin.x.0 + 20.0,
        list_rect.origin.y.0 + 30.0,
    );
    app.click(
        wid,
        list_rect.origin.x.0 + 20.0,
        list_rect.origin.y.0 + 30.0,
    );
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(list_rect.origin.x.0 + 20.0),
                px(list_rect.origin.y.0 + 30.0),
            ),
            button: PointerButton::Primary,
            modifiers: Modifiers::CTRL | Modifiers::META,
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(
                px(list_rect.origin.x.0 + 20.0),
                px(list_rect.origin.y.0 + 30.0),
            ),
            button: PointerButton::Primary,
            modifiers: Modifiers::CTRL | Modifiers::META,
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(list_rect.origin.x.0 + 20.0),
                px(list_rect.origin.y.0 + 30.0),
            ),
            button: PointerButton::Middle,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(
                px(list_rect.origin.x.0 + 20.0),
                px(list_rect.origin.y.0 + 30.0),
            ),
            button: PointerButton::Middle,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(list_rect.origin.x.0 + 20.0),
                px(list_rect.origin.y.0 + 30.0),
            ),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(
                px(list_rect.origin.x.0 + 20.0),
                px(list_rect.origin.y.0 + 30.0),
            ),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!clicks.borrow().is_empty());
    assert_eq!(ctx_menus.borrow().len(), 1);

    app.inject_input(wid, InputKind::PointerLeave);
    assert_eq!(hovers.borrow().last().copied().flatten(), None);

    app.window_mut(wid)
        .expect("w")
        .focus_node(list.root(), true);
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::PageDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::PageUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    assert!(!activates.borrow().is_empty());

    app.scroll(
        wid,
        list_rect.center().x.0,
        list_rect.center().y.0,
        0.0,
        48.0,
    );
    assert!(!scrolls.borrow().is_empty());

    {
        let w = app.window_mut(wid).expect("w");
        list.set_active_key(w, Some(50));
        assert_eq!(list.active_key(), Some(50));
        assert!(list.scroll_to_key(w, &50));
        assert!(!list.scroll_to_key(w, &9999));
        list.scroll_by(w, 24.0);
        list.set_hover_color(w, theme.palette.market_up);
        list.set_overlay_state(w, ListOverlayState::Loading);
        list.set_overlay_state(
            w,
            ListOverlayState::Empty {
                title: SmolStr::new_static("Empty"),
                detail: SmolStr::new_static("Nothing to display"),
            },
        );
        list.set_overlay_state(w, ListOverlayState::Ready);
        list.sync_theme(w, &theme);

        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(
            &mut ctx,
            &keys[..2],
            |i| (labels[i].as_str(), 0.5),
            &mut bind_count,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("shrink");
    assert!(list.stats().slot_evictions > 0);
    let dump = app.dump_dom(wid);
    let hidden_items = dump
        .iter()
        .filter(|n| n.a11y_role == Some(accesskit::Role::ListItem) && !n.visible)
        .count();
    assert!(hidden_items > 0);

    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(&mut ctx, &[], |_| ("", 0.0), &mut bind_count);
    }
    assert!(list.visible_range().is_empty());
}

#[test]
fn virtual_list_variable_sticky_and_bottom_up_cumulative_hover() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-var-bot",
            LogicalSize::new(px(400.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (mut var_list, mut bot_list) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let top_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(120.0)),
            Default::default(),
        );
        let bot_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(120.0)),
            Default::default(),
        );
        let var_list = VirtualList::<SmolStr, DemoRowSlot>::mount(
            &mut ctx,
            top_host,
            VirtualListConfig::new("feed")
                .extent(RowExtent::Variable)
                .sticky_header_height(22.0),
        );
        let bot_list = VirtualList::<u64, DemoRowSlot>::mount(
            &mut ctx,
            bot_host,
            VirtualListConfig::new("asks")
                .direction(StackDirection::BottomUp)
                .extent(RowExtent::Uniform(22.0))
                .hover_overlay(HoverOverlay::CumulativeFromEdge),
        );
        (var_list, bot_list)
    };

    let _ = app.step_window(wid, 16.0).expect("layout");
    let var_keys: Vec<SmolStr> = (0..20).map(|i| format_smolstr!("k-{i}")).collect();
    let heights: Vec<f32> = (0..20)
        .map(|i| if i % 3 == 0 { 44.0 } else { 26.0 })
        .collect();
    let groups = [
        StickyGroupSpan {
            start_row: 0,
            label: SmolStr::new_static("Today"),
        },
        StickyGroupSpan {
            start_row: 6,
            label: SmolStr::new_static("Yesterday"),
        },
    ];
    let bot_keys: Vec<u64> = (1..=30).collect();
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        var_list.sync_variable(
            &mut ctx,
            &var_keys,
            &heights,
            &groups,
            |i| (var_keys[i].as_str(), 0.1),
            &mut binds,
        );
        bot_list.sync_uniform(&mut ctx, &bot_keys, |_| ("ask", 0.3), &mut binds);
    }
    let _ = app.step_window(wid, 16.0).expect("paint");

    let bot_rect = bot_list.viewport_rect(app.window(wid).expect("w"));
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(bot_rect.origin.x.0 + 20.0),
                px(bot_rect.origin.y.0 + bot_rect.size.height.0 - 30.0),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(wid, InputKind::PointerLeave);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.is_alive(var_list.sticky_header_node()));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        var_list.prewarm_slots(&mut ctx, 20, 26.0);
        var_list.set_scroll_y(ctx.window, 175.0);
        var_list.sync_variable(
            &mut ctx,
            &var_keys,
            &heights,
            &groups,
            |i| (var_keys[i].as_str(), 0.1),
            &mut binds,
        );
        var_list.sync_theme(ctx.window, &theme);
        bot_list.sync_theme(ctx.window, &theme);
    }
    let var_rect = var_list.viewport_rect(app.window(wid).expect("w"));
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(var_rect.origin.x.0 + 16.0),
                px(var_rect.origin.y.0 + 4.0),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    app.click(wid, var_rect.origin.x.0 + 16.0, var_rect.origin.y.0 + 4.0);
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(var_rect.origin.x.0 + 16.0),
                px(var_rect.origin.y.0 + 4.0),
            ),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(wid).expect("w");
        bot_list.set_hover_index(w, Some(2), 0.72);
        assert_eq!(bot_list.hovered_index(), Some(2));
        assert!(bot_list.viewport_height() > 0.0);
        assert!(bot_list.max_scroll() > 0.0);
        assert_eq!(bot_list.row_count(), 30);
        assert!(bot_list.row_node_for_key(&1).is_some());
        let (rv, row_v, edge_l) = bot_list.hover_overlay_nodes();
        assert!(w.is_alive(rv) && w.is_alive(row_v) && w.is_alive(edge_l));
        assert!(bot_list.slot_for_visible(0).is_some());
        assert!(bot_list.row_node_for_visible(0).is_some());
        bot_list.set_row_extent(RowExtent::Uniform(26.0), 1.0);
        bot_list.set_row_extent(RowExtent::Variable, 1.0);
        bot_list.clear_content(w);
        assert!(bot_list.slot_for_visible(0).is_none());
    }
    let _ = app.step_window(wid, 16.0).expect("scrolled");
    assert!(var_list.total_height() > 500.0);
    assert!(bot_list.effective_row_height() >= 22.0);
}

#[test]
fn virtual_list_sync_scroll_motion_only_reconcile_and_visible_slot_visit() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-scroll-fast",
            LogicalSize::new(px(360.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (mut var_list, mut plain_list) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let h1 = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(100.0)),
            Default::default(),
        );
        let h2 = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(100.0)),
            Default::default(),
        );
        let var_list = VirtualList::<u64, DemoRowSlot>::mount(
            &mut ctx,
            h1,
            VirtualListConfig::new("var")
                .extent(RowExtent::Variable)
                .overscan(3)
                .hover_overlay(HoverOverlay::SingleRow)
                .sticky_header_height(20.0),
        );
        let plain_list = VirtualList::<u64, DemoRowSlot>::mount(
            &mut ctx,
            h2,
            VirtualListConfig::new("plain")
                .extent(RowExtent::Uniform(24.0))
                .hover_overlay(HoverOverlay::None),
        );
        (var_list, plain_list)
    };

    let _ = app.step_window(wid, 16.0).expect("layout");
    let keys: Vec<u64> = (0..60).collect();
    let heights: Vec<f32> = (0..60)
        .map(|i| if i % 2 == 0 { 30.0 } else { 24.0 })
        .collect();
    let groups = [
        StickyGroupSpan {
            start_row: 0,
            label: SmolStr::new_static("G0"),
        },
        StickyGroupSpan {
            start_row: 5,
            label: SmolStr::new_static("G1"),
        },
        StickyGroupSpan {
            start_row: 20,
            label: SmolStr::new_static("G2"),
        },
    ];
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        assert!(!var_list.sync_scroll_motion_only(w, &groups));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        var_list.prewarm_slots(&mut ctx, 12, 28.0);
        var_list.sync_variable(
            &mut ctx,
            &keys,
            &heights,
            &groups,
            |_| ("row", 0.25),
            &mut binds,
        );
        plain_list.sync_uniform(&mut ctx, &keys, |_| ("u", 0.1), &mut binds);
        assert_eq!(plain_list.sticky_header_node(), plain_list.root());
        assert_eq!(
            plain_list.hover_overlay_nodes(),
            (plain_list.root(), plain_list.root(), plain_list.root())
        );
        plain_list.set_hover_color(ctx.window, theme.palette.accent);
        plain_list.set_hover_index(ctx.window, Some(1), 1.0);
        plain_list.sync_theme(ctx.window, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("paint");

    let mut visited = 0usize;
    var_list.for_each_visible_slot_mut(|_, slot| {
        slot.theme_syncs += 1;
        visited += 1;
    });
    assert!(visited > 0);
    let mut total_slots = 0usize;
    var_list.for_each_slot_mut(|slot| {
        slot.theme_syncs += 1;
        total_slots += 1;
    });
    assert!(total_slots >= visited);

    let binds_before_motion = binds;
    {
        let w = app.window_mut(wid).expect("w");
        var_list.set_hover_index(w, Some(1), 1.0);
        assert!(var_list.set_scroll_y(w, 8.0));
        assert!(var_list.sync_scroll_motion_only(w, &groups));
        assert!(var_list.set_scroll_y(w, 12.0));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        assert!(!var_list.sync_scroll(&mut ctx, &groups, |_| ("row", 0.25), &mut binds));
        assert_eq!(binds, binds_before_motion);

        assert!(var_list.set_scroll_y(ctx.window, 260.0));
        assert!(var_list.sync_scroll(&mut ctx, &groups, |_| ("row", 0.25), &mut binds));
        assert!(var_list.baked_scroll_y().is_finite());
        assert!(binds > binds_before_motion);

        assert!(var_list.set_scroll_y(ctx.window, 0.0));
        assert!(var_list.sync_scroll(&mut ctx, &[], |_| ("row", 0.25), &mut binds));
        assert!(var_list.sync_scroll_motion_only(ctx.window, &[]));
    }
    let _ = app.step_window(wid, 16.0).expect("post");
}

#[test]
fn virtual_list_frozen_layer_empty_reconcile_and_defaults() {
    assert_eq!(RowExtent::default(), RowExtent::Uniform(28.0));
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-frozen",
            LogicalSize::new(px(360.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let mut list = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        VirtualList::<u64, DemoRowSlot>::mount_internal(
            &mut ctx,
            root,
            VirtualListConfig::new("frozen-list")
                .extent(RowExtent::Uniform(24.0))
                .separators(true)
                .hover_overlay(HoverOverlay::SingleRow),
            Some(100.0),
        )
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let keys: Vec<u64> = (0..40).collect();
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(&mut ctx, &keys, |_| ("f", 0.2), &mut binds);
        list.set_overscan(0);
        list.set_overscan(2);
        list.set_frozen_pane_width(ctx.window, 120.0);
        list.set_frozen_pane_width(ctx.window, 0.0);
        list.set_frozen_pane_width(ctx.window, 100.0);
        list.set_rows_scroll_x(ctx.window, 16.0);
        list.set_rows_scroll_x(ctx.window, f32::NAN);
        list.sync_theme(ctx.window, &theme);
        list.set_hover_index(ctx.window, Some(1), 1.0);
        list.set_scroll_y(ctx.window, 120.0);
        list.sync_uniform(&mut ctx, &keys, |_| ("f", 0.2), &mut binds);
        let mut next_keys: Vec<u64> = (0..2).collect();
        list.sync_uniform(&mut ctx, &next_keys, |_| ("f", 0.2), &mut binds);
        next_keys.clear();
        list.sync_uniform(&mut ctx, &next_keys, |_| ("f", 0.2), &mut binds);
    }
    let _ = app.step_window(wid, 16.0).expect("empty");
}

#[test]
fn virtual_list_rebind_visible_pool_fast_path_and_variable_unchanged_heights() {
    let mut pool = KeyedSlotPool::<u64>::with_capacity(4);
    pool.reconcile([10, 20, 30]);
    assert!(!pool.mark_all_reused_if_matching(&[10, 20]));
    assert!(!pool.mark_all_reused_if_matching(&[10, 25, 30]));
    assert!(pool.mark_all_reused_if_matching(&[10, 20, 30]));
    assert!(pool.vacated().is_empty());
    assert!(pool.bindings().iter().all(|b| b.reused));

    let mut core = VirtualListCore::new(StackDirection::TopDown, RowExtent::Variable, 1);
    core.set_viewport_height(100.0);
    let heights = [24.0f32, 36.0, 28.0, 40.0];
    core.set_variable(&heights, 1.0);
    let total_1x = core.total_height();
    assert!((total_1x - 128.0).abs() < 0.01);
    core.set_variable(&heights, 1.0);
    assert!((core.total_height() - total_1x).abs() < 0.01);
    core.set_variable(&heights, 1.25);
    assert!(core.total_height().is_finite());

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-rebind",
            LogicalSize::new(px(360.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (mut u_list, mut v_list) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let u = VirtualList::<u64, DemoRowSlot>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("rebind-u")
                .extent(RowExtent::Uniform(24.0))
                .hover_overlay(HoverOverlay::SingleRow),
        );
        let v = VirtualList::<u64, DemoRowSlot>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("rebind-v").extent(RowExtent::Variable),
        );
        (u, v)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let keys: Vec<u64> = (0..12).collect();
    let var_heights: Vec<f32> = (0..12)
        .map(|i| if i % 2 == 0 { 24.0 } else { 32.0 })
        .collect();
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        u_list.rebind_visible(&mut ctx, |_| ("empty", 0.0), &mut binds);
        assert_eq!(binds, 0);

        u_list.sync_uniform(&mut ctx, &keys, |_| ("u0", 0.1), &mut binds);
        let mounts_before = u_list.stats().slot_mounts;
        let binds_after_sync = binds;
        u_list.rebind_visible(&mut ctx, |_| ("u1", 0.5), &mut binds);
        assert!(binds > binds_after_sync);
        assert_eq!(u_list.stats().slot_mounts, mounts_before);
        let (range_veil, row_veil, edge_line) = u_list.hover_overlay_nodes();
        assert_eq!(range_veil, u_list.root());
        assert_ne!(row_veil, u_list.root());
        assert_eq!(edge_line, u_list.root());

        v_list.sync_variable(
            &mut ctx,
            &keys,
            &var_heights,
            &[],
            |_| ("v0", 0.2),
            &mut binds,
        );
        let v_binds = binds;
        v_list.rebind_visible(&mut ctx, |_| ("v1", 0.6), &mut binds);
        assert!(binds > v_binds);
    }
    let _ = app.step_window(wid, 16.0).expect("rebound");
}

fn count_band_ink(img: &RgbaImage, bg: [u8; 4], x0: f32, y0: f32, x1: f32, y1: f32) -> usize {
    let min_x = (x0.floor().max(0.0) as u32).min(img.width);
    let max_x = (x1.ceil().max(0.0) as u32).min(img.width);
    let min_y = (y0.floor().max(0.0) as u32).min(img.height);
    let max_y = (y1.ceil().max(0.0) as u32).min(img.height);
    let mut hits = 0usize;
    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = img.pixel_at(x, y);
            let dr = (i32::from(p[0]) - i32::from(bg[0])).abs();
            let dg = (i32::from(p[1]) - i32::from(bg[1])).abs();
            let db = (i32::from(p[2]) - i32::from(bg[2])).abs();
            if dr.max(dg).max(db) >= 32 {
                hits += 1;
            }
        }
    }
    hits
}

fn count_green_ink(img: &RgbaImage, x0: f32, y0: f32, x1: f32, y1: f32) -> usize {
    let min_x = (x0.floor().max(0.0) as u32).min(img.width);
    let max_x = (x1.ceil().max(0.0) as u32).min(img.width);
    let min_y = (y0.floor().max(0.0) as u32).min(img.height);
    let max_y = (y1.ceil().max(0.0) as u32).min(img.height);
    let mut hits = 0usize;
    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = img.pixel_at(x, y);
            if p[1] >= 80 && i32::from(p[1]) - i32::from(p[0]) >= 30 {
                hits += 1;
            }
        }
    }
    hits
}

fn assert_no_clip_for_motion_layer(w: &Window, layer: NodeId, stationary_clip_node: NodeId) {
    let own_slot = w.motion().slot_of(layer);
    let inh_slot = w.motion().inherit_slot_of(layer);
    assert!(own_slot != 0 && inh_slot != 0);
    let clips = &w.display_list().clips;
    assert!(
        !clips
            .iter()
            .any(|c| c.motion_id == own_slot || c.motion_id == inh_slot),
        "translated layer {:?} must not push GPU clip entries (own={own_slot}, inh={inh_slot})",
        layer
    );
    let stat_r = w.node_screen_rect(stationary_clip_node);
    let dpr = w.scale().value().max(1.0);
    let has_stationary = clips.iter().any(|c| {
        c.motion_id == 0
            && (c.rect[0] - stat_r.origin.x.0 * dpr).abs() <= 1.5
            && (c.rect[1] - stat_r.origin.y.0 * dpr).abs() <= 1.5
            && (c.rect[2] - stat_r.size.width.0 * dpr).abs() <= 1.5
            && (c.rect[3] - stat_r.size.height.0 * dpr).abs() <= 1.5
    });
    assert!(
        has_stationary,
        "stationary clip node {:?} must emit a motion_id=0 GPU clip",
        stationary_clip_node
    );
}

struct InkRowSlot {
    text: RetainedTextHandle,
    color: Color,
}

impl RowSlot for InkRowSlot {
    type Item<'a> = &'a str;
    type Context<'a> = Color;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let color = ctx.theme.palette.text_primary;
        let text = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Numeric, color)
            .pointer_transparent(true)
            .layout(
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .height_percent(1.0)
                    .overflow_hidden(),
            )
            .mount(ctx, host.row_node, "");
        Self { text, color }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.color != *user {
            self.color = *user;
            let _ = self.text.set_color(ctx.window, *user);
        }
        let _ = self.text.set_text(ctx.window, item);
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        let _ = self.text.set_text(window, "");
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.text.sync_theme(window, theme, self.color);
    }
}

fn assert_three_band_ink(img: &RgbaImage, bg: [u8; 4], x0: f32, y0: f32, x1: f32, y1: f32) {
    let h = y1 - y0;
    let band_h = (h / 3.0).floor().max(1.0);
    let top = count_band_ink(img, bg, x0, y0 + 2.0, x1, y0 + band_h);
    let mid = count_band_ink(img, bg, x0, y0 + band_h, x1, y0 + band_h * 2.0);
    let bot = count_band_ink(img, bg, x0, y0 + band_h * 2.0, x1, y1 - 2.0);
    assert!(
        top > 20 && mid > 20 && bot > 20,
        "expected foreground text ink across all 3 bands (top={top}, mid={mid}, bot={bot})"
    );
}

#[test]
fn virtual_list_readback_scrolled_top_down_bottom_up_and_variable_no_moving_clip() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-readback-scroll",
            LogicalSize::new(px(400.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let keys: Vec<u32> = (0..80).collect();
    let labels: Vec<SmolStr> = keys
        .iter()
        .map(|i| format_smolstr!("ROW-{i:03} 88888.88 12345.67"))
        .collect();
    let mut fg = theme.palette.text_primary;

    for direction in [StackDirection::TopDown, StackDirection::BottomUp] {
        let mut list = {
            let w = app.window_mut(wid).expect("w");
            w.clear_children(w.root());
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            VirtualList::<u32, InkRowSlot>::mount(
                &mut ctx,
                root,
                VirtualListConfig::new("dir-list")
                    .direction(direction)
                    .extent(RowExtent::Uniform(24.0))
                    .overscan(1),
            )
        };
        let _ = app.step_window(wid, 16.0).expect("layout");
        assert_eq!(list.sticky_clip_host(), None);
        assert_eq!(
            app.window(wid)
                .expect("w")
                .layout_style(list.rows_layer())
                .map(|ls| ls.clip),
            Some(Clip::None)
        );

        {
            let w = app.window_mut(wid).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            list.sync_uniform(&mut ctx, &keys, |i| labels[i].as_str(), &mut fg);
        }
        let _ = app.step_window(wid, 16.0).expect("initial");

        let vp_r = list.viewport_rect(app.window(wid).expect("w"));
        let vp_h = vp_r.size.height.0;
        for frac in [0.5_f32, 1.5_f32] {
            let target_y = vp_h * frac;
            {
                let w = app.window_mut(wid).expect("w");
                assert!(list.set_scroll_y(w, target_y));
                let mut ctx = UiContext::new(w, Arc::clone(&theme));
                list.sync_uniform(&mut ctx, &keys, |i| labels[i].as_str(), &mut fg);
            }
            let _ = app.step_window(wid, 16.0).expect("scrolled");
            {
                let w = app.window(wid).expect("w");
                assert_no_clip_for_motion_layer(w, list.rows_layer(), list.root());
            }
            let img = app.readback(wid).expect("readback");
            let bg = img.pixel_at(img.width - 12, 2);
            assert_three_band_ink(
                &img,
                bg,
                vp_r.origin.x.0 + 4.0,
                vp_r.origin.y.0,
                vp_r.origin.x.0 + 220.0,
                vp_r.origin.y.0 + vp_h,
            );
        }
    }

    let heights: Vec<f32> = keys
        .iter()
        .map(|&i| if i % 2 == 0 { 26.0 } else { 22.0 })
        .collect();
    let mut var_list = {
        let w = app.window_mut(wid).expect("w");
        w.clear_children(w.root());
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        VirtualList::<u32, InkRowSlot>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("var-readback")
                .extent(RowExtent::Variable)
                .overscan(4),
        )
    };
    let _ = app.step_window(wid, 16.0).expect("var layout");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        var_list.sync_variable(
            &mut ctx,
            &keys,
            &heights,
            &[],
            |i| labels[i].as_str(),
            &mut fg,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("var initial");

    let vp_r = var_list.viewport_rect(app.window(wid).expect("w"));
    let vp_h = vp_r.size.height.0;
    {
        let w = app.window_mut(wid).expect("w");
        assert!(var_list.set_scroll_y(w, 12.0));
        assert!(var_list.sync_scroll_motion_only(w, &[]));
    }
    let mot_out = app.step_window(wid, 16.0).expect("var motion only");
    assert!(mot_out.motion_only_update);
    let img_m = app.readback(wid).expect("var motion rb");
    let bg_m = img_m.pixel_at(img_m.width - 12, 2);
    assert_three_band_ink(
        &img_m,
        bg_m,
        vp_r.origin.x.0 + 4.0,
        vp_r.origin.y.0,
        vp_r.origin.x.0 + 220.0,
        vp_r.origin.y.0 + vp_h,
    );

    for target_y in [vp_h * 0.5, vp_h * 1.5] {
        {
            let w = app.window_mut(wid).expect("w");
            assert!(var_list.set_scroll_y(w, target_y));
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let _ = var_list.sync_scroll(&mut ctx, &[], |i| labels[i].as_str(), &mut fg);
        }
        let _ = app.step_window(wid, 16.0).expect("var sync_scroll");
        {
            let w = app.window(wid).expect("w");
            assert_no_clip_for_motion_layer(w, var_list.rows_layer(), var_list.root());
        }
        let img = app.readback(wid).expect("var scrolled rb");
        let bg = img.pixel_at(img.width - 12, 2);
        assert_three_band_ink(
            &img,
            bg,
            vp_r.origin.x.0 + 4.0,
            vp_r.origin.y.0,
            vp_r.origin.x.0 + 220.0,
            vp_r.origin.y.0 + vp_h,
        );
    }
    {
        let w = app.window_mut(wid).expect("w");
        assert!(var_list.set_scroll_y(w, vp_h * 1.5 + 6.0));
        assert!(var_list.sync_scroll_motion_only(w, &[]));
    }
    let mot2 = app.step_window(wid, 16.0).expect("var motion2");
    assert!(mot2.motion_only_update);
    let img_m2 = app.readback(wid).expect("var motion2 rb");
    let bg_m2 = img_m2.pixel_at(img_m2.width - 12, 2);
    assert_three_band_ink(
        &img_m2,
        bg_m2,
        vp_r.origin.x.0 + 4.0,
        vp_r.origin.y.0,
        vp_r.origin.x.0 + 220.0,
        vp_r.origin.y.0 + vp_h,
    );
}

#[test]
fn virtual_list_sticky_header_clips_row_bleed_and_renders_below_header() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-sticky-clip",
            LogicalSize::new(px(400.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let sticky_h = 24.0_f32;
    let mut list = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        VirtualList::<u32, InkRowSlot>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("sticky-feed")
                .extent(RowExtent::Variable)
                .overscan(3)
                .sticky_header_height(sticky_h),
        )
    };
    let _ = app.step_window(wid, 16.0).expect("layout");
    let clip_host = list.sticky_clip_host().expect("sticky_clip_host");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.parent(list.rows_layer()), Some(clip_host));
        assert_eq!(
            w.layout_style(clip_host).map(|ls| ls.clip),
            Some(Clip::Bounds)
        );
        assert_eq!(
            w.layout_style(list.rows_layer()).map(|ls| ls.clip),
            Some(Clip::None)
        );
    }

    let keys: Vec<u32> = (0..60).collect();
    let heights: Vec<f32> = vec![24.0; 60];
    let labels: Vec<SmolStr> = keys
        .iter()
        .map(|i| format_smolstr!("GREEN-ROW-{i:03} 99999.99"))
        .collect();
    let groups = [
        StickyGroupSpan {
            start_row: 0,
            label: SmolStr::new_static("G0"),
        },
        StickyGroupSpan {
            start_row: 16,
            label: SmolStr::new_static("G1"),
        },
        StickyGroupSpan {
            start_row: 30,
            label: SmolStr::new_static("G2"),
        },
    ];
    let mut green = Color::srgb(0.15, 0.95, 0.45, 1.0);
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_variable(
            &mut ctx,
            &keys,
            &heights,
            &groups,
            |i| labels[i].as_str(),
            &mut green,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("init");

    let vp_r = list.viewport_rect(app.window(wid).expect("w"));
    let vp_h = vp_r.size.height.0;
    for frac in [0.5_f32, 1.5_f32] {
        let target_y = vp_h * frac;
        {
            let w = app.window_mut(wid).expect("w");
            assert!(list.set_scroll_y(w, target_y));
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            list.sync_variable(
                &mut ctx,
                &keys,
                &heights,
                &groups,
                |i| labels[i].as_str(),
                &mut green,
            );
        }
        let _ = app.step_window(wid, 16.0).expect("sticky scrolled");
        {
            let w = app.window(wid).expect("w");
            assert_no_clip_for_motion_layer(w, list.rows_layer(), list.root());
            let ch_ty = w.node_motion(clip_host).translate.y;
            let rl_ty = w.node_motion(list.rows_layer()).translate.y;
            assert!((ch_ty - sticky_h).abs() < 0.05);
            let expected_delta = -(list.scroll_y() - list.baked_scroll_y());
            assert!((ch_ty + rl_ty - expected_delta).abs() < 0.05);
        }
        let img = app.readback(wid).expect("sticky rb");
        let bleed = count_green_ink(
            &img,
            vp_r.origin.x.0,
            vp_r.origin.y.0,
            vp_r.origin.x.0 + 260.0,
            vp_r.origin.y.0 + sticky_h - 1.0,
        );
        assert_eq!(
            bleed, 0,
            "zero row ink may bleed behind translucent sticky header (frac={frac}, bleed={bleed})"
        );
        let below_y0 = vp_r.origin.y.0 + sticky_h + 2.0;
        let below_h = (vp_r.origin.y.0 + vp_h - below_y0).max(3.0);
        let band = (below_h / 3.0).floor().max(1.0);
        let top = count_green_ink(
            &img,
            vp_r.origin.x.0 + 4.0,
            below_y0,
            vp_r.origin.x.0 + 240.0,
            below_y0 + band,
        );
        let mid = count_green_ink(
            &img,
            vp_r.origin.x.0 + 4.0,
            below_y0 + band,
            vp_r.origin.x.0 + 240.0,
            below_y0 + band * 2.0,
        );
        let bot = count_green_ink(
            &img,
            vp_r.origin.x.0 + 4.0,
            below_y0 + band * 2.0,
            vp_r.origin.x.0 + 240.0,
            vp_r.origin.y.0 + vp_h - 2.0,
        );
        assert!(
            top > 20 && mid > 20 && bot > 20,
            "expected green row ink below sticky header (frac={frac}, top={top}, mid={mid}, bot={bot})"
        );
    }

    let push_scroll = 16.0 * 24.0 - 10.0;
    {
        let w = app.window_mut(wid).expect("w");
        assert!(list.set_scroll_y(w, push_scroll));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = list.sync_scroll(&mut ctx, &groups, |i| labels[i].as_str(), &mut green);
    }
    let _ = app.step_window(wid, 16.0).expect("sticky push");
    let ch_ty_push = app
        .window(wid)
        .expect("w")
        .node_motion(clip_host)
        .translate
        .y;
    assert!((ch_ty_push - 10.0).abs() < 0.1);
    let img_push = app.readback(wid).expect("sticky push rb");
    let push_bleed = count_green_ink(
        &img_push,
        vp_r.origin.x.0,
        vp_r.origin.y.0,
        vp_r.origin.x.0 + 260.0,
        vp_r.origin.y.0 + 9.0,
    );
    assert_eq!(push_bleed, 0);

    {
        let w = app.window_mut(wid).expect("w");
        let win_root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let dual_sticky = VirtualList::<u32, InkRowSlot>::mount_internal(
            &mut ctx,
            win_root,
            VirtualListConfig::new("dual-sticky")
                .extent(RowExtent::Uniform(24.0))
                .sticky_header_height(20.0),
            Some(80.0),
        );
        assert!(dual_sticky.sticky_clip_host().is_some());
    }
}

struct ClickableRowSlot {
    btn: ButtonHandle,
    bound_key: Rc<RefCell<u32>>,
}

impl RowSlot for ClickableRowSlot {
    type Item<'a> = u32;
    type Context<'a> = Rc<RefCell<Vec<u32>>>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let bound_key = Rc::new(RefCell::new(u32::MAX));
        let btn = Button::new("Act")
            .size(ControlSize::Xs)
            .mount_with(ctx, host.row_node, || {});
        Self { btn, bound_key }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if *self.bound_key.borrow() == u32::MAX {
            let log = Rc::clone(user);
            let key_ref = Rc::clone(&self.bound_key);
            ctx.window.on_event(
                self.btn.root(),
                crate::interaction::EventPhase::Target,
                move |ev, _| {
                    if matches!(
                        ev.event,
                        crate::interaction::RoutedEvent::Click {
                            button: PointerButton::Primary,
                            ..
                        }
                    ) {
                        log.borrow_mut().push(*key_ref.borrow());
                        return crate::interaction::Propagation::Stop;
                    }
                    crate::interaction::Propagation::Continue
                },
            );
        }
        *self.bound_key.borrow_mut() = item;
        let _ = self
            .btn
            .set_label(ctx.window, format_smolstr!("Act {item}"));
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {}

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.btn.sync_theme(window, theme);
    }
}

#[test]
fn virtual_list_child_button_click_hit_testing_after_deep_scroll() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-child-hit",
            LogicalSize::new(px(360.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let mut list = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        VirtualList::<u32, ClickableRowSlot>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("clickable-rows")
                .extent(RowExtent::Uniform(28.0))
                .overscan(1),
        )
    };
    let _ = app.step_window(wid, 16.0).expect("layout");
    let keys: Vec<u32> = (0..50).collect();
    let mut clicked = Rc::new(RefCell::new(Vec::<u32>::new()));
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(&mut ctx, &keys, |i| keys[i], &mut clicked);
    }
    let _ = app.step_window(wid, 16.0).expect("init");

    let vp_h = list
        .viewport_rect(app.window(wid).expect("w"))
        .size
        .height
        .0;
    let deep_scroll = vp_h * 1.4;
    {
        let w = app.window_mut(wid).expect("w");
        assert!(list.set_scroll_y(w, deep_scroll));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(&mut ctx, &keys, |i| keys[i], &mut clicked);
    }
    let _ = app.step_window(wid, 16.0).expect("scrolled");

    let target_key = ((deep_scroll / 28.0).ceil() as u32) + 1;
    let btn_rect = {
        let w = app.window(wid).expect("w");
        let slot = list
            .slot_for_key(&target_key)
            .expect("visible scrolled slot");
        w.node_visual_rect(slot.btn.root())
    };
    app.click(wid, btn_rect.center().x.0, btn_rect.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("clicked");
    assert_eq!(clicked.borrow().as_slice(), &[target_key]);
}

#[test]
fn virtual_list_set_row_extent_respects_dpi_scale() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-dpi-extent",
            LogicalSize::new(px(320.0), px(160.0)),
            ScaleFactor::new(1.25),
        )
        .expect("win");
    let theme = Theme::dark();
    let mut list = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        VirtualList::<u32, InkRowSlot>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("dpi-list").extent(RowExtent::Uniform(22.0)),
        )
    };
    list.set_row_extent(RowExtent::Uniform(22.0), 1.25);
    assert!((list.effective_row_height() - 22.4).abs() < 1e-4);
    list.set_row_extent(RowExtent::Uniform(22.0), 1.0);
    assert!((list.effective_row_height() - 22.0).abs() < 1e-4);
    list.set_row_extent(RowExtent::Uniform(22.0), f32::NAN);
    assert!((list.effective_row_height() - 22.0).abs() < 1e-4);
    list.set_row_extent(RowExtent::Variable, 1.25);
}

#[test]
fn virtual_list_hover_move_scrollbar_suppression_and_cursor_follow_hover_card() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-hover-follow",
            LogicalSize::new(px(480.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let hover_events = Rc::new(RefCell::new(
        Vec::<Option<(u32, usize, LogicalPoint)>>::new(),
    ));
    let move_events = Rc::new(RefCell::new(Vec::<(u32, usize, LogicalPoint)>::new()));

    let (mut list, mut card) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let he = Rc::clone(&hover_events);
        let me = Rc::clone(&move_events);
        let cfg = VirtualListConfig::<u32>::new("follow-list")
            .extent(RowExtent::Uniform(28.0))
            .hover_overlay(HoverOverlay::SingleRow)
            .on_hover(move |ev| {
                he.borrow_mut()
                    .push(ev.map(|e| (*e.key, e.row_index, e.cursor)));
            })
            .on_hover_move(move |ev| {
                me.borrow_mut().push((*ev.key, ev.row_index, ev.cursor));
            });
        let list = VirtualList::<u32, DemoRowSlot>::mount(&mut ctx, root, cfg);
        let card = HoverCard::cursor_follow()
            .width(px(140.0))
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box_plain(p, LayoutStyle::default().size(px(124.0), px(48.0)));
            });
        (list, card)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let keys: Vec<u32> = (0..40).collect();
    let labels: Vec<SmolStr> = keys.iter().map(|k| format_smolstr!("Row {k}")).collect();
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        list.sync_uniform(&mut ctx, &keys, |i| (labels[i].as_str(), 0.1), &mut binds);
        card.move_to(w, LogicalPoint::new(px(40.0), px(40.0)), &theme);
        assert!(!card.is_visible());
    }
    let _ = app.step_window(wid, 16.0).expect("painted");

    let list_rect = list.viewport_rect(app.window(wid).expect("w"));
    let p1 = LogicalPoint::new(
        px(list_rect.origin.x.0 + 40.0),
        px(list_rect.origin.y.0 + 14.0),
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: p1,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hover_events.borrow().len(), 1);
    assert_eq!(hover_events.borrow()[0], Some((0, 0, p1)));
    assert!(move_events.borrow().is_empty());

    {
        let w = app.window_mut(wid).expect("w");
        card.show_at_point(w, p1, None, &theme);
    }
    for _ in 0..20 {
        let _ = app.step_window(wid, 16.0).expect("fade-in");
    }
    let r1 = card.screen_rect(app.window(wid).expect("w"));
    assert!(r1.origin.x.0 >= p1.x.0 + 11.0);
    assert!((r1.origin.y.0 - p1.y.0).abs() <= 1.0);

    let p1_sub = LogicalPoint::new(px(p1.x.0 + 0.002), px(p1.y.0));
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: p1_sub,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(move_events.borrow().is_empty());

    let p2 = LogicalPoint::new(
        px(list_rect.origin.x.0 + 120.0),
        px(list_rect.origin.y.0 + 14.0),
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: p2,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hover_events.borrow().len(), 1);
    assert_eq!(move_events.borrow().as_slice(), &[(0, 0, p2)]);
    {
        let w = app.window_mut(wid).expect("w");
        card.move_to(w, p2, &theme);
    }
    let follow_out = app.step_window(wid, 16.0).expect("follow");
    assert!(follow_out.motion_only_update);
    assert!(!follow_out.did_layout && !follow_out.did_paint);
    let r2 = card.screen_rect(app.window(wid).expect("w"));
    assert!(r2.origin.x.0 > r1.origin.x.0 + 60.0);

    let p_right = LogicalPoint::new(
        px(list_rect.origin.x.0 + list_rect.size.width.0 - 30.0),
        px(list_rect.origin.y.0 + 14.0),
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: p_right,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(wid).expect("w");
        card.move_to(w, p_right, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("flip");
    let r_flip = card.screen_rect(app.window(wid).expect("w"));
    assert!(r_flip.origin.x.0 + r_flip.size.width.0 <= p_right.x.0);

    let p_sb = LogicalPoint::new(
        px(list_rect.origin.x.0 + list_rect.size.width.0 - 4.0),
        px(list_rect.origin.y.0 + 14.0),
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: p_sb,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hover_events.borrow().last().copied(), Some(None));

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: p1,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(
        hover_events.borrow().last().copied(),
        Some(Some((0, 0, p1)))
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(f32::NAN), px(14.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hover_events.borrow().last().copied(), Some(None));
}

#[test]
fn virtual_list_viewport_height_hint_controls_uniform_and_variable_sync() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-vh-hint",
            LogicalSize::new(px(360.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (mut uni, mut var) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let h1 = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(150.0)),
        );
        let h2 = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(150.0)),
        );
        let uni = VirtualList::<u64, DemoRowSlot>::mount(
            &mut ctx,
            h1,
            VirtualListConfig::new("uni-hint")
                .extent(RowExtent::Uniform(25.0))
                .overscan(0),
        );
        let var = VirtualList::<u64, DemoRowSlot>::mount(
            &mut ctx,
            h2,
            VirtualListConfig::new("var-hint")
                .extent(RowExtent::Variable)
                .overscan(0),
        );
        (uni, var)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let keys: Vec<u64> = (0..30).collect();
    let heights = vec![25.0f32; 30];
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        uni.set_viewport_height_hint(Some(75.0));
        uni.sync_uniform(&mut ctx, &keys, |_| ("u", 0.0), &mut binds);
        assert_eq!(uni.viewport_height(), 75.0);
        assert_eq!(uni.visible_range(), 0..3);

        var.set_viewport_height_hint(Some(50.0));
        var.sync_variable(&mut ctx, &keys, &heights, &[], |_| ("v", 0.0), &mut binds);
        assert_eq!(var.viewport_height(), 50.0);
        assert_eq!(var.visible_range(), 0..2);

        uni.set_viewport_height_hint(Some(f32::NAN));
        uni.sync_uniform(&mut ctx, &keys, |_| ("u", 0.0), &mut binds);
        assert!((uni.viewport_height() - 150.0).abs() <= 1.0);
        var.set_viewport_height_hint(None);
        var.sync_variable(&mut ctx, &keys, &heights, &[], |_| ("v", 0.0), &mut binds);
        assert!((var.viewport_height() - 150.0).abs() <= 1.0);
    }
}
