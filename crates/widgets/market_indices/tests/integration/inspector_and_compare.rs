use std::{sync::Arc, time::Duration};

use kytrix_model::{
    domains::{
        MarketIndexAssetClass, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
        MarketIndexQuote, MarketIndicesCatalog,
    },
    memory::InMemoryKytrixHub,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::ChartContent,
    event::{KeyCode, Modifiers},
    finance::plot_frame::PlotRect,
    kit::icon::IconName,
    theme::Theme,
};
use widget::{
    contract::Widget,
    headless::assertions::{assert_contains_text, assert_not_contains_text, find_node_by_a11y},
};
use widget_market_indices::{
    clock::ManualMarketIndicesClock,
    config::{
        CompareAxis, MarketIndicesConfig, MarketIndicesView, SortColumn, SortDirection, TableSort,
    },
    model::TopicIdx,
    scene::{CompareSeriesInput, CompareYAxisMode, build_compare_base, solve_compare_y_axes},
    view::{table::TableViewDom, text_sync::effective_height},
};

use crate::fixtures::{
    DEFAULT_NOW_MS, assert_no_overlap, build_custom_calendar_state, cat, def, entitled_session,
    find_visible_node_by_a11y_in, find_visible_text_in, is_descendant, make_harness, make_intraday,
    make_intraday_bond_bps, make_quote, right_click, sample_catalog, seed_sample_quotes,
    selection_from_catalog, switch_view, ts, wait_catalog_ready, wait_quote_ready, widget_ref,
};

#[test]
fn inspector_adaptive_dock_modal_scroll_safe_esc_and_unsubscribed_notice() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(4)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 6),
        pinned: vec![SmolStr::new_static("SPX")],
        view: MarketIndicesView::Grid,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        cfg,
        (1100.0, 320.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let vp_rect = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let spx_rect = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("spx rect");
    h.click(
        vp_rect.origin.x.value() + spx_rect.origin.x.value() + spx_rect.size.width.value() * 0.5,
        vp_rect.origin.y.value() + spx_rect.origin.y.value() + spx_rect.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);

    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_dock_visible()
    );
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_modal_open()
    );
    assert!(widget_ref(&h, &pane_id).is_countdown_active());

    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Prev").is_none());
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Next").is_none());
    let texts_now = h.visible_texts();
    assert!(
        !texts_now
            .iter()
            .any(|t| t == "Prev" || t.contains("Previous"))
    );
    assert!(!texts_now.iter().any(|t| t == "Next" || t.contains("Next")));

    let body_root = widget_ref(&h, &pane_id).root_view().chrome().body_root();
    let range_node =
        find_visible_text_in(&h, body_root, "Range Position").expect("10th metric cell");
    let body_r = h.rect_of(body_root);
    let body_bottom = body_r.origin.y.value() + body_r.size.height.value();
    let cell_y_before = h.window().node_screen_rect(range_node).origin.y.0;
    assert!(cell_y_before > body_bottom);
    let insp_x = body_r.origin.x.value() + body_r.size.width.value() - 120.0;
    let insp_y = body_r.origin.y.value() + 90.0;
    h.wheel_px(insp_x, insp_y, 0.0, 240.0, Modifiers::empty());
    h.wheel_px(insp_x, insp_y, 0.0, 240.0, Modifiers::empty());
    h.pump_until_idle(80);
    let cell_y_after = h.window().node_screen_rect(range_node).origin.y.0;
    assert!(cell_y_after < cell_y_before);
    assert!(cell_y_after < body_bottom);

    let initial_topic = widget_ref(&h, &pane_id).inspected_topic();
    let search_node = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .search_input()
        .text_node();
    h.click_node(search_node);
    h.pump_until_idle(40);
    assert_eq!(h.window().focused_node(), Some(search_node));

    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    assert_eq!(widget_ref(&h, &pane_id).inspected_topic(), initial_topic);
    assert_eq!(h.window().focused_node(), Some(search_node));

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());

    let choose_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .choose_btn_node();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.focus_node(choose_btn, false));
    }
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    assert_eq!(widget_ref(&h, &pane_id).inspected_topic(), initial_topic);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).is_inspector_open());
    assert!(!widget_ref(&h, &pane_id).is_countdown_active());

    h.resize(700.0, 560.0);
    h.pump_until_idle(40);
    let vp_r2 = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let spx_r2 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("spx r2");
    h.click(
        vp_r2.origin.x.value() + spx_r2.origin.x.value() + spx_r2.size.width.value() * 0.5,
        vp_r2.origin.y.value() + spx_r2.origin.y.value() + spx_r2.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_modal_open()
    );
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_dock_visible()
    );

    let modal_panel = widget_ref(&h, &pane_id)
        .root_view()
        .inspector()
        .modal_panel_node()
        .expect("modal panel");
    let close_btns: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && crate::fixtures::is_descendant(h.window(), n.id, modal_panel)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.to_lowercase().contains("close"))
        })
        .collect();
    assert_eq!(close_btns.len(), 1);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).is_inspector_open());

    h.resize(1100.0, 760.0);
    h.pump_until_idle(40);
    let vp_r3 = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let hsi_r = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(5)
        .expect("hsi overflow rect");
    h.click(
        vp_r3.origin.x.value() + hsi_r.origin.x.value() + hsi_r.size.width.value() * 0.5,
        vp_r3.origin.y.value() + hsi_r.origin.y.value() + hsi_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Outside active plan quota");
}

#[test]
fn compare_row_toggle_limit_toast_inspect_context_menu_and_y_axis_modes() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 10),
        compare_topics: vec![SmolStr::new_static("SPX")],
        view: MarketIndicesView::Compare,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    assert_contains_text(h.window(), "%");

    let movers_vp = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_viewport_node();
    let us10y_node = find_visible_text_in(&h, movers_vp, "US10Y").expect("US10Y mover");
    let us10y_r = h.visual_rect_of(us10y_node);
    h.click(
        us10y_r.origin.x.value() + 10.0,
        us10y_r.origin.y.value() + us10y_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h, &pane_id).config().compare_topics,
        vec![SmolStr::new_static("SPX"), SmolStr::new_static("US10Y")]
    );
    assert_contains_text(h.window(), "bps");

    let spx_mover = find_visible_text_in(&h, movers_vp, "SPX").expect("SPX mover");
    let spx_r = h.visual_rect_of(spx_mover);
    h.click(
        spx_r.origin.x.value() + 10.0,
        spx_r.origin.y.value() + spx_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h, &pane_id).config().compare_topics,
        vec![SmolStr::new_static("US10Y")]
    );
    assert_contains_text(h.window(), "bps");

    let us10y_r2 = h.visual_rect_of(find_visible_text_in(&h, movers_vp, "US10Y").expect("US10Y 2"));
    right_click(
        &mut h,
        us10y_r2.origin.x.value() + 10.0,
        us10y_r2.origin.y.value() + us10y_r2.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .is_context_menu_open(h.window())
    );
    assert_contains_text(h.window(), "Inspect details");
    assert_contains_text(h.window(), "Pin to top");
    assert_contains_text(h.window(), "Remove from compare");
    assert_contains_text(h.window(), "Copy code");
    assert_contains_text(h.window(), "Copy quote summary");
    assert_contains_text(h.window(), "Remove index");

    h.click_text("Copy code");
    h.pump_until_idle(40);
    assert_eq!(h.spy.clipboard(), vec![SmolStr::new_static("US10Y")]);

    let inspect_btn =
        find_visible_node_by_a11y_in(&h, movers_vp, accesskit::Role::Button, "Inspect")
            .expect("inspect row btn");
    let inspect_r = h.visual_rect_of(inspect_btn);
    h.click(
        inspect_r.origin.x.value() + inspect_r.size.width.value() * 0.5,
        inspect_r.origin.y.value() + inspect_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);

    h.spy.clear_toasts();
    for code in ["SPX", "NDX", "DJI", "SX5E", "N225", "DXY"] {
        let node = find_visible_text_in(&h, movers_vp, code).expect("mover code");
        let r = h.visual_rect_of(node);
        h.click(
            r.origin.x.value() + 10.0,
            r.origin.y.value() + r.size.height.value() * 0.5,
        );
        h.pump_until_idle(20);
    }
    assert_eq!(widget_ref(&h, &pane_id).config().compare_topics.len(), 6);
    assert!(!h.spy.toasts().is_empty());
}

#[test]
fn hover_card_only_in_table_and_heatmap_debounce_1hz_countdown_and_suppression() {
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
        Arc::clone(&clock),
        cfg,
        (1100.0, 760.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let grid_vp = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let spx_grid_r = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("spx grid rect");
    h.hover(
        grid_vp.origin.x.value() + spx_grid_r.origin.x.value() + 30.0,
        grid_vp.origin.y.value() + spx_grid_r.origin.y.value() + 30.0,
    );
    h.pump_frames(15, 16.6);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Compare);
    let movers_vp = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_viewport_node();
    let spx_m = h.visual_rect_of(find_visible_text_in(&h, movers_vp, "SPX").expect("spx mover"));
    h.hover(spx_m.origin.x.value() + 10.0, spx_m.origin.y.value() + 10.0);
    h.pump_frames(15, 16.6);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Table);
    let tbl_slot = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    h.hover(
        tbl_slot.origin.x.value() + 160.0,
        tbl_slot.origin.y.value() + 36.0,
    );
    h.pump_frames(4, 16.6);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );

    h.pump_frames(12, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
    assert!(widget_ref(&h, &pane_id).is_countdown_active());

    let preview_root = widget_ref(&h, &pane_id)
        .root_view()
        .preview_card()
        .root()
        .expect("preview root");
    let before_texts = crate::fixtures::visible_texts_in(&h, preview_root);
    clock.advance_ms(1_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        let now_texts = crate::fixtures::visible_texts_in(harness, preview_root);
        now_texts != before_texts
    });

    right_click(
        &mut h,
        tbl_slot.origin.x.value() + 160.0,
        tbl_slot.origin.y.value() + 36.0,
    );
    h.pump_until_idle(40);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
    assert!(!widget_ref(&h, &pane_id).is_countdown_active());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    switch_view(&mut h, &pane_id, MarketIndicesView::Heatmap);
    let hm_stage = h.rect_of(widget_ref(&h, &pane_id).root_view().heatmap().stage_inner());
    let first_tile = widget_ref(&h, &pane_id)
        .root_view()
        .heatmap()
        .treemap_pool()
        .fitted()[0]
        .rect;
    let tx = hm_stage.origin.x.value()
        + first_tile.origin.x.value()
        + first_tile.size.width.value() * 0.5;
    let ty = hm_stage.origin.y.value()
        + first_tile.origin.y.value()
        + first_tile.size.height.value() * 0.5;
    h.hover(tx, ty);
    h.pump_frames(15, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );

    h.click(tx, ty);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
}

#[test]
fn boundary_bond_yield_nan_inf_intraday_and_dual_y_alignment() {
    let theme = Theme::dark();
    let plot = PlotRect::new(40.0, 10.0, 420.0, 180.0);

    let pct_pts = vec![
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS - 120_000),
            price: 100.0,
        },
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS - 60_000),
            price: 120.0,
        },
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS),
            price: 99.9,
        },
    ];
    let bps_pts = vec![
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS - 120_000),
            price: 4.00,
        },
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS - 60_000),
            price: 4.01,
        },
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS),
            price: 3.60,
        },
    ];
    let asym_inputs = [
        CompareSeriesInput {
            topic: TopicIdx(0),
            code: "SPX",
            asset_class: MarketIndexAssetClass::EquityIndex,
            color: theme.palette.chart_series[0],
            points: &pct_pts,
            prev_close_price: 100.0,
            session_window_ms: None,
        },
        CompareSeriesInput {
            topic: TopicIdx(1),
            code: "US10Y",
            asset_class: MarketIndexAssetClass::BondYield,
            color: theme.palette.chart_series[1],
            points: &bps_pts,
            prev_close_price: 4.00,
            session_window_ms: None,
        },
    ];

    match solve_compare_y_axes(&asym_inputs) {
        CompareYAxisMode::DualPercentAndBps {
            left_pct,
            right_bps,
            ..
        } => {
            let y_pct = plot.value_to_y(0.0, left_pct.min, left_pct.max);
            let y_bps = plot.value_to_y(0.0, right_bps.min, right_bps.max);
            assert!(
                (y_pct - y_bps).abs() <= 0.01,
                "zero line mismatch: y_pct={y_pct} y_bps={y_bps}"
            );
            assert!(left_pct.max >= 20.0 - 1e-6 && left_pct.min <= -0.1 + 1e-6);
            assert!(right_bps.max >= 1.0 - 1e-6 && right_bps.min <= -40.0 + 1e-6);
        }
        other => panic!("expected DualPercentAndBps, got {other:?}"),
    }

    let rev_pct_pts = vec![
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS - 60_000),
            price: 100.1,
        },
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS),
            price: 80.0,
        },
    ];
    let rev_bps_pts = vec![
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS - 60_000),
            price: 4.40,
        },
        MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS),
            price: 3.99,
        },
    ];
    let rev_inputs = [
        CompareSeriesInput {
            topic: TopicIdx(0),
            code: "SPX",
            asset_class: MarketIndexAssetClass::EquityIndex,
            color: theme.palette.chart_series[0],
            points: &rev_pct_pts,
            prev_close_price: 100.0,
            session_window_ms: None,
        },
        CompareSeriesInput {
            topic: TopicIdx(1),
            code: "US10Y",
            asset_class: MarketIndexAssetClass::BondYield,
            color: theme.palette.chart_series[1],
            points: &rev_bps_pts,
            prev_close_price: 4.00,
            session_window_ms: None,
        },
    ];
    match solve_compare_y_axes(&rev_inputs) {
        CompareYAxisMode::DualPercentAndBps {
            left_pct,
            right_bps,
            ..
        } => {
            let y_pct = plot.value_to_y(0.0, left_pct.min, left_pct.max);
            let y_bps = plot.value_to_y(0.0, right_bps.min, right_bps.max);
            assert!(
                (y_pct - y_bps).abs() <= 0.01,
                "reverse zero line mismatch: y_pct={y_pct} y_bps={y_bps}"
            );
            assert!(left_pct.max >= 0.1 - 1e-6 && left_pct.min <= -20.0 + 1e-6);
            assert!(right_bps.max >= 40.0 - 1e-6 && right_bps.min <= -1.0 + 1e-6);
        }
        other => panic!("expected DualPercentAndBps, got {other:?}"),
    }

    let mut base = ChartContent::new();
    let plot_data = build_compare_base(
        &asym_inputs,
        CompareAxis::Clock,
        UtcOffset::UTC,
        plot,
        &theme.palette,
        &mut base,
    );
    assert_eq!(plot_data.series.len(), 2);

    let custom_cat = MarketIndicesCatalog {
        revision: 1,
        categories: vec![cat("rates", "Rates", "利率")],
        indices: vec![
            def(
                "BNEG",
                "rates",
                "Neg Yield",
                "负收益率",
                MarketIndexAssetClass::BondYield,
                3,
                Some("XCME"),
                Some("USD"),
                true,
            ),
            def(
                "BZERO",
                "rates",
                "Zero Yield",
                "零收益率",
                MarketIndexAssetClass::BondYield,
                3,
                Some("XCME"),
                Some("USD"),
                true,
            ),
            def(
                "BHUGE",
                "rates",
                "Huge Yield",
                "高收益率",
                MarketIndexAssetClass::BondYield,
                3,
                Some("XCME"),
                Some("USD"),
                false,
            ),
            def(
                "EQ1PT",
                "rates",
                "One Point",
                "单点指数",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "EQ0PT",
                "rates",
                "Zero Point",
                "零点指数",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
        ],
    };

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    hub.state.write().market_indices_catalog = Ok(Some(custom_cat.clone()));

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("BNEG"),
        last_price: -4.750,
        open_price: -5.130,
        high_price: -4.550,
        low_price: -5.400,
        prev_close_price: -5.250,
        change_pct: (0.500 / 5.250) * 100.0,
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });
    hub.publish_market_index_intraday(make_intraday_bond_bps(
        "BNEG",
        -5.250,
        DEFAULT_NOW_MS - 600_000,
        4,
        50.0,
    ));

    hub.publish_market_index_quote(make_quote("BZERO", 0.000, 0.000, true, DEFAULT_NOW_MS));
    hub.publish_market_index_intraday(make_intraday_bond_bps(
        "BZERO",
        0.000,
        DEFAULT_NOW_MS - 600_000,
        4,
        0.0,
    ));

    hub.publish_market_index_quote(make_quote(
        "BHUGE",
        1250.500,
        1200.000,
        true,
        DEFAULT_NOW_MS,
    ));
    hub.publish_market_index_quote(make_quote("EQ1PT", 5000.0, 4950.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_intraday(MarketIndexIntradaySeries {
        code: SmolStr::new_static("EQ1PT"),
        prev_close_price: 4950.0,
        is_previous_session: false,
        points: vec![MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS),
            price: 5000.0,
        }],
    });
    hub.publish_market_index_quote(make_quote("EQ0PT", 3000.0, 3000.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_intraday(MarketIndexIntradaySeries {
        code: SmolStr::new_static("EQ0PT"),
        prev_close_price: 3000.0,
        is_previous_session: false,
        points: Vec::new(),
    });

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&custom_cat, 5),
        compare_topics: vec![
            SmolStr::new_static("BNEG"),
            SmolStr::new_static("BZERO"),
            SmolStr::new_static("EQ1PT"),
        ],
        view: MarketIndicesView::Table,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        cfg,
        (1100.0, 760.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "BNEG");

    assert_contains_text(h.window(), "-4.750%");
    assert_contains_text(h.window(), "+50.0 bps");
    assert_contains_text(h.window(), "0.000%");
    assert_contains_text(h.window(), "0.0 bps");
    assert_contains_text(h.window(), "1,250.500%");

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("BNEG"),
        last_price: f64::NAN,
        open_price: f64::INFINITY,
        high_price: f64::NEG_INFINITY,
        low_price: f64::NAN,
        prev_close_price: f64::NAN,
        change_pct: f64::NAN,
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS + 1_000),
    });
    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("EQ1PT"),
        last_price: 5010.0,
        open_price: f64::NAN,
        high_price: f64::INFINITY,
        low_price: f64::NEG_INFINITY,
        prev_close_price: f64::NAN,
        change_pct: f64::NAN,
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS + 1_000),
    });
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("EQ1PT")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 5010.0).abs() < 1e-6)
    });
    assert_contains_text(h.window(), "-4.750%");
    assert_not_contains_text(h.window(), "NaN");
    assert_not_contains_text(h.window(), "inf");
    assert_not_contains_text(h.window(), "Inf");

    switch_view(&mut h, &pane_id, MarketIndicesView::Compare);
    let cmp_base_node = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .base_chart_node();
    assert!(
        h.window()
            .chart_content(cmp_base_node)
            .is_some_and(|c| !c.layers.is_empty())
    );

    let movers_vp = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_viewport_node();
    let eq1_node = find_visible_text_in(&h, movers_vp, "EQ1PT").expect("EQ1PT mover");
    let eq1_r = h.visual_rect_of(eq1_node);
    h.click(
        eq1_r.origin.x.value() + 10.0,
        eq1_r.origin.y.value() + eq1_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h, &pane_id).config().compare_topics,
        vec![SmolStr::new_static("BNEG"), SmolStr::new_static("BZERO")]
    );
    assert!(
        h.window()
            .chart_content(cmp_base_node)
            .is_some_and(|c| !c.layers.is_empty())
    );
    assert_not_contains_text(h.window(), "No intraday series available yet");

    let bneg_node = find_visible_text_in(&h, movers_vp, "BNEG").expect("BNEG mover");
    let bneg_r = h.visual_rect_of(bneg_node);
    let inspect_btns: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && crate::fixtures::is_descendant(h.window(), n.id, movers_vp)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Inspect"))
                && (n.y + n.height * 0.5
                    - (bneg_r.origin.y.value() + bneg_r.size.height.value() * 0.5))
                    .abs()
                    < 12.0
        })
        .collect();
    let inspect_btn = inspect_btns.first().expect("BNEG inspect button");
    h.click_node(inspect_btn.id);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    assert_contains_text(h.window(), "-4.750%");
    assert_contains_text(h.window(), "+50.0 bps");
    assert_contains_text(h.window(), "+12.0 bps");
    assert_contains_text(h.window(), "+85.0 bps");
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);

    let eq0_node = find_visible_text_in(&h, movers_vp, "EQ0PT").expect("EQ0PT mover");
    let eq0_r = h.visual_rect_of(eq0_node);
    h.click(
        eq0_r.origin.x.value() + 10.0,
        eq0_r.origin.y.value() + eq0_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert_no_overlap(&h);
}

#[test]
fn compare_auto_fallback_and_chip_removal_materialization() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 8),
        compare_topics: Vec::new(),
        view: MarketIndicesView::Compare,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    assert!(widget_ref(&h, &pane_id).config().compare_topics.is_empty());

    let cmp_root = widget_ref(&h, &pane_id).root_view().compare().root();
    let remove_btns: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.width > 1.0
                && crate::fixtures::is_descendant(h.window(), n.id, cmp_root)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Remove")
        })
        .collect();
    assert_eq!(remove_btns.len(), 6);

    h.click_node(remove_btns[1].id);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h, &pane_id).config().compare_topics,
        vec![
            SmolStr::new_static("SPX"),
            SmolStr::new_static("DJI"),
            SmolStr::new_static("SX5E"),
            SmolStr::new_static("N225"),
            SmolStr::new_static("HSI"),
        ]
    );
    let remove_btns_after: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.width > 1.0
                && crate::fixtures::is_descendant(h.window(), n.id, cmp_root)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Remove")
        })
        .collect();
    assert_eq!(remove_btns_after.len(), 5);
}

#[test]
fn inspector_resize_across_800px_boundary_and_narrow_modal_clamping() {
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
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1000.0, 640.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let vp_rect = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let spx_rect = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("spx rect");
    h.click(
        vp_rect.origin.x.value() + spx_rect.origin.x.value() + spx_rect.size.width.value() * 0.5,
        vp_rect.origin.y.value() + spx_rect.origin.y.value() + spx_rect.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_dock_visible()
    );
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_modal_open()
    );

    h.resize(780.0, 560.0);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_modal_open()
    );
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_dock_visible()
    );

    let modal_panel = widget_ref(&h, &pane_id)
        .root_view()
        .inspector()
        .modal_panel_node()
        .expect("modal panel");
    let close_btns: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && crate::fixtures::is_descendant(h.window(), n.id, modal_panel)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.to_lowercase().contains("close"))
        })
        .collect();
    assert_eq!(close_btns.len(), 1);

    h.resize(320.0, 200.0);
    h.pump_until_idle(40);
    let modal_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .modal_panel_node()
            .expect("narrow modal"),
    );
    assert!(modal_r.size.width.value() <= 320.0 && modal_r.size.width.value() >= 280.0);
    assert!(modal_r.size.height.value() <= 200.0);

    h.resize(1000.0, 640.0);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_dock_visible()
    );
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .is_modal_open()
    );
}

#[test]
fn inspector_compare_icon_chart_line_and_live_tick_crosshair_persistence() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 8),
        compare_topics: vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")],
        view: MarketIndicesView::Grid,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        cfg,
        (1100.0, 760.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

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
    h.click(sx, sy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());

    let body_root = widget_ref(&h, &pane_id).root_view().chrome().body_root();
    let cmp_btn = find_visible_node_by_a11y_in(
        &h,
        body_root,
        accesskit::Role::Button,
        "Remove from compare",
    )
    .expect("inspector compare btn");
    let cmp_img = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && is_descendant(h.window(), n.id, cmp_btn) && n.kind == "Image")
        .expect("compare btn image");
    assert_eq!(
        h.window()
            .image_content(cmp_img.id)
            .expect("image content")
            .resource_id,
        IconName::LineChart.resource_id()
    );

    right_click(&mut h, sx, sy);
    h.pump_until_idle(40);
    let menu_node = widget_ref(&h, &pane_id)
        .root_view()
        .context_menu_node(h.window())
        .expect("context menu");
    let menu_cmp_item = find_visible_text_in(&h, menu_node, "Remove from compare")
        .and_then(|txt| h.window().parent(txt))
        .expect("context menu compare item");
    let menu_cmp_img = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && is_descendant(h.window(), n.id, menu_cmp_item) && n.kind == "Image")
        .expect("menu compare icon");
    assert_eq!(
        h.window()
            .image_content(menu_cmp_img.id)
            .expect("menu img")
            .resource_id,
        IconName::LineChart.resource_id()
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let (plot_r, overlay_node, base_builds_0) = {
        let body = widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .active_body()
            .expect("inspector body");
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
            .chart_content(overlay_node)
            .is_some_and(|c| !c.layers.is_empty())
    );

    for step in 1..=5_i64 {
        hub.publish_market_index_quote(make_quote(
            "NDX",
            19210.0 + step as f64,
            19000.0,
            true,
            DEFAULT_NOW_MS + step * 1_000,
        ));
        hub.publish_market_index_quote(make_quote(
            "SPX",
            5540.0,
            5500.0,
            true,
            DEFAULT_NOW_MS + step * 1_000,
        ));
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frame(16.6);
        let body = widget_ref(&h, &pane_id)
            .root_view()
            .inspector()
            .active_body()
            .expect("inspector body");
        assert_eq!(body.base_build_count(), base_builds_0);
        assert!(
            h.window()
                .chart_content(overlay_node)
                .is_some_and(|c| !c.layers.is_empty())
        );
    }

    for step in 1..=10_i64 {
        let ts_ms = DEFAULT_NOW_MS + 60_000 * step;
        let price = 5545.0 + step as f64 * 2.0;
        hub.publish_market_index_quote(make_quote("SPX", price, 5500.0, true, ts_ms));
        hub.publish_market_index_intraday(MarketIndexIntradaySeries {
            code: SmolStr::new_static("SPX"),
            prev_close_price: 5500.0,
            is_previous_session: false,
            points: {
                let mut pts = make_intraday(
                    "SPX",
                    5500.0,
                    DEFAULT_NOW_MS - 60 * 120_000,
                    40,
                    ((price - 5500.0) / 5500.0) * 100.0,
                    false,
                )
                .points;
                pts.push(MarketIndexIntradayPoint {
                    timestamp_ms: ts(ts_ms),
                    price,
                });
                pts
            },
        });
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frames(3, 16.6);
        assert!(
            h.window()
                .chart_content(overlay_node)
                .is_some_and(|c| !c.layers.is_empty()),
            "inspector overlay cleared on tick {step}"
        );
    }
    let base_builds_after = widget_ref(&h, &pane_id)
        .root_view()
        .inspector()
        .active_body()
        .expect("inspector body")
        .base_build_count();
    assert!(base_builds_after > base_builds_0);

    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);
    switch_view(&mut h, &pane_id, MarketIndicesView::Compare);

    let cmp = widget_ref(&h, &pane_id).root_view().compare();
    let cmp_plot_r = h.rect_of(cmp.plot_box_node());
    let cmp_overlay = cmp.overlay_chart_node();
    let cmp_builds_0 = cmp.base_build_count();
    h.hover(
        cmp_plot_r.origin.x.value() + cmp_plot_r.size.width.value() * 0.5,
        cmp_plot_r.origin.y.value() + cmp_plot_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        h.window()
            .chart_content(cmp_overlay)
            .is_some_and(|c| !c.layers.is_empty())
    );

    for step in 1..=5_i64 {
        hub.publish_market_index_quote(make_quote(
            "VIX",
            16.0 + step as f64 * 0.1,
            16.50,
            true,
            DEFAULT_NOW_MS + 700_000 + step * 1_000,
        ));
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frame(16.6);
        assert_eq!(
            widget_ref(&h, &pane_id)
                .root_view()
                .compare()
                .base_build_count(),
            cmp_builds_0
        );
        assert!(
            h.window()
                .chart_content(cmp_overlay)
                .is_some_and(|c| !c.layers.is_empty())
        );
    }

    for step in 1..=10_i64 {
        let ts_ms = DEFAULT_NOW_MS + 800_000 + 60_000 * step;
        let price = 5570.0 + step as f64 * 2.0;
        hub.publish_market_index_quote(make_quote("SPX", price, 5500.0, true, ts_ms));
        hub.publish_market_index_intraday(MarketIndexIntradaySeries {
            code: SmolStr::new_static("SPX"),
            prev_close_price: 5500.0,
            is_previous_session: false,
            points: {
                let mut pts = make_intraday(
                    "SPX",
                    5500.0,
                    DEFAULT_NOW_MS - 60 * 120_000,
                    40,
                    ((price - 5500.0) / 5500.0) * 100.0,
                    false,
                )
                .points;
                pts.push(MarketIndexIntradayPoint {
                    timestamp_ms: ts(ts_ms),
                    price,
                });
                pts
            },
        });
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frames(3, 16.6);
        assert!(
            h.window()
                .chart_content(cmp_overlay)
                .is_some_and(|c| !c.layers.is_empty()),
            "compare overlay cleared on tick {step}"
        );
    }
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .compare()
            .base_build_count()
            > cmp_builds_0
    );
}

#[test]
fn hover_card_geometry_no_clip_no_overlap_across_topic_switches() {
    let custom_cat = MarketIndicesCatalog {
        revision: 1,
        categories: vec![
            cat("americas", "Americas", "美洲"),
            cat("rates", "Rates & Macro", "利率与宏观"),
        ],
        indices: vec![
            def(
                "LONGIDX",
                "americas",
                "Global Diversified Equities & Sovereign Treasury Composite Benchmark",
                "全球多元化股票与主权国债综合基准指数",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                true,
            ),
            def(
                "US10Y",
                "rates",
                "US 10Y Yield",
                "美债10Y收益率",
                MarketIndexAssetClass::BondYield,
                3,
                Some("XCME"),
                Some("USD"),
                true,
            ),
        ],
    };

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    hub.state.write().market_indices_catalog = Ok(Some(custom_cat.clone()));
    hub.publish_market_index_quote(make_quote(
        "LONGIDX",
        18765.43,
        18000.0,
        true,
        DEFAULT_NOW_MS,
    ));
    hub.publish_market_index_quote(make_quote("US10Y", 4.250, 4.100, true, DEFAULT_NOW_MS));

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&custom_cat, 2),
        view: MarketIndicesView::Table,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "LONGIDX");

    let assert_card_clean = |harness: &widget::headless::harness::WidgetHarness,
                             expected_code: &str,
                             expected_price_substr: &str| {
        let preview_root = widget_ref(harness, &pane_id)
            .root_view()
            .preview_card()
            .root()
            .expect("visible preview card");
        let card_r = harness.rect_of(preview_root);
        let texts: Vec<_> = harness
            .dom_nodes()
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.width > 0.5
                    && n.height > 0.5
                    && is_descendant(harness.window(), n.id, preview_root)
                    && n.text.as_deref().is_some_and(|t| !t.is_empty())
            })
            .collect();
        assert!(
            texts
                .iter()
                .any(|n| n.text.as_deref() == Some(expected_code))
        );
        let price_n = texts
            .iter()
            .find(|n| {
                n.text
                    .as_deref()
                    .is_some_and(|t| t.contains(expected_price_substr))
            })
            .expect("price node in hover card");
        let pct_n = texts
            .iter()
            .find(|n| {
                n.text.as_deref().is_some_and(|t| {
                    (t.starts_with('+') || t.starts_with('-'))
                        && t.ends_with('%')
                        && n.id != price_n.id
                })
            })
            .expect("pct node in hover card");
        assert!(price_n.width >= 40.0, "price_n.width={}", price_n.width);
        assert!(pct_n.width >= 30.0, "pct_n.width={}", pct_n.width);

        for (i, a) in texts.iter().enumerate() {
            assert!(
                a.x >= card_r.origin.x.value() - 0.5
                    && a.x + a.width <= card_r.origin.x.value() + card_r.size.width.value() + 0.5
                    && a.y >= card_r.origin.y.value() - 0.5
                    && a.y + a.height <= card_r.origin.y.value() + card_r.size.height.value() + 0.5,
                "node {:?} clipped outside card_r={card_r:?}: ({}, {}, {}, {})",
                a.text,
                a.x,
                a.y,
                a.width,
                a.height
            );
            for b in texts.iter().skip(i + 1) {
                let ox = a.x.max(b.x) < (a.x + a.width).min(b.x + b.width) - 0.5;
                let oy = a.y.max(b.y) < (a.y + a.height).min(b.y + b.height) - 0.5;
                assert!(
                    !(ox && oy),
                    "overlap in hover card between {:?} and {:?}",
                    a.text,
                    b.text
                );
            }
        }
        assert_no_overlap(harness);
    };

    let tbl_slot = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    let eff_cat_h = effective_height(TableViewDom::CAT_HEADER_H_PX, 1.0);
    let eff_row_h = effective_height(TableViewDom::ROW_H_PX, 1.0);
    h.hover(
        tbl_slot.origin.x.value() + 160.0,
        tbl_slot.origin.y.value() + eff_cat_h + eff_row_h * 0.5,
    );
    h.pump_frames(15, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
    assert_card_clean(&h, "LONGIDX", "18,765.43");

    h.hover(
        tbl_slot.origin.x.value() + 160.0,
        tbl_slot.origin.y.value() + eff_cat_h * 2.0 + eff_row_h * 1.5,
    );
    h.pump_frames(15, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );
    assert_card_clean(&h, "US10Y", "4.250%");
}

#[test]
fn compare_borderless_chart_divider_and_sortable_movers_table() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 10),
        compare_topics: vec![SmolStr::new_static("SPX"), SmolStr::new_static("US10Y")],
        view: MarketIndicesView::Compare,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let cmp = widget_ref(&h, &pane_id).root_view().compare();
    let chart_card = cmp.chart_card_node();
    let chart_bg = h.window().visual_style(chart_card).map(|s| s.background);
    assert!(chart_bg.is_none_or(|c| c.alpha() <= 0.01));

    let chart_r = h.rect_of(chart_card);
    let div_r = h.rect_of(cmp.section_divider_node());
    let hdr_node = cmp.movers_header_row_node();
    let hdr_r = h.rect_of(hdr_node);
    assert!((div_r.size.height.value() - 1.0).abs() <= 0.5);
    assert!(div_r.origin.y.value() >= chart_r.origin.y.value() + chart_r.size.height.value() - 0.5);
    assert!(div_r.origin.y.value() + div_r.size.height.value() <= hdr_r.origin.y.value() + 0.5);

    let latest_hdr =
        find_visible_node_by_a11y_in(&h, hdr_node, accesskit::Role::ColumnHeader, "Latest")
            .expect("Latest header");
    h.click_node(latest_hdr);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h, &pane_id).engine().compare_sort(),
        Some(TableSort {
            column: SortColumn::Latest,
            direction: SortDirection::Desc,
        })
    );
    assert!(widget_ref(&h, &pane_id).config().sort.is_none());

    h.click_node(latest_hdr);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h, &pane_id).engine().compare_sort(),
        Some(TableSort {
            column: SortColumn::Latest,
            direction: SortDirection::Asc,
        })
    );
    assert!(widget_ref(&h, &pane_id).config().sort.is_none());

    h.click_node(latest_hdr);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h, &pane_id).engine().compare_sort(), None);
    assert!(widget_ref(&h, &pane_id).config().sort.is_none());

    let has_exact_header =
        |harness: &widget::headless::harness::WidgetHarness, label: &str| -> bool {
            harness.dom_nodes().into_iter().any(|n| {
                n.visible
                    && n.width > 0.5
                    && n.height > 0.5
                    && is_descendant(harness.window(), n.id, hdr_node)
                    && n.a11y_role == Some(accesskit::Role::ColumnHeader)
                    && n.a11y_label.as_deref() == Some(label)
            })
        };

    assert!(has_exact_header(&h, "Change"));
    assert!(has_exact_header(&h, "Status"));

    h.resize(560.0, 760.0);
    h.pump_until_idle(40);
    assert!(has_exact_header(&h, "Change"));
    assert!(!has_exact_header(&h, "Status"));

    h.resize(460.0, 760.0);
    h.pump_until_idle(40);
    assert!(!has_exact_header(&h, "Change"));
    assert!(!has_exact_header(&h, "Status"));
    assert!(has_exact_header(&h, "Index"));
    assert!(has_exact_header(&h, "Latest"));
    assert!(has_exact_header(&h, "Change %"));

    h.resize(1100.0, 760.0);
    h.pump_until_idle(40);
    let movers_vp = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_viewport_node();
    let ndx_node = find_visible_text_in(&h, movers_vp, "NDX").expect("NDX mover");
    let ndx_r = h.visual_rect_of(ndx_node);
    h.click(
        ndx_r.origin.x.value() + 10.0,
        ndx_r.origin.y.value() + ndx_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .config()
            .compare_topics
            .iter()
            .any(|c| c == "NDX")
    );
    h.click(
        ndx_r.origin.x.value() + 10.0,
        ndx_r.origin.y.value() + ndx_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(
        !widget_ref(&h, &pane_id)
            .config()
            .compare_topics
            .iter()
            .any(|c| c == "NDX")
    );

    let inspect_btn =
        find_visible_node_by_a11y_in(&h, movers_vp, accesskit::Role::Button, "Inspect")
            .expect("inspect btn");
    let ir = h.visual_rect_of(inspect_btn);
    h.click(
        ir.origin.x.value() + ir.size.width.value() * 0.5,
        ir.origin.y.value() + ir.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);

    let spx_r = h.visual_rect_of(find_visible_text_in(&h, movers_vp, "SPX").expect("SPX mover"));
    right_click(
        &mut h,
        spx_r.origin.x.value() + 10.0,
        spx_r.origin.y.value() + spx_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .is_context_menu_open(h.window())
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert_no_overlap(&h);
}
