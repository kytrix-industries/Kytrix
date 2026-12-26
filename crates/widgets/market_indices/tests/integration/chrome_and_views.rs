use std::{sync::Arc, time::Duration};

use data_core::stream::StreamCloseReason;
use i18n::locale::Locale;
use kytrix_model::memory::InMemoryKytrixHub;
use smol_str::SmolStr;
use widget::headless::assertions::{assert_contains_text, assert_not_contains_text};
use widget_market_indices::{
    clock::ManualMarketIndicesClock,
    config::{MarketIndicesConfig, MarketIndicesView},
    widget::ACTION_ADD_FEATURED,
};

use crate::fixtures::{
    DEFAULT_NOW_MS, assert_no_overlap, build_custom_calendar_state, click_listbox_option,
    entitled_session, find_visible_node_by_a11y_in, find_visible_text_in, large_catalog,
    make_harness, make_intraday, make_quote, sample_catalog, seed_sample_quotes,
    selection_from_catalog, switch_view, visible_texts_in, wait_catalog_ready, wait_quote_ready,
    widget_ref,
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
            accesskit::Role::Button,
            "Group by category"
        )
        .is_some()
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Compare);
    assert!(
        find_visible_node_by_a11y_in(
            &h,
            toolbar_root,
            accesskit::Role::Button,
            "Group by category"
        )
        .is_none()
    );
    assert!(
        find_visible_node_by_a11y_in(&h, toolbar_root, accesskit::Role::Button, "Collapse")
            .is_none()
    );

    switch_view(&mut h, &pane_id, MarketIndicesView::Grid);

    h.resize(620.0, 760.0);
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

    for prod in &hub.state.read().index_producers {
        prod.mark_gap();
    }
    h.pump_until(Duration::from_secs(2), |_| {
        hub.state
            .read()
            .index_producers
            .iter()
            .any(|p| !p.is_closed())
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

    for prod in hub.state.write().index_producers.drain(..) {
        prod.close(StreamCloseReason::Disconnected);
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
        let count_before = hub.state.read().index_producers.len();
        for prod in &hub.state.read().index_producers {
            prod.mark_gap();
        }
        h.pump_until(Duration::from_secs(2), |_| {
            let state = hub.state.read();
            state.index_producers.len() > count_before
                && state.index_producers.iter().any(|p| !p.is_closed())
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

    for prod in hub.state.write().index_producers.drain(..) {
        prod.close(StreamCloseReason::Disconnected);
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

    for prod in &hub.state.read().index_producers {
        prod.mark_gap();
    }
    h.pump_until(Duration::from_secs(2), |_| {
        hub.state
            .read()
            .index_producers
            .iter()
            .any(|p| !p.is_closed())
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
