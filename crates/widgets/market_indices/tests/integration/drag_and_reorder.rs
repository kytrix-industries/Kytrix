use std::sync::Arc;

use kytrix_model::memory::InMemoryKytrixHub;
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    math::{LogicalPoint, px},
};
use widget::contract::Widget;
use widget_market_indices::{
    clock::ManualMarketIndicesClock,
    config::{MarketIndicesConfig, MarketIndicesView, SortColumn},
    engine::ProjectedRow,
    view::{table::TableViewDom, text_sync::effective_height},
};

use crate::fixtures::{
    DEFAULT_NOW_MS, build_custom_calendar_state, entitled_session, make_harness, sample_catalog,
    seed_sample_quotes, selection_from_catalog, switch_view, wait_catalog_ready, wait_quote_ready,
    widget_ref,
};

fn table_row_screen_y(
    h: &widget::headless::harness::WidgetHarness,
    pane_id: &widget::persistence::PaneId,
    target_code: &str,
) -> f32 {
    let w = widget_ref(h, pane_id);
    let slot_r = h.rect_of(w.root_view().table().table_slot());
    let scroll_px = w.root_view().table_scroll_px();
    let dpr = h.window().scale().value().max(1.0);
    let eff_cat_h = effective_height(TableViewDom::CAT_HEADER_H_PX, dpr);
    let eff_row_h = effective_height(TableViewDom::ROW_H_PX, dpr);
    let mut y = 0.0_f32;
    for prow in &w.engine().projection().rows {
        match *prow {
            ProjectedRow::CategoryHeader { .. } => y += eff_cat_h,
            ProjectedRow::Item { topic, .. } => {
                if w.engine()
                    .topic(topic)
                    .is_some_and(|t| t.code == target_code)
                {
                    return slot_r.origin.y.value() + y - scroll_px + eff_row_h * 0.5;
                }
                y += eff_row_h;
            }
        }
    }
    panic!("table row {target_code} not found");
}

#[test]
fn table_handle_drag_band_clamp_cancel_and_disabled_states() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 10),
        pinned: vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")],
        view: MarketIndicesView::Table,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 420.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let row_spx_y = table_row_screen_y(&h, &pane_id, "SPX");
    h.click(slot_r.origin.x.value() + 180.0, row_spx_y);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).is_inspector_open());

    let row_dji_y = table_row_screen_y(&h, &pane_id, "DJI");
    let row_vix_y = table_row_screen_y(&h, &pane_id, "VIX");
    h.hover(slot_r.origin.x.value() + 140.0, row_dji_y);
    h.pump_until_idle(40);
    let handle_node = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .hover_drag_handle_node();
    let handle_r = h.rect_of(handle_node);
    assert!(handle_r.size.width.value() > 4.0);

    let start = LogicalPoint::new(
        px(handle_r.origin.x.value() + handle_r.size.width.value() * 0.5),
        px(row_dji_y),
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
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_some());

    let target_cross = LogicalPoint::new(start.x, px(row_vix_y + 120.0));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: target_cross,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);

    let ind_node = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .drag_indicator_node();
    let ind_rect = h.window().node_screen_rect(ind_node);
    assert!((ind_rect.size.height.0 - 2.0).abs() <= 0.5);
    assert_eq!(h.window().node_motion(ind_node).opacity, Some(1.0));

    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: target_cross,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);

    let cfg_after_table = widget_ref(&h, &pane_id).config();
    let sel_codes: Vec<_> = cfg_after_table
        .selection
        .iter()
        .map(|e| e.code.as_str())
        .collect();
    assert_eq!(sel_codes[0], "SPX");
    assert_eq!(sel_codes[1], "NDX");
    assert_eq!(sel_codes[2], "VIX");
    assert_eq!(sel_codes[9], "DJI");
    assert_eq!(sel_codes[3], "SX5E");

    let row_sx5e_y = table_row_screen_y(&h, &pane_id, "SX5E");
    h.hover(slot_r.origin.x.value() + 140.0, row_sx5e_y);
    h.pump_until_idle(40);
    let sx5e_handle_style = h
        .window()
        .visual_style(handle_node)
        .map_or(0.0, |s| s.opacity);
    assert!(sx5e_handle_style < 0.1);

    let row_vix_y2 = table_row_screen_y(&h, &pane_id, "VIX");
    h.hover(slot_r.origin.x.value() + 140.0, row_vix_y2);
    h.pump_until_idle(40);
    let h2_r = h.rect_of(handle_node);
    let esc_start = LogicalPoint::new(
        px(h2_r.origin.x.value() + h2_r.size.width.value() * 0.5),
        px(row_vix_y2),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: esc_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_some());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_none());
    assert_eq!(h.window().node_motion(ind_node).opacity, Some(0.0));

    let cancel_start = esc_start;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: cancel_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_some());
    h.headless.inject_input(h.win, InputKind::PointerCancel);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_none());

    h.click(slot_r.origin.x.value() + 180.0, row_spx_y);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);

    h.click_a11y(accesskit::Role::ColumnHeader, "Latest");
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).config().sort.is_some());
    h.hover(slot_r.origin.x.value() + 140.0, row_vix_y2);
    h.pump_until_idle(40);
    let disabled_handle_op = h
        .window()
        .visual_style(handle_node)
        .map_or(0.0, |s| s.opacity);
    assert!(disabled_handle_op < 0.1);

    h.click_a11y(accesskit::Role::ColumnHeader, "Latest");
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::ColumnHeader, "Latest");
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).config().sort.is_none());
    let _ = SortColumn::Latest;

    let search_node = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .search_input()
        .text_node();
    h.click_node(search_node);
    h.type_text("americas");
    h.pump_until_idle(40);
    h.hover(slot_r.origin.x.value() + 140.0, row_vix_y2);
    h.pump_until_idle(40);
    let filtered_handle_op = h
        .window()
        .visual_style(handle_node)
        .map_or(0.0, |s| s.opacity);
    assert!(filtered_handle_op < 0.1);
}

#[test]
fn grid_threshold_drag_scroll_offset_and_band_clamping() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 10),
        pinned: vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")],
        view: MarketIndicesView::Grid,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 320.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    switch_view(&mut h, &pane_id, MarketIndicesView::Grid);
    let vp_rect = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());

    let spx_rect = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("spx rect");
    let sx =
        vp_rect.origin.x.value() + spx_rect.origin.x.value() + spx_rect.size.width.value() * 0.5;
    let sy =
        vp_rect.origin.y.value() + spx_rect.origin.y.value() + spx_rect.size.height.value() * 0.5;
    h.drag((sx, sy), (sx + 2.0, sy + 2.0), 2);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);

    let ndx_rect = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(1)
        .expect("ndx rect");
    let nx =
        vp_rect.origin.x.value() + ndx_rect.origin.x.value() + ndx_rect.size.width.value() * 0.5;
    let ny =
        vp_rect.origin.y.value() + ndx_rect.origin.y.value() + ndx_rect.size.height.value() * 0.5;

    let dji_rect = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(2)
        .expect("dji rect");
    let dx =
        vp_rect.origin.x.value() + dji_rect.origin.x.value() + dji_rect.size.width.value() * 0.5;
    let dy =
        vp_rect.origin.y.value() + dji_rect.origin.y.value() + dji_rect.size.height.value() * 0.5;

    h.drag((sx, sy), (dx, dy), 6);
    h.pump_until_idle(40);
    let cfg_after_pin = widget_ref(&h, &pane_id).config();
    let sel_after_pin_drag: Vec<_> = cfg_after_pin
        .selection
        .iter()
        .map(|e| e.code.as_str())
        .collect();
    assert_eq!(sel_after_pin_drag[0], "NDX");
    assert_eq!(sel_after_pin_drag[1], "SPX");
    let pinned_after: Vec<_> = cfg_after_pin.pinned.iter().map(|c| c.as_str()).collect();
    assert_eq!(pinned_after, vec!["NDX", "SPX"]);

    let _ = (nx, ny);

    h.wheel_px(
        vp_rect.origin.x.value() + 100.0,
        vp_rect.origin.y.value() + 100.0,
        0.0,
        60.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(80);
    let scroll_px = widget_ref(&h, &pane_id).root_view().grid_scroll_px();
    assert!(scroll_px > 0.0);

    let vix_rect = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(3)
        .expect("vix rect");
    let vx =
        vp_rect.origin.x.value() + vix_rect.origin.x.value() + vix_rect.size.width.value() * 0.5;
    let vy = vp_rect.origin.y.value() + vix_rect.origin.y.value() - scroll_px
        + vix_rect.size.height.value() * 0.5;
    let dji_rect2 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(2)
        .expect("dji rect 2");
    let dx2 =
        vp_rect.origin.x.value() + dji_rect2.origin.x.value() + dji_rect2.size.width.value() * 0.5;
    let dy2 = vp_rect.origin.y.value() + dji_rect2.origin.y.value() - scroll_px
        + dji_rect2.size.height.value() * 0.5;

    let start = LogicalPoint::new(px(vx), px(vy));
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
            position: LogicalPoint::new(px(dx2), px(dy2)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    let ind_node = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .drag_indicator_node();
    let ind_motion = h.window().node_motion(ind_node);
    assert!((ind_motion.rect_w.unwrap_or(0.0) - 2.0).abs() <= 0.5);
    let ind_y = ind_motion.rect_y.unwrap_or(0.0);
    let exp_y = vp_rect.origin.y.value() + dji_rect2.origin.y.value() - scroll_px;
    assert!(
        (ind_y - exp_y).abs() <= 2.0,
        "ind_y={ind_y} exp_y={exp_y} dji_y={} scroll_px={scroll_px}",
        dji_rect2.origin.y.value()
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(dx2), px(dy2)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);

    let cfg_final = widget_ref(&h, &pane_id).config();
    let sel_final: Vec<_> = cfg_final
        .selection
        .iter()
        .map(|e| e.code.as_str())
        .collect();
    assert_eq!(sel_final[2], "VIX");
    assert_eq!(sel_final[9], "DJI");
}

#[test]
fn drag_escape_and_pointer_cancel_with_focused_search_and_button_and_grid_subthreshold() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 10),
        pinned: vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")],
        view: MarketIndicesView::Table,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 520.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let search_node = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .search_input()
        .text_node();
    let choose_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .choose_btn_node();

    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let row_dji_y = table_row_screen_y(&h, &pane_id, "DJI");
    h.hover(slot_r.origin.x.value() + 140.0, row_dji_y);
    h.pump_until_idle(40);
    let handle_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .hover_drag_handle_node(),
    );
    let start = LogicalPoint::new(
        px(handle_r.origin.x.value() + handle_r.size.width.value() * 0.5),
        px(row_dji_y),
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
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_some());
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.focus_node(search_node, false));
    }
    assert_eq!(h.window().focused_node(), Some(search_node));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_none());

    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_some());
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.focus_node(choose_btn, false));
    }
    h.headless.inject_input(h.win, InputKind::PointerCancel);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_none());

    switch_view(&mut h, &pane_id, MarketIndicesView::Grid);
    let vp_rect = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let spx_rect = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("spx rect");
    let sx =
        vp_rect.origin.x.value() + spx_rect.origin.x.value() + spx_rect.size.width.value() * 0.5;
    let sy =
        vp_rect.origin.y.value() + spx_rect.origin.y.value() + spx_rect.size.height.value() * 0.5;

    h.drag((sx, sy), (sx + 3.0, sy + 3.0), 3);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);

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
            position: LogicalPoint::new(px(sx + 18.0), px(sy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_some());
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.focus_node(search_node, false));
    }
    assert_eq!(h.window().focused_node(), Some(search_node));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_none());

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
            position: LogicalPoint::new(px(sx + 18.0), px(sy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_some());
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.focus_node(choose_btn, false));
    }
    h.headless.inject_input(h.win, InputKind::PointerCancel);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).root_view().drag_state().is_none());

    h.click(sx, sy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
}
