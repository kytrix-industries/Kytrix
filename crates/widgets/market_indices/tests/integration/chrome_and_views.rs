use std::{sync::Arc, time::Duration};

use data_core::stream::StreamCloseReason;
use i18n::locale::Locale;
use kytrix_model::{
    domains::{MarketIndexAssetClass, MarketIndexQuote, MarketIndicesCatalog},
    memory::InMemoryKytrixHub,
};
use smol_str::SmolStr;
use ui::{
    canvas::CanvasLayer,
    color::Color,
    controls::icon::IconName,
    event::{KeyCode, Modifiers},
    math::{LogicalSize, ScaleFactor, px},
    style::FontFamilyRole,
    theme::{TextRole, Theme},
};
use widget::{
    contract::Widget,
    headless::assertions::{assert_contains_text, assert_not_contains_text},
};
use widget_market_indices::{
    clock::ManualMarketIndicesClock,
    config::{MarketIndicesConfig, MarketIndicesView},
    view::{
        compare::MOVER_ROW_H_PX,
        grid::{CARD_HEIGHT_PX, solve_grid_columns},
        table::{TableColumn, TableViewDom, TableWidthTier},
    },
    widget::ACTION_ADD_FEATURED,
};

use crate::fixtures::{
    DEFAULT_NOW_MS, assert_no_overlap, build_custom_calendar_state, cat, click_listbox_option, def,
    entitled_session, find_visible_node_by_a11y_in, find_visible_text_in, is_descendant,
    large_catalog, make_harness, make_intraday, make_quote, right_click, sample_catalog,
    seed_sample_quotes, selection_from_catalog, snapped_height, switch_view, ts, visible_texts_in,
    wait_catalog_ready, wait_quote_ready, widget_ref,
};

#[test]
fn chrome_header_toolbar_responsive_overflow_and_footer_contract() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 8),
        pinned: vec![SmolStr::new_static("SPX")],
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let tab_bar = widget_ref(&h, &pane_id).root_view().chrome().tab_bar();
    assert_eq!(tab_bar.tabs().len(), 4);

    let choose_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .choose_btn_node();
    let toolbar_root = widget_ref(&h, &pane_id).root_view().chrome().toolbar_root();
    let choose_r = h.rect_of(choose_btn);
    let search_r = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .chrome()
            .search_input()
            .root(),
    );
    assert!(choose_r.origin.x.value() < search_r.origin.x.value());
    assert!(choose_r.size.width.value() > 40.0);
    assert!(find_visible_text_in(&h, toolbar_root, "Choose indices").is_some());

    let overflow_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .overflow_btn_node();
    assert!(h.rect_of(overflow_btn).size.width.value() < 1.0);

    let footer_root = widget_ref(&h, &pane_id).root_view().chrome().footer_root();
    let footer_texts = visible_texts_in(&h, footer_root);
    assert!(footer_texts.iter().any(|t| t == "8/10 active"));
    assert!(!footer_texts.iter().any(|t| t.contains("Open")));
    assert!(
        !footer_texts
            .iter()
            .any(|t| { !t.starts_with("Top:") && !t.starts_with("Low:") && t.contains(':') })
    );
    assert!(!footer_texts.iter().any(|t| t.contains("/6")));
    assert!(footer_texts.iter().any(|t| t.starts_with("Top:")));
    assert!(footer_texts.iter().any(|t| t.starts_with("Low:")));

    let gainer_pill =
        find_visible_node_by_a11y_in(&h, footer_root, accesskit::Role::Button, "Top:")
            .expect("top gainer pill");
    h.click_node(gainer_pill);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).is_inspector_open());

    let collapse_btn =
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Collapse all")
            .expect("collapse_all btn");
    h.click_node(collapse_btn);
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .engine()
            .are_all_categories_collapsed()
    );
    assert!(
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Expand all")
            .is_some()
    );
    h.click_node(collapse_btn);
    h.pump_until_idle(40);
    assert!(
        !widget_ref(&h, &pane_id)
            .engine()
            .are_all_categories_collapsed()
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Heatmap);
    assert!(
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Collapse")
            .is_none()
    );
    assert!(
        find_visible_node_by_a11y_in(
            &h,
            toolbar_root,
            accesskit::Role::RadioGroup,
            "Group by category"
        )
        .is_some()
    );
    assert!(
        find_visible_node_by_a11y_in(
            &h,
            toolbar_root,
            accesskit::Role::RadioButton,
            "Group by category"
        )
        .is_some()
    );
    assert!(
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::RadioButton, "Flat list")
            .is_some()
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Compare);
    assert!(
        find_visible_node_by_a11y_in(
            &h,
            toolbar_root,
            accesskit::Role::RadioGroup,
            "Group by category"
        )
        .is_none()
    );
    assert!(
        find_visible_node_by_a11y_in(
            &h,
            toolbar_root,
            accesskit::Role::RadioButton,
            "Group by category"
        )
        .is_none()
    );
    assert!(
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Collapse")
            .is_none()
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Grid);

    h.resize(420.0, 760.0);
    h.pump_until_idle(40);
    assert!(h.rect_of(overflow_btn).size.width.value() > 16.0);
    h.click_node(overflow_btn);
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .chrome()
            .is_overflow_open()
    );
    assert_contains_text(h.window(), "Market status");

    h.resize(400.0, 760.0);
    h.pump_until_idle(40);
    assert!(h.rect_of(choose_btn).size.width.value() <= 30.0);
    assert!(find_visible_text_in(&h, toolbar_root, "Choose indices").is_none());
    let narrow_footer = visible_texts_in(&h, footer_root);
    assert!(!narrow_footer.iter().any(|t| t.starts_with("Top:")));
    assert!(!narrow_footer.iter().any(|t| t.starts_with("Low:")));

    h.resize(820.0, 760.0);
    h.pump_until_idle(40);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .chrome()
            .is_overflow_open()
    );
    assert!(h.rect_of(overflow_btn).size.width.value() < 1.0);
    assert!(h.rect_of(choose_btn).size.width.value() > 40.0);
    assert_no_overlap(&h);
}

#[test]
fn status_and_direction_filters_and_breadth_exclusions() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(4)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let mut cfg = MarketIndicesConfig {
        selection: vec![
            cat.indices[0].clone(),
            cat.indices[3].clone(),
            cat.indices[4].clone(),
            cat.indices[5].clone(),
            cat.indices[6].clone(),
            cat.indices[7].clone(),
        ]
        .into_iter()
        .map(|d| widget_market_indices::config::SelectedIndexEntry {
            code: d.code,
            name: d.name,
        })
        .collect(),
        pinned: vec![SmolStr::new_static("SPX")],
        ..MarketIndicesConfig::default()
    };
    cfg.validate();

    hub.publish_market_index_quote(make_quote("SPX", 5540.0, 5500.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("SX5E", 4950.0, 5000.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("N225", 38900.0, 38800.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("US10Y", 4.250, 4.100, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("DE10Y", 2.500, 2.400, true, DEFAULT_NOW_MS));

    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let breadth = widget_ref(&h, &pane_id).engine().breadth().clone();
    assert_eq!(breadth.active_count, 4);
    assert_eq!(breadth.overflow_count, 2);
    assert_eq!(breadth.up, 2);
    assert_eq!(breadth.down, 1);
    assert_eq!(breadth.flat, 0);

    let toolbar_root = widget_ref(&h, &pane_id).root_view().chrome().toolbar_root();
    let status_btn = find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::ComboBox, "")
        .expect("category combo");
    let _ = status_btn;

    let combos: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.width > 1.0
                && crate::fixtures::is_descendant(h.window(), n.id, toolbar_root)
                && n.a11y_role == Some(accesskit::Role::ComboBox)
        })
        .collect();
    assert_eq!(combos.len(), 3);

    h.click_node(combos[1].id);
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Extended / Lunch");
    let vis_ext = &widget_ref(&h, &pane_id).engine().projection().visible_items;
    assert_eq!(vis_ext.len(), 1);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .engine()
            .topic(vis_ext[0])
            .unwrap()
            .code,
        "N225"
    );

    h.click_node(combos[1].id);
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Closed");
    let vis_closed = &widget_ref(&h, &pane_id).engine().projection().visible_items;
    assert_eq!(vis_closed.len(), 1);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .engine()
            .topic(vis_closed[0])
            .unwrap()
            .code,
        "HSI"
    );
    assert_contains_text(h.window(), "--");
    assert_not_contains_text(h.window(), "0.00%");

    h.click_node(combos[1].id);
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Open");
    assert_eq!(
        widget_ref(&h, &pane_id)
            .engine()
            .projection()
            .visible_items
            .len(),
        4
    );

    h.click_node(combos[2].id);
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Down");
    let vis_down = &widget_ref(&h, &pane_id).engine().projection().visible_items;
    assert_eq!(vis_down.len(), 1);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .engine()
            .topic(vis_down[0])
            .unwrap()
            .code,
        "SX5E"
    );

    let reset_btn =
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Reset filters")
            .expect("reset btn");
    h.click_node(reset_btn);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h, &pane_id)
            .engine()
            .projection()
            .visible_items
            .len(),
        6
    );
}

#[test]
fn bond_yield_bps_negative_yield_calendar_precedence_and_disconnect_retry() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, true));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let mut cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 8),
        view: MarketIndicesView::Table,
        ..MarketIndicesConfig::default()
    };
    cfg.validate();

    hub.publish_market_index_quote(make_quote("SPX", 5540.0, 5500.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("DE10Y", -0.150, -0.200, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("US10Y", 4.250, 4.100, true, DEFAULT_NOW_MS));

    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        cfg,
        (1100.0, 760.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "DE10Y");

    assert_contains_text(h.window(), "-0.150%");
    assert_contains_text(h.window(), "+5.0 bps");
    assert_contains_text(h.window(), "+15.0 bps");

    let spx_sess = widget_ref(&h, &pane_id)
        .engine()
        .topic_by_code("SPX")
        .expect("spx")
        .session
        .status;
    assert_eq!(spx_sess, kytrix_model::calendar::MarketSessionKind::Closed);

    let old_tokens: Vec<_> = hub
        .state
        .read()
        .index_producers
        .iter()
        .map(|s| s.producer.cancel_token())
        .collect();
    for sub in &hub.state.read().index_producers {
        sub.producer.mark_gap();
    }
    h.pump_until(Duration::from_secs(2), |_| {
        old_tokens.iter().all(|t| t.is_cancelled())
            && hub
                .state
                .read()
                .index_producers
                .iter()
                .any(|s| !s.producer.is_closed())
    });
    hub.publish_market_index_quote(make_quote(
        "SPX",
        5560.0,
        5500.0,
        true,
        DEFAULT_NOW_MS + 1_000,
    ));
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("SPX")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 5560.0).abs() < 1e-6)
    });
    assert_contains_text(h.window(), "5,560.00");

    for sub in hub.state.write().index_producers.drain(..) {
        sub.producer.close(StreamCloseReason::Disconnected);
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(h.window(), "5,560.00");
    assert_contains_text(h.window(), "Retry");

    h.click_text("Retry");
    h.pump_until(Duration::from_secs(2), |harness| {
        !harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    hub.publish_market_index_quote(make_quote(
        "SPX",
        5575.0,
        5500.0,
        true,
        DEFAULT_NOW_MS + 2_000,
    ));
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("5,575.00"))
    });
}

#[test]
fn empty_selection_add_featured_and_4k_256_items_all_views_and_ui_gates() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(256)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(256);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        MarketIndicesConfig::default(),
        (1920.0, 2160.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    assert_contains_text(
        h.window(),
        "Select indices to start monitoring global markets.",
    );

    h.trigger_surface_action(&pane_id, ACTION_ADD_FEATURED);
    h.pump_until(Duration::from_secs(2), |harness| {
        !harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Add Featured Core Indices"))
    });
    assert!(
        !widget_ref(&h, &pane_id)
            .engine()
            .config
            .selection
            .is_empty()
    );

    let hub2 = Arc::new(InMemoryKytrixHub::new());
    hub2.set_entitlements(Some(entitled_session(256)));
    hub2.set_market_calendar(build_custom_calendar_state(2, false));
    hub2.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    for (i, d) in cat.indices.iter().enumerate() {
        let base = 100.0 + i as f64;
        let last = base + ((i % 7) as f64 - 3.0) * 0.5;
        hub2.publish_market_index_quote(make_quote(
            &d.code,
            last,
            base,
            i % 2 == 0,
            DEFAULT_NOW_MS,
        ));
        hub2.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 3_600_000,
            24,
            ((last - base) / base) * 100.0,
            false,
        ));
    }

    let cfg_256 = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 256),
        compare_topics: vec![
            SmolStr::new_static("IDX0000"),
            SmolStr::new_static("IDX0001"),
            SmolStr::new_static("IDX0002"),
        ],
        ..MarketIndicesConfig::default()
    };
    let clock2 = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h2, pane2) = make_harness(hub2, clock2, cfg_256, (1920.0, 2160.0), Some("acct_1"));
    wait_catalog_ready(&mut h2, &pane2);
    wait_quote_ready(&mut h2, &pane2, "IDX0000");

    assert!(
        widget_ref(&h2, &pane2)
            .root_view()
            .grid()
            .mounted_card_slots()
            >= 60
    );
    assert_no_overlap(&h2);

    switch_view(&mut h2, &pane2, MarketIndicesView::Table);
    assert!(
        widget_ref(&h2, &pane2)
            .root_view()
            .table()
            .mounted_row_slots()
            >= 40
    );
    assert_no_overlap(&h2);

    switch_view(&mut h2, &pane2, MarketIndicesView::Heatmap);
    assert_eq!(
        widget_ref(&h2, &pane2)
            .root_view()
            .heatmap()
            .treemap_items()
            .len(),
        256
    );
    assert_eq!(
        widget_ref(&h2, &pane2)
            .root_view()
            .heatmap()
            .treemap_groups()
            .len(),
        4
    );
    assert_no_overlap(&h2);

    switch_view(&mut h2, &pane2, MarketIndicesView::Compare);
    assert_no_overlap(&h2);

    h2.set_language(Locale::ZhCn);
    assert_contains_text(h2.window(), "已订阅 256/256");
    h2.set_language(Locale::En);
    h2.run_standard_ui_gates();
}

#[test]
fn rapid_stream_gap_burst_disconnect_has_content_banner_and_retry_recovery() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        view: MarketIndicesView::Table,
        ..MarketIndicesConfig::default()
    };
    hub.publish_market_index_quote(make_quote("SPX", 5540.0, 5500.0, true, DEFAULT_NOW_MS));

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
    assert_contains_text(h.window(), "5,540.00");

    for step in 1..=5_i64 {
        let old_tokens: Vec<_> = hub
            .state
            .read()
            .index_producers
            .iter()
            .map(|s| s.producer.cancel_token())
            .collect();
        for sub in &hub.state.read().index_producers {
            sub.producer.mark_gap();
        }
        h.pump_until(Duration::from_secs(2), |_| {
            let state = hub.state.read();
            old_tokens.iter().all(|t| t.is_cancelled())
                && state
                    .index_producers
                    .iter()
                    .any(|s| !s.producer.is_closed())
        });
        let price = 5540.0 + step as f64 * 5.0;
        hub.publish_market_index_quote(make_quote(
            "SPX",
            price,
            5500.0,
            true,
            DEFAULT_NOW_MS + step * 1_000,
        ));
        h.pump_until(Duration::from_secs(2), |harness| {
            widget_ref(harness, &pane_id)
                .engine()
                .topic_by_code("SPX")
                .and_then(|t| t.quote)
                .is_some_and(|q| (q.last_price - price).abs() < 1e-6)
        });
        assert!(!h.visible_texts().iter().any(|t| t.contains("Retry")));
    }
    assert_contains_text(h.window(), "5,565.00");

    for sub in hub.state.write().index_producers.drain(..) {
        sub.producer.close(StreamCloseReason::Disconnected);
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    assert_contains_text(h.window(), "5,565.00");
    assert_contains_text(h.window(), "Retry");

    h.click_text("Retry");
    h.pump_until(Duration::from_secs(2), |harness| {
        !harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    hub.publish_market_index_quote(make_quote(
        "SPX",
        5590.0,
        5500.0,
        true,
        DEFAULT_NOW_MS + 10_000,
    ));
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("5,590.00"))
    });

    let old_tokens: Vec<_> = hub
        .state
        .read()
        .index_producers
        .iter()
        .map(|s| s.producer.cancel_token())
        .collect();
    for sub in &hub.state.read().index_producers {
        sub.producer.mark_gap();
    }
    h.pump_until(Duration::from_secs(2), |_| {
        old_tokens.iter().all(|t| t.is_cancelled())
            && hub
                .state
                .read()
                .index_producers
                .iter()
                .any(|s| !s.producer.is_closed())
    });
    hub.publish_market_index_quote(make_quote(
        "SPX",
        5605.0,
        5500.0,
        true,
        DEFAULT_NOW_MS + 11_000,
    ));
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("5,605.00"))
    });
}

#[test]
fn minimum_320x200_pane_all_views_toolbar_and_footer_no_overflow() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 8),
        compare_topics: vec![SmolStr::new_static("SPX"), SmolStr::new_static("US10Y")],
        view: MarketIndicesView::Grid,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (320.0, 200.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    for view in [
        MarketIndicesView::Grid,
        MarketIndicesView::Table,
        MarketIndicesView::Heatmap,
        MarketIndicesView::Compare,
    ] {
        switch_view(&mut h, &pane_id, view);
        let toolbar_r = h.rect_of(widget_ref(&h, &pane_id).root_view().chrome().toolbar_root());
        let overflow_r = h.rect_of(
            widget_ref(&h, &pane_id)
                .root_view()
                .chrome()
                .overflow_btn_node(),
        );
        assert!(
            overflow_r.origin.x.value() + overflow_r.size.width.value()
                <= toolbar_r.origin.x.value() + toolbar_r.size.width.value() + 1.0,
            "overflow button clipped in {view:?} at 320x200: overflow_r={overflow_r:?} toolbar_r={toolbar_r:?}"
        );
        assert_no_overlap(&h);
    }
}

fn child_image_resource(
    h: &widget::headless::harness::WidgetHarness,
    parent: ui::tree::NodeId,
) -> ui::resources::ResourceId {
    let img = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && is_descendant(h.window(), n.id, parent) && n.kind == "Image")
        .expect("visible child image");
    h.window()
        .image_content(img.id)
        .expect("image content")
        .resource_id
}

#[test]
fn toolbar_grouping_segmented_and_collapse_icons_verified() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 8),
        view: MarketIndicesView::Grid,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let toolbar_root = widget_ref(&h, &pane_id).root_view().chrome().toolbar_root();
    let grouped_btn = find_visible_node_by_a11y_in(
        &h,
        toolbar_root,
        accesskit::Role::RadioButton,
        "Group by category",
    )
    .expect("grouped radio button");
    let flat_btn =
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::RadioButton, "Flat list")
            .expect("flat radio button");
    assert_eq!(
        child_image_resource(&h, grouped_btn),
        IconName::ListDashes.resource_id()
    );
    assert_eq!(
        child_image_resource(&h, flat_btn),
        IconName::List.resource_id()
    );

    let collapse_btn =
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Collapse all")
            .expect("collapse button");
    assert_eq!(
        child_image_resource(&h, collapse_btn),
        IconName::ArrowsInLineVertical.resource_id()
    );

    h.click_node(flat_btn);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).config().group_by_category);
    assert!(
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Collapse")
            .is_none()
    );

    h.click_node(grouped_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).config().group_by_category);
    let collapse_btn2 =
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Collapse all")
            .expect("collapse button restored");
    assert_eq!(
        child_image_resource(&h, collapse_btn2),
        IconName::ArrowsInLineVertical.resource_id()
    );

    h.click_node(collapse_btn2);
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .engine()
            .are_all_categories_collapsed()
    );
    let expand_btn =
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Expand all")
            .expect("expand button");
    assert_eq!(
        child_image_resource(&h, expand_btn),
        IconName::ArrowsOutLineVertical.resource_id()
    );

    h.click_node(expand_btn);
    h.pump_until_idle(40);
    assert!(
        !widget_ref(&h, &pane_id)
            .engine()
            .are_all_categories_collapsed()
    );
    assert_eq!(
        child_image_resource(&h, collapse_btn2),
        IconName::ArrowsInLineVertical.resource_id()
    );

    h.resize(420.0, 760.0);
    h.pump_until_idle(40);
    let overflow_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .overflow_btn_node();
    h.click_node(overflow_btn);
    h.pump_until_idle(40);
    let portal = h.window().portal_root();
    let group_switch =
        find_visible_node_by_a11y_in(&h, portal, accesskit::Role::Switch, "Group by category")
            .expect("overflow group switch");
    let pop_collapse_btn =
        find_visible_node_by_a11y_in(&h, portal, accesskit::Role::Button, "Collapse all")
            .expect("overflow collapse button");
    assert_eq!(
        child_image_resource(&h, pop_collapse_btn),
        IconName::ArrowsInLineVertical.resource_id()
    );
    h.click_node(pop_collapse_btn);
    h.pump_until_idle(40);
    assert!(
        widget_ref(&h, &pane_id)
            .engine()
            .are_all_categories_collapsed()
    );
    assert_eq!(
        child_image_resource(&h, pop_collapse_btn),
        IconName::ArrowsOutLineVertical.resource_id()
    );
    h.click_node(pop_collapse_btn);
    h.pump_until_idle(40);

    h.click_node(group_switch);
    h.pump_until_idle(80);
    assert!(!widget_ref(&h, &pane_id).config().group_by_category);
    h.click_node(group_switch);
    h.pump_until_idle(80);
    assert!(widget_ref(&h, &pane_id).config().group_by_category);
    assert_no_overlap(&h);
}

#[test]
fn grid_card_layout_always_visible_handle_swapped_code_name_right_aligned_and_category_no_ellipsis()
{
    let long_cat_en_1 = "Americas Broad Equity & Sector Benchmarks";
    let long_cat_zh_1 = "美洲宽基股票与行业基准指数集合";
    let long_cat_en_2 = "Global Sovereign & Corporate Fixed Income Benchmarks";
    let long_cat_zh_2 = "全球主权与企业固定收益基准指数";
    let mut indices = Vec::new();
    for i in 0..16 {
        let code = format!("EQ{i:02}");
        let en = format!("Equity Benchmark {i:02}");
        let zh = format!("股票基准{i:02}");
        indices.push(def(
            &code,
            "americas_long",
            &en,
            &zh,
            MarketIndexAssetClass::EquityIndex,
            2,
            Some("XNYS"),
            Some("USD"),
            i < 2,
        ));
    }
    for i in 0..8 {
        let code = format!("RT{i:02}");
        let en = format!("Treasury Yield Benchmark {i:02}");
        let zh = format!("国债收益率基准{i:02}");
        indices.push(def(
            &code,
            "rates_long",
            &en,
            &zh,
            MarketIndexAssetClass::BondYield,
            3,
            Some("XCME"),
            Some("USD"),
            false,
        ));
    }
    let custom_cat = MarketIndicesCatalog {
        revision: 1,
        categories: vec![
            cat("americas_long", long_cat_en_1, long_cat_zh_1),
            cat("rates_long", long_cat_en_2, long_cat_zh_2),
        ],
        indices: indices.clone(),
    };

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(64)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    hub.state.write().market_indices_catalog = Ok(Some(custom_cat.clone()));
    for (i, d) in indices.iter().enumerate() {
        let (last, prev) = if d.asset_class == MarketIndexAssetClass::BondYield {
            (4.10 + (i as f64) * 0.05, 4.00)
        } else if i % 2 == 0 {
            (10020.0, 10000.0)
        } else {
            (11234.56, 10000.0)
        };
        hub.publish_market_index_quote(make_quote(&d.code, last, prev, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            prev,
            DEFAULT_NOW_MS - 3_600_000,
            24,
            ((last - prev) / prev) * 100.0,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&custom_cat, 24),
        view: MarketIndicesView::Grid,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (980.0, 480.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "EQ00");

    let vp = widget_ref(&h, &pane_id).root_view().grid().viewport();
    let handles_rest: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.width > 0.5
                && is_descendant(h.window(), n.id, vp)
                && n.kind == "Image"
                && h.window()
                    .image_content(n.id)
                    .is_some_and(|c| c.resource_id == IconName::DotsSixVertical.resource_id())
        })
        .collect();
    assert!(handles_rest.len() >= 4);
    for hn in &handles_rest {
        let handle_box = h.window().parent(hn.id).expect("drag handle box");
        let box_r = h.rect_of(handle_box);
        assert!(box_r.size.width.value() >= 10.0);
        assert!(
            h.window()
                .visual_style(handle_box)
                .map_or(1.0, |s| s.opacity)
                >= 0.99
        );
    }

    let vp_r = h.rect_of(vp);
    let r0 = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("card 0");
    h.hover(
        vp_r.origin.x.value() + r0.origin.x.value() + 30.0,
        vp_r.origin.y.value() + r0.origin.y.value() + 30.0,
    );
    h.pump_frames(4, 16.6);
    h.hover(2.0, 2.0);
    h.pump_frames(4, 16.6);
    let handles_after_leave = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.width > 0.5
                && is_descendant(h.window(), n.id, vp)
                && n.kind == "Image"
                && h.window()
                    .image_content(n.id)
                    .is_some_and(|c| c.resource_id == IconName::DotsSixVertical.resource_id())
        })
        .count();
    assert_eq!(handles_after_leave, handles_rest.len());

    let mut checked_cards = 0usize;
    let nodes = h.dom_nodes();
    for card_btn in nodes.iter().filter(|n| {
        n.visible
            && n.width > 120.0
            && n.height >= CARD_HEIGHT_PX - 2.0
            && is_descendant(h.window(), n.id, vp)
            && n.a11y_role == Some(accesskit::Role::Button)
    }) {
        let texts: Vec<_> = nodes
            .iter()
            .filter(|n| n.visible && is_descendant(h.window(), n.id, card_btn.id))
            .filter(|n| n.text.as_deref().is_some_and(|t| !t.is_empty()))
            .collect();
        let code_n = texts
            .iter()
            .find(|n| {
                n.text
                    .as_deref()
                    .is_some_and(|t| t.starts_with("EQ") || t.starts_with("RT"))
            })
            .expect("code node");
        let name_n = texts
            .iter()
            .find(|n| n.text.as_deref().is_some_and(|t| t.contains("Benchmark")))
            .expect("name node");
        assert!(
            code_n.y < name_n.y,
            "expected code above name: code_y={} name_y={}",
            code_n.y,
            name_n.y
        );

        let pct_n = texts
            .iter()
            .find(|n| {
                n.text
                    .as_deref()
                    .is_some_and(|t| (t.starts_with('+') || t.starts_with('-')) && t.ends_with('%'))
            })
            .expect("pct node");
        let delta_n = texts
            .iter()
            .find(|n| {
                n.text.as_deref().is_some_and(|t| {
                    (t.starts_with('+') || t.starts_with('-'))
                        && !t.ends_with('%')
                        && n.id != pct_n.id
                })
            })
            .expect("delta node");
        let pct_right = pct_n.x + pct_n.width;
        let delta_right = delta_n.x + delta_n.width;
        assert!(
            (pct_right - delta_right).abs() <= 1.0,
            "pct_right={pct_right} delta_right={delta_right}"
        );
        checked_cards += 1;
    }
    assert!(checked_cards >= 4);

    let assert_headers_no_clip = |harness: &widget::headless::harness::WidgetHarness,
                                  expected_title: &str| {
        let all = harness.dom_nodes();
        let title_n = all
            .iter()
            .find(|n| {
                n.visible
                    && is_descendant(harness.window(), n.id, vp)
                    && n.text.as_deref() == Some(expected_title)
            })
            .unwrap_or_else(|| panic!("missing header {expected_title}"));
        let hdr_btn = all
            .iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && is_descendant(harness.window(), n.id, vp)
                    && is_descendant(harness.window(), title_n.id, n.id)
            })
            .expect("header button");
        let count_n = all
            .iter()
            .find(|n| {
                n.visible
                    && is_descendant(harness.window(), n.id, hdr_btn.id)
                    && n.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with('(') && t.ends_with(')'))
            })
            .expect("count node");
        assert!(title_n.x + title_n.width <= count_n.x + 0.5);
        assert!(count_n.x + count_n.width <= hdr_btn.x + hdr_btn.width + 0.5);
    };

    assert_headers_no_clip(&h, long_cat_en_1);
    for _ in 0..4 {
        h.wheel_px(
            vp_r.origin.x.value() + 100.0,
            vp_r.origin.y.value() + 100.0,
            0.0,
            180.0,
            Modifiers::empty(),
        );
    }
    h.pump_until_idle(80);
    assert_headers_no_clip(&h, long_cat_en_2);
    for _ in 0..6 {
        h.wheel_px(
            vp_r.origin.x.value() + 100.0,
            vp_r.origin.y.value() + 100.0,
            0.0,
            -180.0,
            Modifiers::empty(),
        );
    }
    h.pump_until_idle(80);
    assert_headers_no_clip(&h, long_cat_en_1);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_headers_no_clip(&h, long_cat_zh_1);
    h.set_language(Locale::En);
    h.pump_until_idle(40);

    switch_view(&mut h, &pane_id, MarketIndicesView::Table);
    h.click_a11y(accesskit::Role::ColumnHeader, "Latest");
    h.pump_until_idle(40);
    switch_view(&mut h, &pane_id, MarketIndicesView::Grid);
    let handles_sorted = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.width > 0.5
                && is_descendant(h.window(), n.id, vp)
                && n.kind == "Image"
                && h.window()
                    .image_content(n.id)
                    .is_some_and(|c| c.resource_id == IconName::DotsSixVertical.resource_id())
        })
        .count();
    assert_eq!(handles_sorted, 0);
    assert_no_overlap(&h);
}

#[test]
fn grid_bounded_fluid_hysteresis_and_maximize_restore_zero_lag_zero_overlap() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(64)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(32);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let last = base * 1.015;
        hub.publish_market_index_quote(make_quote(&d.code, last, base, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 3_600_000,
            24,
            1.5,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 32),
        view: MarketIndicesView::Grid,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (600.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX0000");

    let count_cols = |harness: &widget::headless::harness::WidgetHarness| -> (usize, f32) {
        let grid = widget_ref(harness, &pane_id).root_view().grid();
        let mut xs = Vec::new();
        let mut max_w = 0.0_f32;
        for i in 0..32 {
            if let Some(r) = grid.item_rect(i) {
                max_w = max_w.max(r.size.width.value());
                let x = r.origin.x.value();
                if !xs.iter().any(|&px_x: &f32| (px_x - x).abs() < 1.0) {
                    xs.push(x);
                }
            }
        }
        (xs.len(), max_w)
    };

    h.resize(600.0, 760.0);
    h.pump_until_idle(40);
    let (cols_600, _) = count_cols(&h);
    assert_eq!(cols_600, 3);

    h.resize(800.0, 760.0);
    h.pump_until_idle(40);
    let (cols_800_up, _) = count_cols(&h);
    assert_eq!(cols_800_up, 3);

    h.resize(1200.0, 760.0);
    h.pump_until_idle(40);
    let (cols_1200, _) = count_cols(&h);
    assert!(cols_1200 >= 4);

    h.resize(800.0, 760.0);
    h.pump_until_idle(40);
    let (cols_800_down, _) = count_cols(&h);
    assert_eq!(cols_800_down, 4);

    for w in [
        320.0_f32, 420.0, 600.0, 800.0, 1200.0, 1920.0, 1200.0, 800.0, 600.0, 420.0, 320.0,
    ] {
        h.resize(w, 760.0);
        h.pump_until_idle(40);
        let (_, max_w) = count_cols(&h);
        assert!(max_w <= 260.5, "w={w} max_w={max_w}");
        assert_no_overlap(&h);
    }

    let (_, _expected_1col) = solve_grid_columns(304.0, 1);

    let assert_frame1_clean = |harness: &widget::headless::harness::WidgetHarness, label: &str| {
        let grid = widget_ref(harness, &pane_id).root_view().grid();
        let vp = grid.viewport();
        let vp_r = harness.rect_of(vp);
        let nodes = harness.dom_nodes();
        let card_rects: Vec<_> = nodes
            .iter()
            .filter(|n| {
                n.visible
                    && n.width > 80.0
                    && (n.height - CARD_HEIGHT_PX).abs() <= 2.0
                    && is_descendant(harness.window(), n.id, vp)
                    && n.a11y_role == Some(accesskit::Role::Button)
            })
            .map(|n| (n.x, n.y, n.x + n.width, n.y + n.height))
            .collect();
        assert!(!card_rects.is_empty(), "{label}: no visible cards");
        for (i, &(ax0, ay0, ax1, ay1)) in card_rects.iter().enumerate() {
            assert!(
                ax0 >= vp_r.origin.x.value() - 0.5
                    && ax1 <= vp_r.origin.x.value() + vp_r.size.width.value() + 0.5,
                "{label}: card {i} outside viewport: [{ax0}, {ax1}] vs [{}, {}]",
                vp_r.origin.x.value(),
                vp_r.origin.x.value() + vp_r.size.width.value()
            );
            for (j, &(bx0, by0, bx1, by1)) in card_rects.iter().enumerate().skip(i + 1) {
                let overlap_x = ax0.max(bx0) < ax1.min(bx1) - 0.5;
                let overlap_y = ay0.max(by0) < ay1.min(by1) - 0.5;
                assert!(
                    !(overlap_x && overlap_y),
                    "{label}: card overlap {i}=({ax0},{ay0},{ax1},{ay1}) {j}=({bx0},{by0},{bx1},{by1})"
                );
            }
        }
        let mut spark_lines = 0usize;
        for (card_root, spark_node) in grid.visible_sparkline_nodes() {
            let card_r = harness.visual_rect_of(card_root);
            let spark_r = harness.visual_rect_of(spark_node);
            let Some(chart) = harness.window().canvas_content(spark_node) else {
                continue;
            };
            for layer in &chart.layers {
                if let CanvasLayer::Polyline(poly) = layer
                    && poly.dash.is_none()
                    && !poly.points.is_empty()
                {
                    let mut min_x = f32::INFINITY;
                    let mut max_x = f32::NEG_INFINITY;
                    let mut min_y = f32::INFINITY;
                    let mut max_y = f32::NEG_INFINITY;
                    for pt in &poly.points {
                        let sx = spark_r.origin.x.value() + pt.x.0;
                        let sy = spark_r.origin.y.value() + pt.y.0;
                        min_x = min_x.min(sx);
                        max_x = max_x.max(sx);
                        min_y = min_y.min(sy);
                        max_y = max_y.max(sy);
                    }
                    let cx0 = card_r.origin.x.value();
                    let cy0 = card_r.origin.y.value();
                    let cx1 = cx0 + card_r.size.width.value();
                    let cy1 = cy0 + card_r.size.height.value();
                    assert!(
                        min_x >= cx0 - 0.5
                            && max_x <= cx1 + 0.5
                            && min_y >= cy0 - 0.5
                            && max_y <= cy1 + 0.5,
                        "{label}: orphan sparkline bounds ({min_x}..{max_x}, {min_y}..{max_y})"
                    );
                    spark_lines += 1;
                }
            }
        }
        assert_eq!(spark_lines, card_rects.len(), "{label}: sparkline count");
    };

    h.resize(1920.0, 1080.0);
    h.pump_until_idle(40);
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(920.0), px(640.0)),
        ScaleFactor::ONE,
    );
    h.pump_frame(16.6);
    assert_frame1_clean(&h, "maximize_to_restore_frame1");
    h.pump_until_idle(40);

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1920.0), px(1080.0)),
        ScaleFactor::ONE,
    );
    h.pump_frame(16.6);
    assert_frame1_clean(&h, "restore_to_maximize_frame1");
}

#[test]
fn table_multi_dpi_vertical_centering_and_zero_overlay_drift() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(64)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(24);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let last = base * 1.012;
        hub.publish_market_index_quote(make_quote(&d.code, last, base, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 3_600_000,
            24,
            1.2,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 24),
        view: MarketIndicesView::Table,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 640.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX0000");

    for dpr in [1.0_f32, 1.25, 1.5, 2.0] {
        h.headless.resize_window(
            h.win,
            LogicalSize::new(px(1100.0), px(640.0)),
            ScaleFactor::new(dpr),
        );
        h.pump_until_idle(40);
        let eff_row_h = snapped_height(TableViewDom::ROW_H_PX, dpr);

        let table = widget_ref(&h, &pane_id).root_view().table();
        let slot = table.table_slot();
        let slot_r = h.rect_of(slot);
        h.wheel_px(
            slot_r.origin.x.value() + 200.0,
            slot_r.origin.y.value() + 180.0,
            0.0,
            140.0,
            Modifiers::empty(),
        );
        h.pump_until_idle(80);

        let nodes = h.dom_nodes();
        let mut item_rows: Vec<(ui::tree::NodeId, f32, f32)> = nodes
            .iter()
            .filter(|n| {
                n.visible
                    && n.width > 200.0
                    && (n.height - eff_row_h).abs() <= 1.5
                    && is_descendant(h.window(), n.id, slot)
                    && n.a11y_role == Some(accesskit::Role::ListItem)
            })
            .filter_map(|n| {
                let vr = h.visual_rect_of(n.id);
                let vy = vr.origin.y.value();
                let vh = vr.size.height.value();
                (vy >= slot_r.origin.y.value() + 0.5
                    && vy + vh <= slot_r.origin.y.value() + slot_r.size.height.value() - 0.5)
                    .then_some((n.id, vy, vh))
            })
            .collect();
        item_rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert!(item_rows.len() >= 4, "dpr={dpr} too few visible item rows");

        let (_, target_y, target_h) = item_rows[item_rows.len() / 2];
        let target_cy = target_y + target_h * 0.5;
        h.hover(slot_r.origin.x.value() + 160.0, target_cy);
        h.pump_frames(4, 16.6);

        let drag_handle = widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .hover_drag_handle_node();
        let handle_r = h.visual_rect_of(drag_handle);
        let handle_cy = handle_r.origin.y.value() + handle_r.size.height.value() * 0.5;
        assert!(
            (handle_cy - target_cy).abs() <= 1.0,
            "dpr={dpr} handle_cy={handle_cy} target_cy={target_cy}"
        );

        let veil_node = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                if !is_descendant(h.window(), n.id, slot) {
                    return false;
                }
                let m = h.window().node_motion(n.id);
                m.opacity == Some(1.0)
                    && m.rect_h.unwrap_or(0.0) > 20.0
                    && h.window()
                        .visual_style(n.id)
                        .is_some_and(|s| s.background.alpha() > 0.01 && s.background.alpha() < 0.2)
            })
            .expect("visible hover veil")
            .id;
        let veil_m = h.window().node_motion(veil_node);
        let veil_y = veil_m.rect_y.expect("veil rect_y");
        let veil_h = veil_m.rect_h.expect("veil rect_h");
        assert!(
            (veil_y - target_y).abs() <= 1.0 && (veil_h - target_h).abs() <= 1.0,
            "dpr={dpr} veil=({veil_y}, {veil_h}) row=({target_y}, {target_h})"
        );

        let nodes_after = h.dom_nodes();
        let table_ref = widget_ref(&h, &pane_id).root_view().table();
        for &(row_id, row_y, row_h) in &item_rows {
            let row_cy = row_y + row_h * 0.5;
            let row_slot = table_ref.slot_for_row_node(row_id);
            let hl_nodes = row_slot.map(|s| (s.high_lbl(), s.low_lbl()));
            for n in nodes_after.iter().filter(|n| {
                n.visible
                    && n.width > 1.0
                    && n.height > 1.0
                    && is_descendant(h.window(), n.id, row_id)
                    && hl_nodes.is_none_or(|(hi, lo)| n.id != hi && n.id != lo)
                    && n.text.as_deref().is_some_and(|t| {
                        t.starts_with('+') || t.starts_with('-') || t.contains(',') || t == "Open"
                    })
            }) {
                let nr = h.visual_rect_of(n.id);
                let n_cy = nr.origin.y.value() + nr.size.height.value() * 0.5;
                assert!(
                    (n_cy - row_cy).abs() <= 1.0,
                    "dpr={dpr} cell {:?} cy={n_cy} row_cy={row_cy}",
                    n.text
                );
            }
            if let Some((hi, lo)) = hl_nodes {
                let hir = h.visual_rect_of(hi);
                let lor = h.visual_rect_of(lo);
                let hl_cy = ((hir.origin.y.value() + hir.size.height.value() * 0.5)
                    + (lor.origin.y.value() + lor.size.height.value() * 0.5))
                    * 0.5;
                assert!(
                    (hl_cy - row_cy).abs() <= 1.0,
                    "dpr={dpr} high/low pair cy={hl_cy} row_cy={row_cy}"
                );
            }
        }

        let table = widget_ref(&h, &pane_id).root_view().table();
        let mut checked_sparks = 0usize;
        for &(row_id, ry, rh) in &item_rows {
            let Some(slot) = table.slot_for_row_node(row_id) else {
                continue;
            };
            let row_cy = ry + rh * 0.5;
            let spark_node = slot.sparkline_canvas();
            let spark_r = h.visual_rect_of(spark_node);
            let Some(chart) = h.window().canvas_content(spark_node) else {
                continue;
            };
            for layer in &chart.layers {
                if let CanvasLayer::Polyline(poly) = layer
                    && poly.dash.is_none()
                    && !poly.points.is_empty()
                {
                    let mut min_y = f32::INFINITY;
                    let mut max_y = f32::NEG_INFINITY;
                    for pt in &poly.points {
                        let sy = spark_r.origin.y.value() + pt.y.0;
                        min_y = min_y.min(sy);
                        max_y = max_y.max(sy);
                    }
                    let cy = (min_y + max_y) * 0.5;
                    assert!(
                        (cy - row_cy).abs() <= 1.0,
                        "dpr={dpr} sparkline cy={cy} drifted from row_cy={row_cy}"
                    );
                    checked_sparks += 1;
                }
            }
        }
        assert!(
            checked_sparks >= 4,
            "dpr={dpr} checked_sparks={checked_sparks}"
        );
    }
}

#[test]
fn table_and_compare_headers_2px_inset_and_strict_center_alignment() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 8),
        compare_topics: vec![SmolStr::new_static("SPX"), SmolStr::new_static("US10Y")],
        view: MarketIndicesView::Table,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 640.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let assert_header_contract = |harness: &mut widget::headless::harness::WidgetHarness,
                                  header_row: ui::tree::NodeId,
                                  right_cols: &[&str]| {
        let idx_col = find_visible_node_by_a11y_in(
            harness,
            header_row,
            accesskit::Role::ColumnHeader,
            "Index",
        )
        .expect("Index header");
        let idx_col_r = harness.rect_of(idx_col);
        let idx_lbl = find_visible_text_in(harness, idx_col, "Index").expect("Index label");
        let idx_lbl_r = harness.rect_of(idx_lbl);
        assert!(idx_lbl_r.origin.x.value() >= idx_col_r.origin.x.value() - 0.5);
        assert!(
            idx_lbl_r.origin.x.value() + idx_lbl_r.size.width.value()
                <= idx_col_r.origin.x.value() + idx_col_r.size.width.value() + 0.5
        );

        for name in right_cols {
            let col = harness
                .dom_nodes()
                .into_iter()
                .find(|n| {
                    n.visible
                        && n.width > 0.5
                        && n.height > 0.5
                        && is_descendant(harness.window(), n.id, header_row)
                        && n.a11y_role == Some(accesskit::Role::ColumnHeader)
                        && n.a11y_label.as_deref() == Some(*name)
                })
                .unwrap_or_else(|| panic!("missing right header {name}"))
                .id;
            let col_r = harness.rect_of(col);
            let lbl = harness
                .dom_nodes()
                .into_iter()
                .find(|n| {
                    n.visible
                        && n.width > 0.5
                        && n.height > 0.5
                        && is_descendant(harness.window(), n.id, col)
                        && n.text.as_deref() == Some(*name)
                })
                .unwrap_or_else(|| panic!("missing right label {name}"))
                .id;
            let lbl_r = harness.rect_of(lbl);
            assert!(lbl_r.origin.x.value() >= col_r.origin.x.value() - 0.5);
            assert!(
                lbl_r.origin.x.value() + lbl_r.size.width.value()
                    <= col_r.origin.x.value() + col_r.size.width.value() + 0.5
            );
        }

        for state_idx in 0..3 {
            let status_col = find_visible_node_by_a11y_in(
                harness,
                header_row,
                accesskit::Role::ColumnHeader,
                "Status",
            )
            .expect("Status header");
            let col_r = harness.rect_of(status_col);
            let lbl = find_visible_text_in(harness, status_col, "Status").expect("Status label");
            let lbl_r = harness.rect_of(lbl);
            if state_idx == 0 {
                let col_cx = col_r.origin.x.value() + col_r.size.width.value() * 0.5;
                let lbl_cx = lbl_r.origin.x.value() + lbl_r.size.width.value() * 0.5;
                assert!(
                    (lbl_cx - col_cx).abs() <= 0.75,
                    "state={state_idx} Status center mismatch: lbl_cx={lbl_cx} col_cx={col_cx}"
                );
            } else {
                let sort_img = harness
                    .dom_nodes()
                    .into_iter()
                    .find(|n| {
                        n.visible
                            && is_descendant(harness.window(), n.id, status_col)
                            && n.kind == "Image"
                    })
                    .expect("Status sort icon");
                assert!(
                    sort_img.x >= lbl_r.origin.x.value() + lbl_r.size.width.value() - 0.5,
                    "sort icon must trail label: icon_x={} lbl_right={}",
                    sort_img.x,
                    lbl_r.origin.x.value() + lbl_r.size.width.value()
                );
            }
            harness.click_node(status_col);
            harness.pump_until_idle(40);
        }
    };

    let tbl_hdr = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .header_row_node();
    assert_header_contract(
        &mut h,
        tbl_hdr,
        &["Latest", "Change", "Change %", "Updated"],
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Compare);
    let cmp_hdr = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_header_row_node();
    assert_header_contract(&mut h, cmp_hdr, &["Latest", "Change %", "Change"]);
    assert_no_overlap(&h);
}

fn color_close(a: Color, b: Color) -> bool {
    let sa = a.to_srgb_u8();
    let sb = b.to_srgb_u8();
    (0..4).all(|i| sa[i].abs_diff(sb[i]) <= 2)
}

#[test]
fn table_columns_zero_overlap_across_all_tiers_and_dpis() {
    let custom_cat = MarketIndicesCatalog {
        revision: 1,
        categories: vec![cat("americas", "Americas", "美洲")],
        indices: vec![
            def(
                "IDX5D",
                "americas",
                "Five Digit Index",
                "五位指数",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                true,
            ),
            def(
                "IDX6D",
                "americas",
                "Six Digit Low Extreme",
                "六位低极值",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "IDXHI",
                "americas",
                "High Extreme Index",
                "高极值指数",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "IDXNA",
                "americas",
                "Pending Quote Index",
                "无报价指数",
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
        code: SmolStr::new_static("IDX5D"),
        last_price: crate::fixtures::fin(50_388.99),
        open_price: crate::fixtures::fin(50_300.00),
        high_price: crate::fixtures::fin(50_554.51),
        low_price: crate::fixtures::fin(50_223.47),
        prev_close_price: crate::fixtures::fin(50_250.00),
        change_pct: crate::fixtures::fin(((50_388.99 - 50_250.00) / 50_250.00) * 100.0),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });
    hub.publish_market_index_intraday(make_intraday(
        "IDX5D",
        50_250.0,
        DEFAULT_NOW_MS - 1_200_000,
        20,
        0.28,
        false,
    ));

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDX6D"),
        last_price: crate::fixtures::fin(120_000.12),
        open_price: crate::fixtures::fin(121_000.00),
        high_price: crate::fixtures::fin(123_456.78),
        low_price: crate::fixtures::fin(120_000.12),
        prev_close_price: crate::fixtures::fin(121_000.00),
        change_pct: crate::fixtures::fin(((120_000.12 - 121_000.00) / 121_000.00) * 100.0),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });
    hub.publish_market_index_intraday(make_intraday(
        "IDX6D",
        121_000.0,
        DEFAULT_NOW_MS - 1_200_000,
        20,
        -0.83,
        false,
    ));

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDXHI"),
        last_price: crate::fixtures::fin(9_988.77),
        open_price: crate::fixtures::fin(9_500.00),
        high_price: crate::fixtures::fin(9_988.77),
        low_price: crate::fixtures::fin(9_111.22),
        prev_close_price: crate::fixtures::fin(9_400.00),
        change_pct: crate::fixtures::fin(((9_988.77 - 9_400.00) / 9_400.00) * 100.0),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });
    hub.publish_market_index_intraday(make_intraday(
        "IDXHI",
        9_400.0,
        DEFAULT_NOW_MS - 1_200_000,
        20,
        6.26,
        false,
    ));

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&custom_cat, 4),
        pinned: vec![SmolStr::new_static("IDX5D")],
        view: MarketIndicesView::Table,
        group_by_category: false,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 700.0), Some("acct_1"));
    h.pump_until(Duration::from_secs(3), |harness| {
        let eng = widget_ref(harness, &pane_id).engine();
        eng.catalog().is_some()
            && eng
                .topic_by_code("IDX5D")
                .is_some_and(|t| t.quote.is_some())
            && eng
                .topic_by_code("IDX6D")
                .is_some_and(|t| t.quote.is_some())
            && eng
                .topic_by_code("IDXHI")
                .is_some_and(|t| t.quote.is_some())
    });
    h.pump_frame(16.6);

    let accent = Theme::dark().palette.accent;
    {
        let table = widget_ref(&h, &pane_id).root_view().table();
        let slot0 = table.slot_for_visible(0).expect("slot 0");
        let pin0_icon = slot0.pin_icon_node(h.window()).expect("pin0 icon");
        let pin0_img = h.window().image_content(pin0_icon).expect("pinned icon");
        assert_eq!(pin0_img.resource_id, IconName::PinFill.resource_id());
        assert!(color_close(pin0_img.tint, accent));

        for unpinned_idx in [1usize, 2, 3] {
            let slot = table.slot_for_visible(unpinned_idx).expect("unpinned slot");
            let icon_node = slot.pin_icon_node(h.window()).expect("unpinned icon node");
            let img = h.window().image_content(icon_node).expect("unpinned icon");
            assert_eq!(img.resource_id, IconName::Pin.resource_id());
            assert!(
                img.tint.alpha() <= 0.30,
                "unpinned slot {unpinned_idx} tint alpha={}",
                img.tint.alpha()
            );
        }
    }

    let widths = [
        (360.0_f32, TableWidthTier::Compact),
        (520.0_f32, TableWidthTier::Narrow),
        (818.0_f32, TableWidthTier::Medium),
        (1100.0_f32, TableWidthTier::Wide),
        (780.0_f32, TableWidthTier::Medium),
        (1100.0_f32, TableWidthTier::Wide),
    ];

    for dpr in [1.0_f32, 1.25, 1.5, 1.75] {
        for &(w, expected_tier) in &widths {
            h.headless.resize_window(
                h.win,
                LogicalSize::new(px(w), px(700.0)),
                ScaleFactor::new(dpr),
            );
            h.pump_until_idle(40);
            assert_no_overlap(&h);

            let table = widget_ref(&h, &pane_id).root_view().table();
            assert_eq!(table.width_tier(), expected_tier, "w={w} dpr={dpr}");

            if matches!(expected_tier, TableWidthTier::Medium | TableWidthTier::Wide) {
                let hl_hdr_r = h.rect_of(table.header_col_node(TableColumn::HighLow));
                let spark_hdr_r = h.rect_of(table.header_col_node(TableColumn::Sparkline));
                let hl_right = hl_hdr_r.origin.x.value() + hl_hdr_r.size.width.value();
                let sp_x0 = spark_hdr_r.origin.x.value();
                let sp_x1 = sp_x0 + spark_hdr_r.size.width.value();
                assert!(
                    hl_right <= sp_x0 + 0.5,
                    "w={w} dpr={dpr} hl_right={hl_right} sp_x0={sp_x0}"
                );

                let mut poly_count = 0usize;
                for idx in 0..table.visible_row_slot_count() {
                    let Some(s) = table.slot_for_visible(idx) else {
                        continue;
                    };
                    let spark_node = s.sparkline_canvas();
                    let spark_r = h.visual_rect_of(spark_node);
                    let Some(chart) = h.window().canvas_content(spark_node) else {
                        continue;
                    };
                    for layer in &chart.layers {
                        if let CanvasLayer::Polyline(poly) = layer
                            && poly.dash.is_none()
                            && !poly.points.is_empty()
                        {
                            for pt in &poly.points {
                                let vx = spark_r.origin.x.value() + pt.x.0;
                                assert!(
                                    vx >= sp_x0 - 0.5 && vx <= sp_x1 + 0.5,
                                    "w={w} dpr={dpr} vertex x={vx} outside [{sp_x0}, {sp_x1}]"
                                );
                                assert!(
                                    vx >= hl_right - 0.5,
                                    "w={w} dpr={dpr} vertex x={vx} overlaps HighLow right={hl_right}"
                                );
                            }
                            poly_count += 1;
                        }
                    }
                }
                assert!(poly_count >= 3, "w={w} dpr={dpr} poly_count={poly_count}");

                for (slot_idx, exp_hi, exp_lo) in [
                    (0usize, "50,554.51", "50,223.47"),
                    (1usize, "123,456.78", "120,000.12"),
                ] {
                    let s = table.slot_for_visible(slot_idx).expect("visible slot");
                    assert_eq!(h.window().text(s.high_lbl()), Some(exp_hi));
                    assert_eq!(h.window().text(s.low_lbl()), Some(exp_lo));
                    let cell_r = h.visual_rect_of(s.cells()[TableColumn::HighLow.index()]);
                    let hi_r = h.visual_rect_of(s.high_lbl());
                    let lo_r = h.visual_rect_of(s.low_lbl());
                    assert!(hi_r.size.width.value() >= 38.0);
                    assert!(lo_r.size.width.value() >= 38.0);
                    assert!(hi_r.origin.x.value() >= cell_r.origin.x.value() - 0.5);
                    assert!(
                        hi_r.origin.x.value() + hi_r.size.width.value()
                            <= cell_r.origin.x.value() + cell_r.size.width.value() + 0.5
                    );
                    assert!(
                        ((hi_r.origin.x.value() + hi_r.size.width.value())
                            - (lo_r.origin.x.value() + lo_r.size.width.value()))
                        .abs()
                            <= 1.0
                    );
                    assert!(
                        hi_r.origin.y.value() + hi_r.size.height.value()
                            <= lo_r.origin.y.value() + 0.5
                    );
                }
            }

            if expected_tier == TableWidthTier::Wide {
                let marker_x_and_span = |slot_idx: usize| -> (f32, f32, f32) {
                    let s = table.slot_for_visible(slot_idx).expect("wide slot");
                    let content = h
                        .window()
                        .canvas_content(s.range_bar_canvas())
                        .expect("range canvas");
                    let track = content
                        .layers
                        .iter()
                        .find_map(|l| match l {
                            CanvasLayer::Bars(b) => b.first(),
                            _ => None,
                        })
                        .expect("range track bar");
                    let disc = content
                        .layers
                        .iter()
                        .find_map(|l| match l {
                            CanvasLayer::Discs(d) => d.first(),
                            _ => None,
                        })
                        .expect("range marker disc");
                    let lo_x = track.x_center - track.body_width * 0.5;
                    let hi_x = track.x_center + track.body_width * 0.5;
                    (disc.center.x.0, lo_x, hi_x)
                };
                for idx in [0usize, 1, 2] {
                    let s = table.slot_for_visible(idx).expect("wide slot");
                    assert_eq!(
                        h.window().node_motion(s.range_bar_wrap()).opacity,
                        Some(1.0)
                    );
                    assert_eq!(h.window().node_motion(s.range_na_lbl()).opacity, Some(0.0));
                    let (mx, lo_x, hi_x) = marker_x_and_span(idx);
                    assert!(
                        mx >= lo_x - 0.5 && mx <= hi_x + 0.5,
                        "w={w} dpr={dpr} idx={idx} mx={mx} track=[{lo_x}, {hi_x}]"
                    );
                }
                let (mx1, lo1, _) = marker_x_and_span(1);
                assert!((mx1 - lo1).abs() <= 1.0);
                let (mx2, _, hi2) = marker_x_and_span(2);
                assert!((mx2 - hi2).abs() <= 1.0);

                let s3 = table.slot_for_visible(3).expect("slot 3");
                assert_eq!(
                    h.window().node_motion(s3.range_bar_wrap()).opacity,
                    Some(0.0)
                );
                assert_eq!(h.window().node_motion(s3.range_na_lbl()).opacity, Some(1.0));
            }
        }
    }
}

#[test]
fn preview_card_session_and_countdown_typography_parity() {
    let closed_now_ms = DEFAULT_NOW_MS - 10 * 3_600_000;
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, closed_now_ms);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        view: MarketIndicesView::Table,
        group_by_category: false,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(closed_now_ms));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    h.hover(
        slot_r.origin.x.value() + 160.0,
        slot_r.origin.y.value() + 18.0,
    );
    h.pump_frames(15, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .preview_card()
            .is_visible()
    );

    let preview_root = widget_ref(&h, &pane_id)
        .root_view()
        .preview_card()
        .root()
        .expect("preview card root");
    let nodes = h.dom_nodes();
    let session_lbl = nodes
        .iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, preview_root)
                && n.text.as_deref() == Some("Session")
        })
        .expect("session_lbl");
    let session_val = nodes
        .iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, preview_root)
                && n.text.as_deref() == Some("Closed")
                && (n.y - session_lbl.y).abs() < 8.0
        })
        .expect("session_val");
    let countdown_val = nodes
        .iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, preview_root)
                && n.id != session_lbl.id
                && n.id != session_val.id
                && (n.y - session_lbl.y).abs() < 8.0
                && n.text.as_deref().is_some_and(|t| !t.is_empty())
        })
        .expect("countdown_val");

    let meta_style = Theme::dark().text_style(TextRole::Meta, Color::WHITE);
    for node in [session_lbl.id, session_val.id, countdown_val.id] {
        let style = h
            .window()
            .text_content(node)
            .and_then(|c| c.style_override.as_ref())
            .expect("styled text");
        assert_eq!(style.font_size, meta_style.font_size);
        assert_eq!(style.family_role, FontFamilyRole::Sans);
        assert_eq!(style.font_weight, 400);
        assert!((style.line_height - meta_style.line_height).abs() < 1e-4);
    }

    let cy_lbl = session_lbl.y + session_lbl.height * 0.5;
    let cy_val = session_val.y + session_val.height * 0.5;
    let cy_cd = countdown_val.y + countdown_val.height * 0.5;
    assert!((cy_lbl - cy_val).abs() <= 0.5);
    assert!((cy_val - cy_cd).abs() <= 0.5);
    assert!(session_lbl.x + session_lbl.width <= session_val.x + 0.5);
    assert!(session_val.x + session_val.width <= countdown_val.x + 0.5);
    assert_no_overlap(&h);
}

#[test]
fn tab_switch_frame1_exact_count_visit1_and_visit2() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(32)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(24);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let pct = if i % 2 == 0 { 1.5 } else { -1.2 };
        hub.publish_market_index_quote(make_quote(
            &d.code,
            base * (1.0 + pct * 0.01),
            base,
            true,
            DEFAULT_NOW_MS,
        ));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 3_600_000,
            24,
            pct,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 24),
        compare_topics: vec![
            SmolStr::new_static("IDX0000"),
            SmolStr::new_static("IDX0001"),
        ],
        view: MarketIndicesView::Grid,
        group_by_category: false,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        cfg,
        (1100.0, 900.0),
        Some("acct_1"),
    );

    h.pump_frame(16.6);
    assert_eq!(widget_ref(&h, &pane_id).engine().session_limit(), 32);
    assert_eq!(
        widget_ref(&h, &pane_id).engine().breadth().session_limit,
        32
    );

    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX0000");

    let click_tab_frame1 = |harness: &mut widget::headless::harness::WidgetHarness,
                            view: MarketIndicesView| {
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

    let assert_heatmap_frame1 = |harness: &widget::headless::harness::WidgetHarness,
                                 label: &str| {
        let hm = widget_ref(harness, &pane_id).root_view().heatmap();
        let stage_r = harness.rect_of(hm.stage_inner());
        let fitted = hm.treemap_pool().fitted();
        assert_eq!(fitted.len(), 24, "{label}: tile count");
        for tile in fitted {
            assert!(
                tile.rect.size.width.value() > 1.0 && tile.rect.size.height.value() > 1.0,
                "{label}: empty tile rect"
            );
            assert!(
                tile.rect.origin.x.value() >= -0.5
                    && tile.rect.origin.y.value() >= -0.5
                    && tile.rect.origin.x.value() + tile.rect.size.width.value()
                        <= stage_r.size.width.value() + 0.5
                    && tile.rect.origin.y.value() + tile.rect.size.height.value()
                        <= stage_r.size.height.value() + 0.5,
                "{label}: tile {:?} outside stage {:?}",
                tile.rect,
                stage_r
            );
        }
    };

    let assert_compare_frame1_count = |harness: &widget::headless::harness::WidgetHarness,
                                       label: &str| {
        let root = widget_ref(harness, &pane_id).root_view();
        let stage_h = harness.rect_of(root.view_stage_node()).size.height.value();
        let expected_vp_h = (stage_h - 32.0 - 230.0).max(MOVER_ROW_H_PX * 2.0);
        let eff_row_h = snapped_height(MOVER_ROW_H_PX, 1.0);
        let expected_rows = ((expected_vp_h / eff_row_h).floor() as usize).min(24);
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
    assert_heatmap_frame1(&h, "visit1_heatmap");

    click_tab_frame1(&mut h, MarketIndicesView::Table);
    {
        let table = widget_ref(&h, &pane_id).root_view().table();
        assert_eq!(table.width_tier(), TableWidthTier::Wide);
        let sp_hdr_r = h.rect_of(table.header_col_node(TableColumn::Sparkline));
        let mut spark_count = 0usize;
        for idx in 0..table.visible_row_slot_count() {
            let Some(s) = table.slot_for_visible(idx) else {
                continue;
            };
            let spark_node = s.sparkline_canvas();
            let spark_r = h.visual_rect_of(spark_node);
            let Some(chart) = h.window().canvas_content(spark_node) else {
                continue;
            };
            for layer in &chart.layers {
                if let CanvasLayer::Polyline(poly) = layer
                    && poly.dash.is_none()
                    && !poly.points.is_empty()
                {
                    for pt in &poly.points {
                        let vx = spark_r.origin.x.value() + pt.x.0;
                        assert!(
                            vx >= sp_hdr_r.origin.x.value() - 0.5
                                && vx
                                    <= sp_hdr_r.origin.x.value()
                                        + sp_hdr_r.size.width.value()
                                        + 0.5
                        );
                    }
                    spark_count += 1;
                }
            }
        }
        assert!(spark_count >= 12, "visit1_table spark_count={spark_count}");
    }

    click_tab_frame1(&mut h, MarketIndicesView::Compare);
    assert_compare_frame1_count(&h, "visit1_compare");

    click_tab_frame1(&mut h, MarketIndicesView::Grid);
    hub.publish_market_index_quote(make_quote(
        "IDX0002",
        9_999.0,
        1_020.0,
        true,
        DEFAULT_NOW_MS + 1_000,
    ));
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("IDX0002")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 9_999.0).abs() < 1e-6)
    });

    click_tab_frame1(&mut h, MarketIndicesView::Heatmap);
    assert_heatmap_frame1(&h, "visit2_heatmap_same_size");

    h.resize(900.0, 760.0);
    h.pump_until_idle(40);
    assert_heatmap_frame1(&h, "visit2_heatmap_resized");

    click_tab_frame1(&mut h, MarketIndicesView::Compare);
    assert_compare_frame1_count(&h, "visit2_compare_resized");
    let movers_vp = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_viewport_node();
    assert!(
        find_visible_text_in(&h, movers_vp, "9,999.00").is_some(),
        "expected updated quote 9,999.00 on Frame 1 in Compare"
    );
}

#[test]
fn pin_icon_unification_across_market_indices_surfaces() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        pinned: vec![SmolStr::new_static("SPX")],
        view: MarketIndicesView::Grid,
        group_by_category: false,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let accent = Theme::dark().palette.accent;

    let unpin_btn = find_visible_node_by_a11y_in(
        &h,
        widget_ref(&h, &pane_id).root_view().grid().viewport(),
        accesskit::Role::Button,
        "Unpin",
    )
    .expect("grid pinned button");
    let unpin_img_id = child_image_resource(&h, unpin_btn);
    assert_eq!(unpin_img_id, IconName::PinFill.resource_id());
    let unpin_img_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && is_descendant(h.window(), n.id, unpin_btn) && n.kind == "Image")
        .expect("grid unpin img");
    assert!(color_close(
        h.window().image_content(unpin_img_node.id).unwrap().tint,
        accent
    ));

    let pin_btn = find_visible_node_by_a11y_in(
        &h,
        widget_ref(&h, &pane_id).root_view().grid().viewport(),
        accesskit::Role::Button,
        "Pin to top",
    )
    .expect("grid unpinned button");
    assert_eq!(
        child_image_resource(&h, pin_btn),
        IconName::Pin.resource_id()
    );
    let pin_img_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && is_descendant(h.window(), n.id, pin_btn) && n.kind == "Image")
        .expect("grid pin img");
    assert!(!color_close(
        h.window().image_content(pin_img_node.id).unwrap().tint,
        accent
    ));

    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let spx_r = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("spx rect");
    let ndx_r = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .item_rect(1)
        .expect("ndx rect");

    right_click(
        &mut h,
        vp_r.origin.x.value() + spx_r.origin.x.value() + 24.0,
        vp_r.origin.y.value() + spx_r.origin.y.value() + 24.0,
    );
    h.pump_until_idle(40);
    let menu1 = widget_ref(&h, &pane_id)
        .root_view()
        .context_menu_node(h.window())
        .expect("menu 1");
    let menu_unpin_item = find_visible_text_in(&h, menu1, "Unpin")
        .and_then(|t| h.window().parent(t))
        .expect("menu unpin item");
    assert_eq!(
        child_image_resource(&h, menu_unpin_item),
        IconName::PinFill.resource_id()
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    right_click(
        &mut h,
        vp_r.origin.x.value() + ndx_r.origin.x.value() + 24.0,
        vp_r.origin.y.value() + ndx_r.origin.y.value() + 24.0,
    );
    h.pump_until_idle(40);
    let menu2 = widget_ref(&h, &pane_id)
        .root_view()
        .context_menu_node(h.window())
        .expect("menu 2");
    let menu_pin_item = find_visible_text_in(&h, menu2, "Pin to top")
        .and_then(|t| h.window().parent(t))
        .expect("menu pin item");
    assert_eq!(
        child_image_resource(&h, menu_pin_item),
        IconName::Pin.resource_id()
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    h.click(
        vp_r.origin.x.value() + spx_r.origin.x.value() + spx_r.size.width.value() * 0.5,
        vp_r.origin.y.value() + spx_r.origin.y.value() + spx_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_inspector_open());

    let insp_unpin_btn = find_visible_node_by_a11y_in(
        &h,
        widget_ref(&h, &pane_id).root_view().chrome().body_root(),
        accesskit::Role::Button,
        "Unpin",
    )
    .expect("inspector unpin btn");
    assert_eq!(
        child_image_resource(&h, insp_unpin_btn),
        IconName::PinFill.resource_id()
    );
    h.click_node(insp_unpin_btn);
    h.pump_until_idle(40);
    let insp_pin_btn = find_visible_node_by_a11y_in(
        &h,
        widget_ref(&h, &pane_id).root_view().chrome().body_root(),
        accesskit::Role::Button,
        "Pin to top",
    )
    .expect("inspector pin btn");
    assert_eq!(
        child_image_resource(&h, insp_pin_btn),
        IconName::Pin.resource_id()
    );
    h.click_node(insp_pin_btn);
    h.pump_until_idle(40);
    let insp_unpin_btn2 = find_visible_node_by_a11y_in(
        &h,
        widget_ref(&h, &pane_id).root_view().chrome().body_root(),
        accesskit::Role::Button,
        "Unpin",
    )
    .expect("inspector unpin btn 2");
    assert_eq!(
        child_image_resource(&h, insp_unpin_btn2),
        IconName::PinFill.resource_id()
    );
    h.click_a11y(accesskit::Role::Button, "Close inspector");
    h.pump_until_idle(40);

    switch_view(&mut h, &pane_id, MarketIndicesView::Table);
    let table = widget_ref(&h, &pane_id).root_view().table();
    let row0_pin = table
        .slot_for_visible(0)
        .expect("slot 0")
        .pin_icon_node(h.window())
        .expect("row0 pin");
    let row0_img = h.window().image_content(row0_pin).expect("table row0 pin");
    assert_eq!(row0_img.resource_id, IconName::PinFill.resource_id());
    assert!(color_close(row0_img.tint, accent));
    assert!((row0_img.tint.alpha() - 1.0).abs() <= 0.01);

    let row1_pin = table
        .slot_for_visible(1)
        .expect("slot 1")
        .pin_icon_node(h.window())
        .expect("row1 pin");
    let row1_img = h.window().image_content(row1_pin).expect("table row1 pin");
    assert_eq!(row1_img.resource_id, IconName::Pin.resource_id());
    assert!(row1_img.tint.alpha() <= 0.30);
}
