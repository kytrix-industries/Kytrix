use std::{path::Path, sync::Arc, time::Duration};

use kytrix_model::{
    domains::{MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote},
    memory::InMemoryKytrixHub,
};
use smol_str::SmolStr;
use ui::{
    canvas::CanvasLayer,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
};
use widget::headless::harness::WidgetHarness;
use widget_market_indices::{
    clock::ManualMarketIndicesClock,
    config::{HeatmapSizing, MarketIndicesConfig, MarketIndicesView},
    view::{
        compare::MOVER_ROW_H_PX,
        table::{TableColumn, TableViewDom, TableWidthTier},
    },
};

use crate::fixtures::{
    DEFAULT_NOW_MS, assert_no_overlap, build_custom_calendar_state, entitled_session,
    find_visible_node_by_a11y_in, is_descendant, large_catalog, make_harness, make_intraday,
    make_quote, sample_catalog, seed_sample_quotes, selection_from_catalog, snapped_height,
    switch_view, ts, wait_catalog_ready, wait_quote_ready, widget_ref,
};

fn build_64_harness(
    view: MarketIndicesView,
    size: (f32, f32),
) -> (
    WidgetHarness,
    widget::persistence::PaneId,
    Arc<InMemoryKytrixHub>,
    Arc<ManualMarketIndicesClock>,
) {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(256)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(64);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let pct = match i {
            0 => 6.0,
            1 => -6.0,
            _ => {
                if i % 2 == 0 {
                    1.2
                } else {
                    -1.2
                }
            }
        };
        let last = base * (1.0 + pct * 0.01);
        hub.publish_market_index_quote(make_quote(&d.code, last, base, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 40 * 120_000,
            40,
            pct,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 64),
        pinned: vec![
            SmolStr::new_static("IDX0000"),
            SmolStr::new_static("IDX0001"),
        ],
        compare_topics: vec![
            SmolStr::new_static("IDX0000"),
            SmolStr::new_static("IDX0002"),
            SmolStr::new_static("IDX0004"),
        ],
        view,
        group_by_category: true,
        heatmap_sizing: HeatmapSizing::Equal,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        cfg,
        size,
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX0000");
    (h, pane_id, hub, clock)
}

fn build_256_harness(
    view: MarketIndicesView,
) -> (
    WidgetHarness,
    widget::persistence::PaneId,
    Arc<InMemoryKytrixHub>,
    Arc<ManualMarketIndicesClock>,
) {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(256)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(256);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let pct = match i {
            0 => 8.0,
            1 => -8.0,
            _ => {
                if i % 2 == 0 {
                    1.0
                } else {
                    -1.0
                }
            }
        };
        let last = base * (1.0 + pct * 0.01);
        hub.publish_market_index_quote(make_quote(&d.code, last, base, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 30 * 120_000,
            30,
            pct,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 256),
        pinned: vec![
            SmolStr::new_static("IDX0000"),
            SmolStr::new_static("IDX0001"),
        ],
        view,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        cfg,
        (1100.0, 720.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX0000");
    (h, pane_id, hub, clock)
}

fn push_small_tick(hub: &InMemoryKytrixHub, code: &str, base: f64, seq: i64) {
    let pct = 1.1 + ((seq % 5) as f64) * 0.02;
    let last = base * (1.0 + pct * 0.01);
    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new(code),
        last_price: crate::fixtures::fin(last),
        open_price: crate::fixtures::fin(base),
        high_price: crate::fixtures::fin(last + 5.0),
        low_price: crate::fixtures::fin(base - 5.0),
        prev_close_price: crate::fixtures::fin(base),
        change_pct: crate::fixtures::fin(pct),
        is_trading: true,
        timestamp_ms: crate::fixtures::ts(DEFAULT_NOW_MS + seq * 16),
    });
}

fn assert_idle_60_frames(h: &mut WidgetHarness, pane_id: &widget::persistence::PaneId) {
    h.pump_until_idle(80);
    let base_nodes = h.dom_nodes().len();
    for i in 0..60 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "frame {i}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    assert!(!widget_ref(h, pane_id).is_countdown_active());
}

#[test]
fn inv_01_grid_idle_60_frames_zero_wakeup_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    assert_idle_60_frames(&mut h, &pane_id);
}

#[test]
fn inv_02_table_idle_60_frames_zero_wakeup_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    assert_idle_60_frames(&mut h, &pane_id);
}

#[test]
fn inv_03_heatmap_idle_60_frames_zero_wakeup_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Heatmap, (1100.0, 720.0));
    assert_idle_60_frames(&mut h, &pane_id);
}

#[test]
fn inv_04_compare_idle_60_frames_zero_wakeup_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Compare, (1100.0, 720.0));
    assert_idle_60_frames(&mut h, &pane_id);
}

#[test]
fn inv_05_idle_countdown_stopped_across_all_4_views() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    for view in [
        MarketIndicesView::Grid,
        MarketIndicesView::Table,
        MarketIndicesView::Heatmap,
        MarketIndicesView::Compare,
    ] {
        switch_view(&mut h, &pane_id, view);
        assert!(!widget_ref(&h, &pane_id).is_countdown_active());
    }
}

#[test]
fn inv_06_draw_calls_bounded_across_all_views() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    for view in [
        MarketIndicesView::Grid,
        MarketIndicesView::Table,
        MarketIndicesView::Heatmap,
        MarketIndicesView::Compare,
    ] {
        switch_view(&mut h, &pane_id, view);
        let draw_calls = h.window().last_render_stats().draw_calls;
        assert!(
            draw_calls > 0 && draw_calls <= 64,
            "view {view:?} draw_calls={draw_calls}"
        );
    }
}

#[test]
fn inv_07_live_quote_tick_grid_zero_layout_zero_churn() {
    let (mut h, _, hub, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for seq in 1..=10 {
        push_small_tick(&hub, "IDX0002", 1020.0, seq);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_08_live_quote_tick_table_zero_layout_zero_churn() {
    let (mut h, _, hub, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for seq in 1..=10 {
        push_small_tick(&hub, "IDX0002", 1020.0, seq);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_09_live_quote_tick_heatmap_zero_layout_zero_churn() {
    let (mut h, _, hub, _) = build_64_harness(MarketIndicesView::Heatmap, (1100.0, 720.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for seq in 1..=10 {
        push_small_tick(&hub, "IDX0002", 1020.0, seq);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_10_live_quote_tick_compare_zero_layout_zero_churn() {
    let (mut h, _, hub, _) = build_64_harness(MarketIndicesView::Compare, (1100.0, 720.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for seq in 1..=10 {
        push_small_tick(&hub, "IDX0002", 1020.0, seq);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_11_live_quote_tick_inspector_zero_layout_zero_churn() {
    let (mut h, pane_id, hub, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let card_r = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(2)
        .expect("card 2");
    h.click(
        vp_r.origin.x.value() + card_r.origin.x.value() + card_r.size.width.value() * 0.5,
        vp_r.origin.y.value() + card_r.origin.y.value() + card_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(60);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());

    let base_nodes = h.dom_nodes().len();
    for seq in 1..=10 {
        push_small_tick(&hub, "IDX0002", 1020.0, seq);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_12_live_quote_batch_coalesces_zero_node_churn() {
    let (mut h, _, hub, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for seq in 1..=12 {
        for idx in [2usize, 4, 6, 8, 10] {
            let code = format!("IDX{idx:04}");
            push_small_tick(&hub, &code, 1000.0 + idx as f64 * 10.0, seq);
        }
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_13_table_scroll_zero_node_churn() {
    let (mut h, pane_id, _, _) = build_256_harness(MarketIndicesView::Table);
    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let cx = slot_r.origin.x.value() + slot_r.size.width.value() * 0.5;
    let cy = slot_r.origin.y.value() + slot_r.size.height.value() * 0.5;
    h.wheel_px(cx, cy, 0.0, 120.0, Modifiers::empty());
    h.pump_until_idle(80);
    let base_nodes = h.dom_nodes().len();
    let base_slots = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .mounted_row_slots();

    for i in 0..12 {
        let dy = if i < 6 { 160.0 } else { -160.0 };
        h.wheel_px(cx, cy, 0.0, dy, Modifiers::empty());
        assert_eq!(h.dom_nodes().len(), base_nodes);
        assert_eq!(
            widget_ref(&h, &pane_id)
                .root_view()
                .table()
                .mounted_row_slots(),
            base_slots
        );
    }
}

#[test]
fn inv_14_table_scroll_zero_sparkline_resamples() {
    let (mut h, pane_id, _, _) = build_256_harness(MarketIndicesView::Table);
    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let cx = slot_r.origin.x.value() + slot_r.size.width.value() * 0.5;
    let cy = slot_r.origin.y.value() + slot_r.size.height.value() * 0.5;

    for i in 0..10 {
        h.wheel_px(cx, cy, 0.0, 200.0, Modifiers::empty());
        let _ = i;
    }
    for _ in 0..10 {
        h.wheel_px(cx, cy, 0.0, -200.0, Modifiers::empty());
    }
    h.pump_until_idle(80);

    let updates_before = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .sparkline_updates_total();
    for i in 0..8 {
        let dy = if i < 4 { 6.0 } else { -6.0 };
        h.wheel_px(cx, cy, 0.0, dy, Modifiers::empty());
    }
    assert_eq!(
        widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .sparkline_updates_total(),
        updates_before
    );
    let base_nodes = h.dom_nodes().len();
    for i in 0..8 {
        let dy = if i < 4 { 140.0 } else { -140.0 };
        h.wheel_px(cx, cy, 0.0, dy, Modifiers::empty());
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    let updates_after = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .sparkline_updates_total();
    assert!(
        updates_after - updates_before <= 48,
        "excessive table sparkline rebuilds on scroll: {}",
        updates_after - updates_before
    );
}

#[test]
fn inv_15_grid_scroll_zero_node_churn() {
    let (mut h, pane_id, _, _) = build_256_harness(MarketIndicesView::Grid);
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let cx = vp_r.origin.x.value() + vp_r.size.width.value() * 0.5;
    let cy = vp_r.origin.y.value() + vp_r.size.height.value() * 0.5;
    for _ in 0..8 {
        h.wheel_px(cx, cy, 0.0, 200.0, Modifiers::empty());
    }
    for _ in 0..8 {
        h.wheel_px(cx, cy, 0.0, -200.0, Modifiers::empty());
    }
    h.pump_until_idle(80);
    let base_nodes = h.dom_nodes().len();
    let base_slots = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .mounted_card_slots();

    for i in 0..12 {
        let dy = if i < 6 { 180.0 } else { -180.0 };
        h.headless.inject_input(
            h.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(cx), px(cy)),
                delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ui::event::ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "inv_15 steady grid scroll step {i} expected zero layout, got {out:?}"
        );
        assert_eq!(h.dom_nodes().len(), base_nodes);
        assert_eq!(
            widget_ref(&h, &pane_id)
                .root_view()
                .grid()
                .mounted_card_slots(),
            base_slots
        );
    }
}

#[test]
fn inv_16_grid_scroll_zero_sparkline_resamples() {
    let (mut h, pane_id, _, _) = build_256_harness(MarketIndicesView::Grid);
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let cx = vp_r.origin.x.value() + vp_r.size.width.value() * 0.5;
    let cy = vp_r.origin.y.value() + vp_r.size.height.value() * 0.5;

    for _ in 0..8 {
        h.wheel_px(cx, cy, 0.0, 200.0, Modifiers::empty());
    }
    for _ in 0..8 {
        h.wheel_px(cx, cy, 0.0, -200.0, Modifiers::empty());
    }
    h.pump_until_idle(80);

    let updates_before = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .sparkline_updates_total();
    for i in 0..8 {
        let dy = if i < 4 { 8.0 } else { -8.0 };
        h.wheel_px(cx, cy, 0.0, dy, Modifiers::empty());
    }
    assert_eq!(
        widget_ref(&h, &pane_id)
            .root_view()
            .grid()
            .sparkline_updates_total(),
        updates_before
    );
    let base_nodes = h.dom_nodes().len();
    for i in 0..8 {
        let dy = if i < 4 { 120.0 } else { -120.0 };
        h.wheel_px(cx, cy, 0.0, dy, Modifiers::empty());
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    let updates_after = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .sparkline_updates_total();
    assert!(
        updates_after - updates_before <= 48,
        "excessive grid sparkline rebuilds on scroll: {}",
        updates_after - updates_before
    );
}

#[test]
fn inv_17_table_drag_move_motion_only_zero_layout() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let row_y =
        slot_r.origin.y.value() + TableViewDom::CAT_HEADER_H_PX + TableViewDom::ROW_H_PX * 0.5;
    h.hover(slot_r.origin.x.value() + 140.0, row_y);
    h.pump_until_idle(40);
    let handle_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .hover_drag_handle_node(),
    );
    let start = LogicalPoint::new(
        px(handle_r.origin.x.value() + handle_r.size.width.value() * 0.5),
        px(row_y),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(start.x, px(row_y + TableViewDom::ROW_H_PX)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = h.pump_frame(16.6);

    for step in 0..8 {
        let pos = LogicalPoint::new(
            start.x,
            px(row_y + TableViewDom::ROW_H_PX + (step % 2) as f32 * 4.0),
        );
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert!(out.motion_only_update || out.idle);
    }
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
}

#[test]
fn inv_18_table_drag_move_zero_node_churn_zero_batch_rebuilds() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let row_y =
        slot_r.origin.y.value() + TableViewDom::CAT_HEADER_H_PX + TableViewDom::ROW_H_PX * 0.5;
    h.hover(slot_r.origin.x.value() + 140.0, row_y);
    h.pump_until_idle(40);
    let handle_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .hover_drag_handle_node(),
    );
    let start = LogicalPoint::new(
        px(handle_r.origin.x.value() + handle_r.size.width.value() * 0.5),
        px(row_y),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(start.x, px(row_y + TableViewDom::ROW_H_PX)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);

    let base_nodes = h.dom_nodes().len();
    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    for step in 0..8 {
        let pos = LogicalPoint::new(
            start.x,
            px(row_y + TableViewDom::ROW_H_PX + (step % 2) as f32 * 4.0),
        );
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    assert_eq!(h.headless.batch_rebuilds(h.win), rebuilds_before);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
}

#[test]
fn inv_19_grid_drag_move_motion_only_zero_layout() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let r0 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("r0");
    let sx = vp_r.origin.x.value() + r0.origin.x.value() + r0.size.width.value() * 0.5;
    let sy = vp_r.origin.y.value() + r0.origin.y.value() + r0.size.height.value() * 0.5;

    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sx), px(sy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sx + 16.0), px(sy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);

    for step in 0..8 {
        let pos = LogicalPoint::new(px(sx + 180.0 + (step % 2) as f32 * 4.0), px(sy));
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert!(out.motion_only_update || out.idle);
    }
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
}

#[test]
fn inv_20_grid_drag_move_zero_node_churn_zero_batch_rebuilds() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let r0 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("r0");
    let sx = vp_r.origin.x.value() + r0.origin.x.value() + r0.size.width.value() * 0.5;
    let sy = vp_r.origin.y.value() + r0.origin.y.value() + r0.size.height.value() * 0.5;

    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sx), px(sy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sx + 16.0), px(sy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);

    let base_nodes = h.dom_nodes().len();
    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    for step in 0..8 {
        let pos = LogicalPoint::new(px(sx + 180.0 + (step % 2) as f32 * 4.0), px(sy));
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    assert_eq!(h.headless.batch_rebuilds(h.win), rebuilds_before);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
}

#[test]
fn inv_21_compare_crosshair_sweep_zero_base_rebuild() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Compare, (1100.0, 720.0));
    let plot_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .compare()
            .plot_box_node(),
    );
    let builds_before = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .base_build_count();

    for step in 0..16 {
        let frac = (step as f32 + 0.5) / 16.0;
        h.hover(
            plot_r.origin.x.value() + plot_r.size.width.value() * frac,
            plot_r.origin.y.value() + plot_r.size.height.value() * 0.5,
        );
    }
    let builds_after = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .base_build_count();
    assert_eq!(builds_after, builds_before);
}

#[test]
fn inv_22_compare_crosshair_sweep_zero_layout_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Compare, (1100.0, 720.0));
    let plot_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .compare()
            .plot_box_node(),
    );
    h.hover(
        plot_r.origin.x.value() + 20.0,
        plot_r.origin.y.value() + plot_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    let base_nodes = h.dom_nodes().len();

    for step in 1..=16 {
        let frac = (step as f32 + 0.5) / 17.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(plot_r.origin.x.value() + plot_r.size.width.value() * frac),
                    px(plot_r.origin.y.value() + plot_r.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_23_inspector_crosshair_sweep_zero_base_rebuild() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let r0 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("r0");
    h.click(
        vp_r.origin.x.value() + r0.origin.x.value() + r0.size.width.value() * 0.5,
        vp_r.origin.y.value() + r0.origin.y.value() + r0.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);

    let (plot_r, builds_before) = {
        let body = widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .active_body()
            .expect("body");
        (h.rect_of(body.plot_box_node()), body.base_build_count())
    };
    for step in 0..16 {
        let frac = (step as f32 + 0.5) / 16.0;
        h.hover(
            plot_r.origin.x.value() + plot_r.size.width.value() * frac,
            plot_r.origin.y.value() + plot_r.size.height.value() * 0.5,
        );
    }
    let builds_after = widget_ref(&h, &pane_id)
        .root_view()
        .inspector()
        .active_body()
        .expect("body")
        .base_build_count();
    assert_eq!(builds_after, builds_before);
}

#[test]
fn inv_24_inspector_crosshair_sweep_zero_layout_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let r0 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("r0");
    h.click(
        vp_r.origin.x.value() + r0.origin.x.value() + r0.size.width.value() * 0.5,
        vp_r.origin.y.value() + r0.origin.y.value() + r0.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);

    let plot_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .active_body()
            .expect("body")
            .plot_box_node(),
    );
    h.hover(
        plot_r.origin.x.value() + 10.0,
        plot_r.origin.y.value() + plot_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    let base_nodes = h.dom_nodes().len();

    for step in 1..=16 {
        let frac = (step as f32 + 0.5) / 17.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(plot_r.origin.x.value() + plot_r.size.width.value() * frac),
                    px(plot_r.origin.y.value() + plot_r.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_25_grouped_heatmap_hover_zero_layout() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Heatmap, (1100.0, 720.0));
    let stage_r = h.rect_of(widget_ref(&h, &pane_id).root_view().heatmap().stage_inner());
    for step in 1..=10 {
        let frac_x = 0.15 + (step % 4) as f32 * 0.2;
        let frac_y = 0.25 + (step % 3) as f32 * 0.25;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(stage_r.origin.x.value() + stage_r.size.width.value() * frac_x),
                    px(stage_r.origin.y.value() + stage_r.size.height.value() * frac_y),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
    }
}

#[test]
fn inv_26_grouped_heatmap_hover_zero_node_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Heatmap, (1100.0, 720.0));
    let stage_r = h.rect_of(widget_ref(&h, &pane_id).root_view().heatmap().stage_inner());
    let base_nodes = h.dom_nodes().len();
    for step in 1..=10 {
        let frac_x = 0.15 + (step % 4) as f32 * 0.2;
        let frac_y = 0.25 + (step % 3) as f32 * 0.25;
        h.hover(
            stage_r.origin.x.value() + stage_r.size.width.value() * frac_x,
            stage_r.origin.y.value() + stage_r.size.height.value() * frac_y,
        );
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_27_grouped_heatmap_hover_zero_treemap_relayout() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Heatmap, (1100.0, 720.0));
    let tile_count = widget_ref(&h, &pane_id)
        .root_view()
        .heatmap()
        .treemap_pool()
        .fitted()
        .len();
    assert_eq!(tile_count, 64);
    let first_tile_rect = widget_ref(&h, &pane_id)
        .root_view()
        .heatmap()
        .treemap_pool()
        .fitted()[0]
        .rect;
    let stage_r = h.rect_of(widget_ref(&h, &pane_id).root_view().heatmap().stage_inner());
    for step in 1..=8 {
        let frac_x = 0.2 + (step % 3) as f32 * 0.25;
        h.hover(
            stage_r.origin.x.value() + stage_r.size.width.value() * frac_x,
            stage_r.origin.y.value() + stage_r.size.height.value() * 0.4,
        );
        let cur_rect = widget_ref(&h, &pane_id)
            .root_view()
            .heatmap()
            .treemap_pool()
            .fitted()[0]
            .rect;
        assert_eq!(cur_rect, first_tile_rect);
    }
}

#[test]
fn inv_28_grouped_heatmap_hover_exit_clean_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Heatmap, (1100.0, 720.0));
    let base_nodes = h.dom_nodes().len();
    let stage_r = h.rect_of(widget_ref(&h, &pane_id).root_view().heatmap().stage_inner());
    h.hover(
        stage_r.origin.x.value() + stage_r.size.width.value() * 0.3,
        stage_r.origin.y.value() + stage_r.size.height.value() * 0.3,
    );
    h.pump_frames(15, 16.6);
    h.hover(2.0, 2.0);
    h.pump_until_idle(60);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
    assert_eq!(h.dom_nodes().len(), base_nodes);
}

#[test]
fn inv_29_inspector_1hz_countdown_zero_layout_zero_cal_reeval() {
    let (mut h, pane_id, _, clock) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let r0 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("r0");
    h.click(
        vp_r.origin.x.value() + r0.origin.x.value() + r0.size.width.value() * 0.5,
        vp_r.origin.y.value() + r0.origin.y.value() + r0.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_countdown_active());
    h.pump_until_idle(40);

    let cal_gen_before = widget_ref(&h, &pane_id)
        .engine()
        .calendar_cache()
        .generation();
    let base_nodes = h.dom_nodes().len();
    clock.advance_ms(1_000);
    std::thread::sleep(Duration::from_millis(1_050));
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .engine()
            .calendar_cache()
            .generation(),
        cal_gen_before
    );
}

#[test]
fn inv_30_hover_card_1hz_countdown_zero_layout_zero_cal_reeval() {
    let (mut h, pane_id, _, clock) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    h.hover(
        slot_r.origin.x.value() + 160.0,
        slot_r.origin.y.value() + 36.0,
    );
    h.pump_frames(15, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
    assert!(widget_ref(&h, &pane_id).is_countdown_active());
    h.pump_until_idle(40);

    let cal_gen_before = widget_ref(&h, &pane_id)
        .engine()
        .calendar_cache()
        .generation();
    let base_nodes = h.dom_nodes().len();
    clock.advance_ms(1_000);
    std::thread::sleep(Duration::from_millis(1_050));
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .engine()
            .calendar_cache()
            .generation(),
        cal_gen_before
    );
}

#[test]
fn inv_31_countdown_timer_stops_immediately_on_close() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let r0 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("r0");
    h.click(
        vp_r.origin.x.value() + r0.origin.x.value() + r0.size.width.value() * 0.5,
        vp_r.origin.y.value() + r0.origin.y.value() + r0.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_countdown_active());

    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).is_countdown_active());
}

#[test]
fn inv_32_split_picker_4096_lifecycle_zero_leaked_nodes() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(16)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(4096);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 720.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    h.pump_until_idle(60);

    let baseline_nodes = h.dom_nodes().len();
    let choose_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .choose_btn_node();
    h.click_node(choose_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_selector_open());

    h.type_text("IDX05");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::PageDown, Modifiers::empty());
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    assert!(!widget_ref(&h, &pane_id).is_selector_open());
    assert_eq!(h.dom_nodes().len(), baseline_nodes);
}

#[test]
fn inv_33_grid_tick_flash_motion_only_zero_batch_rebuilds() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 6),
        view: MarketIndicesView::Grid,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        cfg,
        (1100.0, 720.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    hub.publish_market_index_quote(make_quote(
        "SPX",
        5580.0,
        5500.0,
        true,
        DEFAULT_NOW_MS + 100,
    ));
    std::thread::sleep(Duration::from_millis(2));
    let _ = h.pump_frame(16.6);
    let _ = h.pump_frame(16.6);

    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    let mut anim_frames = 0u64;
    for _ in 0..6 {
        let out = h.pump_frame(16.6);
        if !out.idle {
            assert!(out.motion_only_update && !out.did_layout && !out.did_paint);
            anim_frames += 1;
        }
    }
    assert!(anim_frames > 0);
    assert_eq!(h.headless.batch_rebuilds(h.win), rebuilds_before);
}

#[test]
fn inv_34_table_tick_flash_motion_only_zero_batch_rebuilds() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 6),
        view: MarketIndicesView::Table,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        cfg,
        (1100.0, 720.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    hub.publish_market_index_quote(make_quote(
        "SPX",
        5590.0,
        5500.0,
        true,
        DEFAULT_NOW_MS + 100,
    ));
    std::thread::sleep(Duration::from_millis(2));
    let _ = h.pump_frame(16.6);
    let _ = h.pump_frame(16.6);

    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    let mut anim_frames = 0u64;
    for _ in 0..6 {
        let out = h.pump_frame(16.6);
        if !out.idle {
            assert!(out.motion_only_update && !out.did_layout && !out.did_paint);
            anim_frames += 1;
        }
    }
    assert!(anim_frames > 0);
    assert_eq!(h.headless.batch_rebuilds(h.win), rebuilds_before);
}

#[test]
fn inv_35_grid_resize_sweep_zero_node_churn_zero_overlap() {
    let (mut h, _, _, _) = build_64_harness(MarketIndicesView::Grid, (1920.0, 1080.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for &(w, ht) in &[
        (1280.0, 800.0),
        (920.0, 640.0),
        (640.0, 480.0),
        (420.0, 480.0),
        (640.0, 480.0),
        (920.0, 640.0),
        (1280.0, 800.0),
        (1920.0, 1080.0),
    ] {
        h.resize(w, ht);
        h.pump_until_idle(40);
        assert_eq!(h.dom_nodes().len(), base_nodes, "churn at {w}x{ht}");
        assert_no_overlap(&h);
    }
}

#[test]
fn inv_36_inspector_live_quote_tick_preserves_hover_zero_base_rebuild() {
    let (mut h, pane_id, hub, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 720.0));
    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let card_r = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(2)
        .expect("card 2");
    h.click(
        vp_r.origin.x.value() + card_r.origin.x.value() + card_r.size.width.value() * 0.5,
        vp_r.origin.y.value() + card_r.origin.y.value() + card_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(60);

    let (plot_r, overlay_node, builds_0) = {
        let body = widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .active_body()
            .expect("body");
        (
            h.rect_of(body.plot_box_node()),
            body.overlay_chart_node(),
            body.base_build_count(),
        )
    };
    h.hover(
        plot_r.origin.x.value() + plot_r.size.width.value() * 0.5,
        plot_r.origin.y.value() + plot_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        h.window()
            .canvas_content(overlay_node)
            .is_some_and(|c| !c.layers.is_empty())
    );

    let inspected_code = widget_ref(&h, &pane_id)
        .inspected_topic()
        .and_then(|t| widget_ref(&h, &pane_id).engine().topic(t))
        .expect("inspected topic")
        .code
        .clone();
    let other_code = if inspected_code == "IDX0002" {
        "IDX0004"
    } else {
        "IDX0002"
    };

    let base_nodes = h.dom_nodes().len();
    let inspected_quote = widget_ref(&h, &pane_id)
        .engine()
        .topic_by_code(&inspected_code)
        .and_then(|t| t.quote)
        .expect("inspected quote");
    for seq in 1..=10_i64 {
        push_small_tick(&hub, other_code, 1020.0, seq);
        hub.publish_market_index_quote(MarketIndexQuote {
            code: inspected_code.clone(),
            last_price: crate::fixtures::fin(inspected_quote.last_price),
            open_price: crate::fixtures::fin(inspected_quote.open_price),
            high_price: crate::fixtures::fin(inspected_quote.high_price),
            low_price: crate::fixtures::fin(inspected_quote.low_price),
            prev_close_price: crate::fixtures::fin(inspected_quote.prev_close_price),
            change_pct: crate::fixtures::fin(inspected_quote.change_pct),
            is_trading: true,
            timestamp_ms: ts(DEFAULT_NOW_MS + seq * 1_000),
        });
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        let body = widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .active_body()
            .expect("body");
        assert_eq!(body.base_build_count(), builds_0);
        assert!(
            h.window()
                .canvas_content(overlay_node)
                .is_some_and(|c| !c.layers.is_empty())
        );
    }

    for step in 1..=6_i64 {
        let ts_ms = DEFAULT_NOW_MS + 60_000 * step;
        let price = inspected_quote.last_price + step as f64 * 2.0;
        hub.publish_market_index_quote(make_quote(
            &inspected_code,
            price,
            inspected_quote.prev_close_price,
            true,
            ts_ms,
        ));
        hub.publish_market_index_intraday(MarketIndexIntradaySeries {
            code: inspected_code.clone(),
            prev_close_price: crate::fixtures::fin(inspected_quote.prev_close_price),
            is_previous_session: false,
            points: {
                let mut pts = make_intraday(
                    &inspected_code,
                    inspected_quote.prev_close_price,
                    DEFAULT_NOW_MS - 40 * 120_000,
                    40,
                    ((price - inspected_quote.prev_close_price) / inspected_quote.prev_close_price)
                        * 100.0,
                    false,
                )
                .points;
                pts.push(MarketIndexIntradayPoint {
                    timestamp_ms: ts(ts_ms),
                    price: crate::fixtures::fin(price),
                });
                pts
            },
        });
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frames(3, 16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        assert!(
            h.window()
                .canvas_content(overlay_node)
                .is_some_and(|c| !c.layers.is_empty())
        );
    }
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .active_body()
            .expect("body")
            .base_build_count()
            > builds_0
    );
}

#[test]
fn inv_37_table_125pct_dpi_scroll_zero_layout_drift() {
    let (mut h, pane_id, _, _) = build_256_harness(MarketIndicesView::Table);
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1100.0), px(720.0)),
        ScaleFactor::new(1.25),
    );
    h.pump_until_idle(60);

    let slot = widget_ref(&h, &pane_id).root_view().table().table_slot();
    let slot_r = h.rect_of(slot);
    let cx = slot_r.origin.x.value() + slot_r.size.width.value() * 0.5;
    let cy = slot_r.origin.y.value() + slot_r.size.height.value() * 0.5;
    for _ in 0..6 {
        h.wheel_px(cx, cy, 0.0, 200.0, Modifiers::empty());
    }
    for _ in 0..6 {
        h.wheel_px(cx, cy, 0.0, -200.0, Modifiers::empty());
    }
    h.pump_until_idle(60);

    let base_nodes = h.dom_nodes().len();
    for i in 0..8 {
        let dy = if i < 4 { 140.0 } else { -140.0 };
        h.wheel_px(cx, cy, 0.0, dy, Modifiers::empty());
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }

    let eff_row_h = snapped_height(TableViewDom::ROW_H_PX, 1.25);
    let nodes = h.dom_nodes();
    let item_rows: Vec<_> = nodes
        .iter()
        .filter(|n| {
            n.visible
                && n.width > 200.0
                && (n.height - eff_row_h).abs() <= 1.5
                && is_descendant(h.window(), n.id, slot)
                && n.a11y_role == Some(accesskit::Role::ListItem)
        })
        .collect();
    assert!(item_rows.len() >= 4);
    let table_ref = widget_ref(&h, &pane_id).root_view().table();
    for row in &item_rows {
        let vr = h.visual_rect_of(row.id);
        assert!((vr.size.height.value() - eff_row_h).abs() <= 0.5);
        let row_cy = vr.origin.y.value() + vr.size.height.value() * 0.5;
        let hl_nodes = table_ref
            .slot_for_row_node(row.id)
            .map(|s| (s.high_lbl(), s.low_lbl()));
        for n in nodes.iter().filter(|n| {
            n.visible
                && n.width > 1.0
                && n.height > 1.0
                && is_descendant(h.window(), n.id, row.id)
                && hl_nodes.is_none_or(|(hi, lo)| n.id != hi && n.id != lo)
                && n.text
                    .as_deref()
                    .is_some_and(|t| t.starts_with('+') || t.starts_with('-') || t.contains(','))
        }) {
            let nr = h.visual_rect_of(n.id);
            let n_cy = nr.origin.y.value() + nr.size.height.value() * 0.5;
            assert!((n_cy - row_cy).abs() <= 1.0);
        }
        if let Some((hi, lo)) = hl_nodes {
            let hir = h.visual_rect_of(hi);
            let lor = h.visual_rect_of(lo);
            let hl_cy = ((hir.origin.y.value() + hir.size.height.value() * 0.5)
                + (lor.origin.y.value() + lor.size.height.value() * 0.5))
                * 0.5;
            assert!((hl_cy - row_cy).abs() <= 1.0);
        }
    }
}

#[test]
fn inv_38_compare_movers_table_live_tick_zero_layout_zero_churn() {
    let (mut h, pane_id, hub, _) = build_64_harness(MarketIndicesView::Compare, (1100.0, 720.0));
    h.pump_until_idle(60);

    let hdr_node = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_header_row_node();
    let latest_hdr =
        find_visible_node_by_a11y_in(&h, hdr_node, accesskit::Role::ColumnHeader, "Latest")
            .expect("Latest header");
    h.click_node(latest_hdr);
    h.pump_until_idle(60);

    let base_nodes = h.dom_nodes().len();
    for seq in 1..=10 {
        push_small_tick(&hub, "IDX0002", 1020.0, seq);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }

    let movers_vp = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .compare()
            .movers_viewport_node(),
    );
    h.hover(
        movers_vp.origin.x.value() + 120.0,
        movers_vp.origin.y.value() + 18.0,
    );
    h.pump_frames(4, 16.6);
    for seq in 11..=15 {
        push_small_tick(&hub, "IDX0002", 1020.0, seq);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn inv_39_table_intra_tier_horizontal_resize_zero_chart_rebuild() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    h.pump_until_idle(60);

    let (updates_0, spark_vers_0): (u64, Vec<(ui::tree::NodeId, u64)>) = {
        let table = widget_ref(&h, &pane_id).root_view().table();
        let vers = (0..table.visible_row_slot_count())
            .filter_map(|idx| {
                let s = table.slot_for_visible(idx)?;
                let node = s.sparkline_canvas();
                let content = h.window().canvas_content(node)?;
                let has_spark = content.layers.iter().any(|l| {
                    matches!(l, CanvasLayer::Polyline(p) if p.dash.is_none() && !p.points.is_empty())
                });
                has_spark.then_some((node, content.version))
            })
            .collect();
        (table.sparkline_updates_total(), vers)
    };
    assert!(spark_vers_0.len() >= 4);

    for w in [960.0_f32, 1240.0, 880.0, 1100.0] {
        h.resize(w, 720.0);
        h.pump_until_idle(40);
        let table = widget_ref(&h, &pane_id).root_view().table();
        assert_eq!(table.width_tier(), TableWidthTier::Wide);
        assert_eq!(
            table.sparkline_updates_total(),
            updates_0,
            "sparkline rebuilt during intra-tier resize to w={w}"
        );
        let sp_hdr_r = h.rect_of(table.header_col_node(TableColumn::Sparkline));
        for &(spark_node, ver_0) in &spark_vers_0 {
            assert_eq!(
                h.window()
                    .canvas_content(spark_node)
                    .expect("sparkline canvas content")
                    .version,
                ver_0,
                "sparkline canvas version changed during intra-tier resize to w={w}"
            );
            let spark_r = h.visual_rect_of(spark_node);
            assert!(
                spark_r.origin.x.value() >= sp_hdr_r.origin.x.value() - 1.0
                    && spark_r.origin.x.value() + spark_r.size.width.value()
                        <= sp_hdr_r.origin.x.value() + sp_hdr_r.size.width.value() + 1.0,
                "w={w}: spark_r={spark_r:?} sp_hdr_r={sp_hdr_r:?}"
            );
        }
    }
}

#[test]
fn inv_40_table_dom_range_bar_live_quote_tick_zero_layout() {
    let (mut h, pane_id, hub, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    h.pump_until_idle(60);

    let base_nodes = h.dom_nodes().len();
    let mut dot_xs = Vec::with_capacity(6);
    for seq in 1..=6_i64 {
        let last = if seq % 2 == 1 { 1000.0 } else { 1065.0 };
        hub.publish_market_index_quote(MarketIndexQuote {
            code: SmolStr::new_static("IDX0000"),
            last_price: crate::fixtures::fin(last),
            open_price: crate::fixtures::fin(1000.0),
            high_price: crate::fixtures::fin(1065.0),
            low_price: crate::fixtures::fin(1000.0),
            prev_close_price: crate::fixtures::fin(1000.0),
            change_pct: crate::fixtures::fin((last - 1000.0) / 10.0),
            is_trading: true,
            timestamp_ms: ts(DEFAULT_NOW_MS + seq * 16),
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut applied = false;
        while std::time::Instant::now() < deadline {
            let out = h.pump_frame(16.6);
            assert!(!out.did_layout);
            assert_eq!(h.dom_nodes().len(), base_nodes);
            if widget_ref(&h, &pane_id)
                .engine()
                .topic_by_code("IDX0000")
                .and_then(|t| t.quote)
                .is_some_and(|q| (q.last_price - last).abs() < 1e-6)
            {
                applied = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(applied, "quote tick seq={seq} was not ingested within 2s");

        let slot0 = widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .slot_for_visible(1)
            .expect("visible item slot 1");
        let disc_x = h
            .window()
            .canvas_content(slot0.range_bar_canvas())
            .and_then(|c| {
                c.layers.iter().find_map(|l| match l {
                    CanvasLayer::Discs(d) => d.first().map(|pt| pt.center.x.0),
                    _ => None,
                })
            })
            .expect("range marker disc");
        dot_xs.push(disc_x);
    }
    assert!((dot_xs[1] - dot_xs[0]).abs() > 20.0, "dot_xs={dot_xs:?}");
}

#[test]
fn inv_41_table_4k_draw_calls_within_budget() {
    let (mut h, _, _, _) = build_256_harness(MarketIndicesView::Table);
    h.resize(1440.0, 2160.0);
    h.pump_until_idle(60);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 64,
        "4K table draw_calls={draw_calls}"
    );
}

#[test]
fn inv_42_tab_switch_visit2_zero_stuck_count_without_quote_tick() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Grid, (1100.0, 900.0));
    h.pump_until_idle(60);

    let click_tab_frame1 = |harness: &mut WidgetHarness, view: MarketIndicesView| {
        let tab_bar = widget_ref(harness, &pane_id).root_view().chrome().tab_bar();
        let idx = match view {
            MarketIndicesView::Grid => 0,
            MarketIndicesView::Table => 1,
            MarketIndicesView::Heatmap => 2,
            MarketIndicesView::Compare => 3,
        };
        let tab_node = *tab_bar.tabs().get(idx).expect("tab node");
        let r = harness.rect_of(tab_node);
        harness.headless.click(
            harness.win,
            r.origin.x.value() + r.size.width.value() * 0.5,
            r.origin.y.value() + r.size.height.value() * 0.5,
        );
        harness.pump_frame(16.6);
        assert_eq!(widget_ref(harness, &pane_id).engine().config.view, view);
    };

    let assert_compare_frame1 = |harness: &WidgetHarness, label: &str| {
        let root = widget_ref(harness, &pane_id).root_view();
        let stage_h = harness.rect_of(root.view_stage_node()).size.height.value();
        let expected_vp_h = (stage_h - 32.0 - 230.0).max(MOVER_ROW_H_PX * 2.0);
        let expected_rows =
            ((expected_vp_h / snapped_height(MOVER_ROW_H_PX, 1.0)).floor() as usize).min(64);
        let movers_vp = root.compare().movers_viewport_node();
        let vp_r = harness.rect_of(movers_vp);
        let visible_rows = harness
            .dom_nodes()
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.width > 100.0
                    && n.height > 20.0
                    && is_descendant(harness.window(), n.id, movers_vp)
                    && n.a11y_role == Some(accesskit::Role::ListItem)
                    && n.y + n.height >= vp_r.origin.y.value()
                    && n.y <= vp_r.origin.y.value() + vp_r.size.height.value() + 1.0
            })
            .count();
        assert!(
            visible_rows >= expected_rows && visible_rows > 6,
            "{label}: visible_rows={visible_rows} expected>={expected_rows}"
        );
    };

    click_tab_frame1(&mut h, MarketIndicesView::Heatmap);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .root_view()
            .heatmap()
            .treemap_pool()
            .fitted()
            .len(),
        64
    );

    click_tab_frame1(&mut h, MarketIndicesView::Table);
    click_tab_frame1(&mut h, MarketIndicesView::Compare);
    assert_compare_frame1(&h, "visit1_compare");

    click_tab_frame1(&mut h, MarketIndicesView::Grid);
    click_tab_frame1(&mut h, MarketIndicesView::Heatmap);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .root_view()
            .heatmap()
            .treemap_pool()
            .fitted()
            .len(),
        64
    );

    click_tab_frame1(&mut h, MarketIndicesView::Compare);
    assert_compare_frame1(&h, "visit2_compare");
}

#[test]
fn inv_43_no_stale_table_column_readback_symbol() {
    let table_src = include_str!("../../src/view/table.rs");
    for banned in [
        concat!("measure_chart_", "column_spans"),
        concat!("spark_", "span"),
        concat!("range_", "span"),
        concat!("last_measured_", "rect_x"),
    ] {
        assert!(
            !table_src.contains(banned),
            "stale symbol {banned:?} present in table.rs"
        );
    }

    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("crates dir")
        .join("crates");
    let mut stack = vec![crates_dir];
    let banned_pin_slash = concat!("Pin", "Slash");
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read crates dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("read rs file");
                assert!(
                    !text.contains(banned_pin_slash),
                    "stale symbol {banned_pin_slash:?} found in {}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn inv_44_table_row_hover_same_row_cursor_follow_motion_only_zero_churn() {
    let (mut h, pane_id, _, _) = build_64_harness(MarketIndicesView::Table, (1100.0, 720.0));
    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let start_x = slot_r.origin.x.value() + 120.0;
    let cy = slot_r.origin.y.value() + 36.0;
    h.hover(start_x, cy);
    h.pump_frames(15, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
    h.pump_until_idle(40);
    let card_root = widget_ref(&h, &pane_id)
        .root_view()
        .preview_card()
        .root()
        .expect("preview card root");

    let base_nodes = h.dom_nodes().len();
    let batch0 = h.headless.batch_rebuilds(h.win);
    let mut prev_rect = h.visual_rect_of(card_root);

    for step in 1..=8usize {
        let px_x = start_x + (step as f32) * 24.0;
        let px_y = cy + ((step % 3) as f32 - 1.0) * 2.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            out.motion_only_update && !out.did_layout && !out.did_paint,
            "table preview card same-row follow step {step} expected motion_only_update, got {out:?}"
        );
        let next_rect = h.visual_rect_of(card_root);
        assert!((next_rect.origin.x.value() - (px_x + 12.0)).abs() <= 1.0);
        assert_ne!(next_rect.origin.x, prev_rect.origin.x);
        prev_rect = next_rect;
    }

    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(h.headless.batch_rebuilds(h.win), batch0);
}
