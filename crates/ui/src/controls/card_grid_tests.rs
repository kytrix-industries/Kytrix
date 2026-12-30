use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;

use crate::{
    app::Window,
    context::{UiContext, WindowBackdropRoot},
    controls::card_grid::{
        CardGridCardSlot, CardGridConfig, CardGridDragConfig, CardGridDragEvent,
        CardGridDragIndicator, CardGridHandle, CardGridHeaderSlot, CardGridInputRow,
        CardGridSyncCallbacks, CardGridSyncParams,
    },
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
    tree::{FocusPolicy, NodeId},
};

fn test_solver(inner_w: f32, _prev_cols: usize) -> (usize, f32) {
    let w = if inner_w.is_finite() && inner_w > 0.0 {
        inner_w
    } else {
        320.0
    };
    let cols = ((w + 8.0) / 208.0).floor().max(1.0) as usize;
    let card_w = ((w - 8.0 * (cols.saturating_sub(1) as f32)) / (cols as f32)).min(260.0);
    (cols, card_w.max(80.0))
}

struct TestHdrSlot {
    root: NodeId,
    deactivations: usize,
}

impl CardGridHeaderSlot for TestHdrSlot {
    fn root(&self) -> NodeId {
        self.root
    }

    fn apply_width(&mut self, window: &mut Window, width_px: f32) {
        let _ = window.set_layout_style(
            self.root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(width_px), px(26.0)),
        );
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.deactivations += 1;
    }
}

struct TestCardSlot {
    root: NodeId,
    handle: NodeId,
    pin_btn: NodeId,
    width_updates: Rc<Cell<usize>>,
    deactivations: usize,
}

impl CardGridCardSlot for TestCardSlot {
    fn root(&self) -> NodeId {
        self.root
    }

    fn drag_handle(&self) -> Option<NodeId> {
        Some(self.handle)
    }

    fn apply_width(&mut self, window: &mut Window, width_px: f32) {
        self.width_updates.set(self.width_updates.get() + 1);
        let _ = window.set_layout_style(
            self.root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(width_px), px(120.0)),
        );
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.deactivations += 1;
    }
}

fn build_rows(count: usize) -> Vec<CardGridInputRow<u8, u32>> {
    let mut rows = Vec::with_capacity(count + 2);
    rows.push(CardGridInputRow::Header { key: 0 });
    let split = (count / 2).max(1).min(count);
    for i in 0..split {
        rows.push(CardGridInputRow::Item {
            key: i as u32,
            band_id: 0,
            visible_pos: i,
        });
    }
    if split < count {
        rows.push(CardGridInputRow::Header { key: 1 });
        for i in split..count {
            rows.push(CardGridInputRow::Item {
                key: i as u32,
                band_id: 1,
                visible_pos: i,
            });
        }
    }
    rows
}

fn mount_test_grid(
    app: &mut HeadlessApp,
    size: (f32, f32),
    handle_threshold_px: f32,
) -> (
    crate::tree::WindowId,
    NodeId,
    CardGridHandle<u8, u32, TestHdrSlot, TestCardSlot>,
    Rc<RefCell<Vec<CardGridDragEvent<u32>>>>,
    Rc<RefCell<Vec<u32>>>,
    Rc<Cell<f32>>,
    Rc<Cell<usize>>,
    Rc<Cell<usize>>,
) {
    let wid = app
        .create_window(
            "card-grid-test",
            LogicalSize::new(px(size.0), px(size.1)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();
    let drag_events: Rc<RefCell<Vec<CardGridDragEvent<u32>>>> = Rc::new(RefCell::new(Vec::new()));
    let clicks: Rc<RefCell<Vec<u32>>> = Rc::new(RefCell::new(Vec::new()));
    let scroll_y = Rc::new(Cell::new(0.0_f32));
    let resize_hits = Rc::new(Cell::new(0usize));
    let width_updates = Rc::new(Cell::new(0usize));

    let de = Rc::clone(&drag_events);
    let cl = Rc::clone(&clicks);
    let sc = Rc::clone(&scroll_y);
    let rh = Rc::clone(&resize_hits);

    let (body, grid) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let body = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column().fill());
        let cfg = CardGridConfig {
            a11y_label: SmolStr::new_static("Test Grid"),
            padding_px: 8.0,
            card_gap_px: 8.0,
            header_gap_px: 6.0,
            card_height_px: 120.0,
            header_height_px: 26.0,
            overscan_rows: 1,
            column_solver: test_solver,
            drag: Some(CardGridDragConfig {
                body_threshold_px: 5.0,
                handle_threshold_px,
                indicator_width_px: 2.0,
                on_event: Rc::new(move |ev| de.borrow_mut().push(ev)),
                on_click: Some(Rc::new(move |k| cl.borrow_mut().push(k))),
            }),
            on_scroll: Some(Rc::new(move |y| sc.set(y))),
            on_viewport_resized: Some(Rc::new(move || rh.set(rh.get() + 1))),
        };
        let grid = CardGridHandle::mount(&mut ctx, body, cfg);
        grid.attach_escape_handler(ctx.window, body);
        (body, grid)
    };
    (
        wid,
        body,
        grid,
        drag_events,
        clicks,
        scroll_y,
        resize_hits,
        width_updates,
    )
}

fn sync_grid(
    app: &mut HeadlessApp,
    wid: crate::tree::WindowId,
    theme: &Arc<Theme>,
    grid: &mut CardGridHandle<u8, u32, TestHdrSlot, TestCardSlot>,
    rows: &[CardGridInputRow<u8, u32>],
    item_count: usize,
    scroll_px: f32,
    width_updates: &Rc<Cell<usize>>,
) {
    let w = app.window_mut(wid).expect("w");
    let mut ctx = UiContext::new(w, Arc::clone(theme));
    let wu = Rc::clone(width_updates);
    let _ = grid.sync(
        &mut ctx,
        CardGridSyncParams {
            input_rows: rows,
            visible_item_count: item_count,
            scroll_px,
            fallback_stage_size: LogicalSize::new(px(640.0), px(360.0)),
            force_layout_rebuild: false,
        },
        CardGridSyncCallbacks {
            mount_header: |c: &mut UiContext<'_>, parent: NodeId, width: f32| {
                let root = c.mount_box(
                    parent,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(width), px(26.0)),
                    VisualStyle::default(),
                );
                c.set_focusable(root, FocusPolicy::TabStop);
                TestHdrSlot {
                    root,
                    deactivations: 0,
                }
            },
            mount_card: |c: &mut UiContext<'_>, parent: NodeId, w_px: f32, h_px: f32| {
                let root = c.mount_box(
                    parent,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(w_px), px(h_px)),
                    VisualStyle::default(),
                );
                c.set_focusable(root, FocusPolicy::TabStop);
                c.set_a11y(root, accesskit::Role::Button, "Card", None);
                let handle = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(4.0), px(4.0))
                        .size(px(16.0), px(16.0)),
                    VisualStyle::default(),
                );
                let pin_btn = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(28.0), px(4.0))
                        .size(px(16.0), px(16.0)),
                    VisualStyle::default(),
                );
                c.set_focusable(pin_btn, FocusPolicy::TabStop);
                TestCardSlot {
                    root,
                    handle,
                    pin_btn,
                    width_updates: Rc::clone(&wu),
                    deactivations: 0,
                }
            },
            bind_header: |_win: &mut Window,
                          _theme: &Theme,
                          _hk: &u8,
                          _slot: &mut TestHdrSlot,
                          _reused: bool| {},
            bind_card: |_win: &mut Window,
                        _theme: &Theme,
                        _meta: crate::controls::card_grid::CardGridSyncMeta<u32>,
                        _slot: &mut TestCardSlot| true,
        },
    );
}

#[test]
fn card_grid_steady_scroll_zero_layout_zero_tabstop_leak_and_a11y_translate() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let theme = Theme::dark();
    let (wid, _body, mut grid, _de, _clicks, scroll_y, _rh, wu) =
        mount_test_grid(&mut app, (640.0, 320.0), 0.0);
    let rows = build_rows(36);
    app.window_mut(wid).expect("w").activate_a11y();
    let _ = app.step_window(wid, 16.0).expect("init");
    sync_grid(&mut app, wid, &theme, &mut grid, &rows, 36, 0.0, &wu);
    let _ = app.step_window(wid, 16.0).expect("first sync");
    assert!(grid.mounted_card_slots() > 0 && grid.mounted_card_slots() < 36);
    assert!(grid.total_content_height() > grid.viewport_height());
    assert!(grid.max_scroll_px() > 0.0);
    assert!(grid.cols() >= 2);
    assert!(grid.card_width() > 80.0);

    let a11y_upd = app
        .window_mut(wid)
        .expect("w")
        .build_a11y_update()
        .expect("a11y update");
    assert!(
        a11y_upd
            .nodes
            .iter()
            .any(|(_, n)| n.transform().is_some_and(|t| t.as_coeffs()[4] > 50.0)),
        "expected non-zero AccessKit translate on cards"
    );

    let first_pin = {
        let mut pin = None;
        grid.for_each_active_card_slot(|_, c, k| {
            if k == 0 {
                pin = Some(c.pin_btn);
            }
        });
        pin.expect("card 0 pin")
    };
    app.window_mut(wid).expect("w").focus_node(first_pin, true);
    assert_eq!(app.window(wid).expect("w").focused_node(), Some(first_pin));

    for step in 1..=6 {
        let y = (step as f32) * 140.0;
        sync_grid(&mut app, wid, &theme, &mut grid, &rows, 36, y, &wu);
        let _ = app.step_window(wid, 16.0).expect("warmup");
    }
    sync_grid(&mut app, wid, &theme, &mut grid, &rows, 36, 0.0, &wu);
    let _ = app.step_window(wid, 16.0).expect("back top");

    let base_nodes = app.window(wid).expect("w").live_node_count();
    let base_slots = grid.mounted_card_slots();
    for step in 1..=6 {
        let y = (step as f32) * 90.0;
        sync_grid(&mut app, wid, &theme, &mut grid, &rows, 36, y, &wu);
        let out = app.step_window(wid, 16.0).expect("scroll step");
        assert!(
            !out.did_layout,
            "steady scroll step {step} triggered layout"
        );
        assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);
        assert_eq!(grid.mounted_card_slots(), base_slots);
    }

    sync_grid(&mut app, wid, &theme, &mut grid, &rows, 36, 900.0, &wu);
    let _ = app.step_window(wid, 16.0).expect("far scroll");
    assert_ne!(app.window(wid).expect("w").focused_node(), Some(first_pin));

    let vp_rect = app
        .window(wid)
        .expect("w")
        .node_screen_rect(grid.viewport());
    let wheel_pos = LogicalPoint::new(px(vp_rect.origin.x.0 + 40.0), px(vp_rect.origin.y.0 + 40.0));
    app.inject_input(
        wid,
        InputKind::Scroll {
            position: wheel_pos,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-120.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("wheel");
    assert!(scroll_y.get() < 900.0);

    app.inject_input(
        wid,
        InputKind::Scroll {
            position: wheel_pos,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(40.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    let _ = app.step_window(wid, 16.0).expect("shift wheel ignored");
}

#[test]
fn card_grid_drag_handle_body_click_escape_cancel_and_resize() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let theme = Theme::dark();
    let (wid, _body, mut grid, drag_events, clicks, _sc, resize_hits, wu) =
        mount_test_grid(&mut app, (800.0, 600.0), 0.0);
    let rows = build_rows(16);
    let _ = app.step_window(wid, 16.0).expect("init");
    sync_grid(&mut app, wid, &theme, &mut grid, &rows, 16, 0.0, &wu);
    let _ = app.step_window(wid, 16.0).expect("sync");

    let vp_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(grid.viewport());
    let r0 = grid.item_rect(0).expect("item 0");
    let r1 = grid.item_rect(1).expect("item 1");
    let c0 = LogicalPoint::new(
        px(vp_r.origin.x.0 + r0.origin.x.0 + r0.size.width.0 * 0.5),
        px(vp_r.origin.y.0 + r0.origin.y.0 + r0.size.height.0 * 0.5),
    );
    let c1 = LogicalPoint::new(
        px(vp_r.origin.x.0 + r1.origin.x.0 + r1.size.width.0 * 0.5),
        px(vp_r.origin.y.0 + r1.origin.y.0 + r1.size.height.0 * 0.5),
    );

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: c0,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(c0.x.0 + 1.0), px(c0.y.0 + 1.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("click");
    assert_eq!(clicks.borrow().as_slice(), &[0]);

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: c0,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: c1,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("drag start");
    assert!(grid.is_dragging());
    let tgt = grid.target_vis_pos_from_point(app.window(wid).expect("w"), 0..8, 0.0, c1);
    assert_eq!(tgt, Some(1));
    assert_eq!(
        grid.target_vis_pos_from_point(app.window(wid).expect("w"), 0..0, 0.0, c1),
        None
    );

    {
        let w = app.window_mut(wid).expect("w");
        grid.sync_drag_indicator(
            w,
            Some(CardGridDragIndicator {
                source: 0,
                band_range: 0..8,
                source_vis_pos: 0,
                target_vis_pos: 1,
                scroll_px: 0.0,
            }),
        );
    }
    let _ = app.step_window(wid, 16.0).expect("indicator");
    assert_eq!(
        app.window(wid)
            .expect("w")
            .node_motion(grid.drag_indicator_node())
            .opacity,
        Some(1.0)
    );

    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: c1,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("commit");
    assert!(!grid.is_dragging());
    assert!(
        drag_events
            .borrow()
            .iter()
            .any(|e| matches!(e, CardGridDragEvent::Committed { source: 0, .. }))
    );

    let handle_pt = LogicalPoint::new(
        px(vp_r.origin.x.0 + r0.origin.x.0 + 10.0),
        px(vp_r.origin.y.0 + r0.origin.y.0 + 10.0),
    );
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: handle_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("handle drag");
    assert!(grid.is_dragging());
    app.inject_input(
        wid,
        InputKind::Key {
            code: KeyCode::Escape,
            state: KeyState::Down,
            repeat: false,
            text: None,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("esc cancel");
    assert!(!grid.is_dragging());
    assert!(
        drag_events
            .borrow()
            .iter()
            .any(|e| matches!(e, CardGridDragEvent::Cancelled { source: 0 }))
    );

    app.resize_window(
        wid,
        LogicalSize::new(px(460.0), px(400.0)),
        ScaleFactor::ONE,
    );
    let _ = app.step_window(wid, 16.0).expect("shrink");
    assert!(resize_hits.get() >= 1);
    assert!(wu.get() >= 1);
    assert!(!grid.is_stale_window_resize(LogicalSize::new(px(460.0), px(400.0))));

    app.resize_window(
        wid,
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
    );
    let _ = app.step_window(wid, 16.0).expect("maximize");
    let vis_cards = dump_dom_nodes(app.window(wid).expect("w"))
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Button))
        .count();
    assert!(vis_cards > 0);

    {
        let w = app.window_mut(wid).expect("w");
        grid.sync_theme(w, &theme);
        grid.for_each_header_slot_mut(|_, _| {});
        grid.for_each_card_slot_mut(|_, _, _, _| {});
        grid.set_visible(w, false);
        grid.set_visible(w, false);
        grid.set_visible(w, true);
        grid.set_visible_paint_only(w, false);
        grid.set_visible_paint_only(w, false);
        grid.set_visible_paint_only(w, true);
        let _ = (grid.root(), grid.rows_layer(), grid.scroll_y());
    }
    sync_grid(&mut app, wid, &theme, &mut grid, &[], 0, 0.0, &wu);
    let _ = app.step_window(wid, 16.0).expect("empty sync");
}
