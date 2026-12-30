use std::{cell::Cell, rc::Rc, sync::Arc};

use ui::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        scroll_area::{ScrollArea, ScrollbarMetrics},
        virtual_list::{
            ListOverlayState, RowBindMeta, RowExtent, RowSlot, RowSlotHost, VirtualList,
            VirtualListConfig,
        },
    },
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::{TextRole, Theme},
    tree::ScrollAxes,
};

#[test]
fn overlay_scrollbar_hover_expand_drag_wheel_pulse_and_axes_both() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "scrollbars",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::new(2.0),
        )
        .expect("win");
    let theme = Theme::dark();
    let (sa_both, sa_h) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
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
        (sa_both, sa_h)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        sa_both.sync_theme(w, &theme);
        sa_h.sync_theme(w, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("theme sync");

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
    for dt in [16.0, 520.0, 120.0, 200.0] {
        let out = app.step_window(wid, dt).expect("wheel");
        assert!(!out.did_layout);
    }

    let hx = host_r.origin.x.0 + host_r.size.width.0 - ScrollbarMetrics::EDGE_INSET_PX - 2.0;
    let hy = host_r.origin.y.0 + 28.0;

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

struct IntegrationListRow {
    label: ui::controls::text::RetainedTextHandle,
}

impl RowSlot for IntegrationListRow {
    type Item<'a> = usize;
    type Context<'a> = ();

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let label = ui::controls::text::RetainedText::new(
            ui::controls::text::RetainedTextMode::FixedBox,
            TextRole::Body,
            ctx.theme.palette.text_primary,
        )
        .mount(ctx, host.row_node, "");
        Self { label }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        _user: &mut Self::Context<'_>,
    ) {
        let _ = self
            .label
            .set_text(ctx.window, format!("Row {item}").as_str());
    }

    fn deactivate_slot(&mut self, _window: &mut ui::app::Window) {}

    fn sync_theme(&mut self, window: &mut ui::app::Window, theme: &Theme) {
        self.label
            .sync_theme(window, theme, theme.palette.text_primary);
    }
}

#[test]
fn virtual_list_named_scroll_empty_state_callbacks_and_shift_wheel() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "virtual-list",
            LogicalSize::new(px(400.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let scrolled = Rc::new(Cell::new(0u32));
    let theme = Theme::dark();
    let (mut vl, mut vl_empty) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let sc = Rc::clone(&scrolled);
        let vl = VirtualList::<usize, IntegrationListRow>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("items")
                .extent(RowExtent::Uniform(28.0))
                .separators(false)
                .on_scroll(move |_| sc.set(sc.get() + 1)),
        );
        let vl_empty = VirtualList::<usize, IntegrationListRow>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("empty-items"),
        );
        (vl, vl_empty)
    };
    let _ = app.step_window(wid, 16.0).expect("layout");
    let keys: Vec<usize> = (0..500).collect();
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        vl.scroll_by(ctx.window, f32::NAN);
        vl.sync_uniform(&mut ctx, &keys, |idx| idx, &mut ());
        assert!(!vl.visible_range().is_empty());

        vl_empty.set_overlay_state(
            ctx.window,
            ListOverlayState::Empty {
                title: "No rows".into(),
                detail: "".into(),
            },
        );
        vl_empty.sync_uniform(&mut ctx, &[], |idx| idx, &mut ());
        assert!(vl_empty.visible_range().is_empty());
        vl.sync_theme(ctx.window, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("step");
    let vlr = app
        .window(wid)
        .expect("w")
        .node_rect(vl.root())
        .expect("vlr");
    app.scroll(wid, vlr.center().x.0, vlr.center().y.0, 0.0, 40.0);
    let _ = app.step_window(wid, 16.0).expect("scroll");
    assert!(scrolled.get() >= 1);
    let _ = (vl.is_scrollbar_visible(), vl_empty.root());
}
