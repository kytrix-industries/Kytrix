use std::{sync::Arc, time::Duration};

use i18n::locale::Locale;
use kytrix_model::memory::InMemoryKytrixHub;
use smol_str::SmolStr;
use ui::event::{KeyCode, Modifiers};
use widget::{
    contract::Widget,
    headless::assertions::{assert_contains_text, assert_not_contains_text, find_node_by_a11y},
};
use widget_market_indices::{clock::ManualMarketIndicesClock, config::MarketIndicesConfig};

use crate::fixtures::{
    DEFAULT_NOW_MS, assert_no_overlap, build_custom_calendar_state, entitled_session,
    large_catalog, make_harness, sample_catalog, seed_sample_quotes, selection_from_catalog,
    wait_catalog_ready, widget_ref,
};

#[test]
fn selector_split_picker_search_keyboard_quota_preserve_and_rollback() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(5)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 3),
        pinned: vec![SmolStr::new_static("SPX")],
        compare_topics: vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")],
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

    let choose_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .choose_btn_node();
    h.click_node(choose_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h, &pane_id).is_selector_open());

    let (panel_node, search_node) = {
        let sel = widget_ref(&h, &pane_id)
            .root_view()
            .selector()
            .expect("selector");
        (sel.modal_panel_node(), sel.search_text_node())
    };
    let panel_r = h.rect_of(panel_node);
    assert!(panel_r.size.width.value() >= 760.0 && panel_r.size.width.value() <= 960.0);
    assert_eq!(h.window().focused_node(), Some(search_node));

    assert_contains_text(h.window(), "3/10");
    assert_contains_text(h.window(), "2/5");
    assert_contains_text(h.window(), "Added/Limit: 3/5");

    let europe_lbl =
        crate::fixtures::find_visible_text_in(&h, panel_node, "Europe").expect("europe");
    let europe_r = h.visual_rect_of(europe_lbl);
    h.click(
        europe_r.origin.x.value() + europe_r.size.width.value() * 0.5,
        europe_r.origin.y.value() + europe_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    h.type_text("Nikkei");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "No matching indices");
    assert_contains_text(h.window(), "Search in all categories");

    h.click_text("Search in all categories");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "N225");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "选择市场指数");
    assert_contains_text(h.window(), "已添加/限额：3/5");
    h.set_language(Locale::En);
    h.pump_until_idle(40);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).is_selector_open());
    assert_eq!(h.window().focused_node(), Some(choose_btn));
    assert_eq!(widget_ref(&h, &pane_id).config().selection.len(), 3);

    h.click_node(choose_btn);
    h.pump_until_idle(40);
    let search_node2 = widget_ref(&h, &pane_id)
        .root_view()
        .selector()
        .expect("selector 2")
        .search_text_node();
    assert_eq!(h.window().focused_node(), Some(search_node2));

    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 2/5");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 3/5");

    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.key_tap(KeyCode::PageDown, Modifiers::empty());
    h.key_tap(KeyCode::PageUp, Modifiers::empty());
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    assert_eq!(h.window().focused_node(), Some(search_node2));

    h.click_text("Select all in category");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 5/5");
    assert_contains_text(h.window(), "Plan limit reached (5)");

    h.click_text("HSI");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 5/5");
    assert_contains_text(h.window(), "Plan limit reached (5)");

    h.click_text("Clear category");
    h.pump_until_idle(40);
    h.click_text("Reset defaults");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 5/5");

    h.click_text("Cancel");
    h.pump_until_idle(40);

    h.click_node(choose_btn);
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::CheckBox, "S&P 500");
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::CheckBox, "S&P 500");
    h.pump_until_idle(40);
    h.click_text("Confirm");
    h.pump_until_idle(40);
    assert!(!widget_ref(&h, &pane_id).is_selector_open());
    assert_eq!(
        widget_ref(&h, &pane_id).config().pinned,
        vec![SmolStr::new_static("SPX")]
    );
    assert_eq!(
        widget_ref(&h, &pane_id).config().compare_topics,
        vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")]
    );
}

#[test]
fn selector_over_quota_downgrade_and_zero_selection_commit() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(2)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, DEFAULT_NOW_MS);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);

    assert_contains_text(h.window(), "2 indices exceed your plan limit (2)");
    let quota_alert = find_node_by_a11y(
        h.window(),
        accesskit::Role::Alert,
        "2 indices exceed your plan limit (2)",
    )
    .expect("quota alert banner");
    let (body_rect, toolbar_rect, content_rect) = {
        let chrome = widget_ref(&h, &pane_id).root_view().chrome();
        (
            h.rect_of(chrome.body_root()),
            h.rect_of(chrome.toolbar_root()),
            h.rect_of(chrome.content_host()),
        )
    };
    assert!(
        ((quota_alert.x - body_rect.origin.x.value()) - 4.0).abs() <= 0.5,
        "expected 4px left margin on quota banner, got {}",
        quota_alert.x - body_rect.origin.x.value()
    );
    assert!(
        ((body_rect.right().value() - (quota_alert.x + quota_alert.width)) - 4.0).abs() <= 0.5,
        "expected 4px right margin on quota banner, got {}",
        body_rect.right().value() - (quota_alert.x + quota_alert.width)
    );
    assert!(
        ((quota_alert.y - toolbar_rect.bottom().value()) - 4.0).abs() <= 0.5,
        "expected 4px top margin on quota banner, got {}",
        quota_alert.y - toolbar_rect.bottom().value()
    );
    assert!(
        ((content_rect.origin.y.value() - (quota_alert.y + quota_alert.height)) - 4.0).abs() <= 0.5,
        "expected 4px bottom margin on quota banner, got {}",
        content_rect.origin.y.value() - (quota_alert.y + quota_alert.height)
    );

    let choose_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .choose_btn_node();
    h.click_node(choose_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 4/2");

    h.click_a11y(accesskit::Role::CheckBox, "Euro Stoxx 50");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 3/2");

    h.click_text("Clear all");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 0/2");
    assert_not_contains_text(h.window(), "Plan limit reached");

    h.click_text("Confirm");
    h.pump_until(Duration::from_secs(2), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Select indices to start monitoring global markets."))
    });
    assert!(widget_ref(&h, &pane_id).config().selection.is_empty());
}

#[test]
fn selector_20_over_5_quota_downgrade_and_320x200_viewport_clamping() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(5)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(30);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 20),
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);

    assert_contains_text(h.window(), "15 indices exceed your plan limit (5)");

    let choose_btn = widget_ref(&h, &pane_id)
        .root_view()
        .chrome()
        .choose_btn_node();
    h.click_node(choose_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 20/5");

    let search_node = widget_ref(&h, &pane_id)
        .root_view()
        .selector()
        .expect("selector")
        .search_text_node();
    h.click_node(search_node);
    h.type_text("IDX0025");
    h.pump_until_idle(40);
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Added/Limit: 20/5");
    assert_contains_text(h.window(), "Plan limit reached (5)");

    h.click_node(search_node);
    for _ in 0..7 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.pump_until_idle(40);

    for _ in 0..16 {
        h.key_tap(KeyCode::Enter, Modifiers::empty());
        h.pump_until_idle(120);
        h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
        h.pump_until_idle(120);
    }
    assert_contains_text(h.window(), "Added/Limit: 4/5");

    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(120);
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(120);
    assert_contains_text(h.window(), "Added/Limit: 5/5");

    h.click_node(search_node);
    h.type_text("IDX0021");
    h.pump_until_idle(120);
    h.click_a11y(accesskit::Role::CheckBox, "Index 0021");
    h.pump_until_idle(120);
    assert_contains_text(h.window(), "Added/Limit: 5/5");
    assert_contains_text(h.window(), "Plan limit reached (5)");

    h.click_node(search_node);
    for _ in 0..7 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.pump_until_idle(120);

    h.resize(320.0, 200.0);
    h.pump_until_idle(120);
    let panel_node = widget_ref(&h, &pane_id)
        .root_view()
        .selector()
        .expect("selector narrow")
        .modal_panel_node();
    let panel_r = h.rect_of(panel_node);
    assert!(panel_r.origin.x.value() >= -0.5);
    assert!(panel_r.origin.y.value() >= -0.5);
    assert!(panel_r.origin.x.value() + panel_r.size.width.value() <= 320.5);
    assert!(panel_r.origin.y.value() + panel_r.size.height.value() <= 200.5);
    assert!(panel_r.size.width.value() <= 320.0 && panel_r.size.width.value() >= 280.0);
    assert!(panel_r.size.height.value() <= 200.0);
    assert_no_overlap(&h);

    h.click_text("Cancel");
    h.pump_until_idle(120);
    assert!(!widget_ref(&h, &pane_id).is_selector_open());

    h.click_node(choose_btn);
    h.pump_until_idle(120);
    assert!(widget_ref(&h, &pane_id).is_selector_open());
    let panel_r2 = h.rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .selector()
            .expect("selector opened narrow")
            .modal_panel_node(),
    );
    assert!(panel_r2.origin.x.value() + panel_r2.size.width.value() <= 320.5);
    assert!(panel_r2.origin.y.value() + panel_r2.size.height.value() <= 200.5);
    let confirm_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Confirm")
        })
        .expect("Confirm button")
        .id;
    let confirm_r = h.rect_of(confirm_node);
    assert!(
        confirm_r.origin.x.value() + confirm_r.size.width.value()
            <= panel_r2.origin.x.value() + panel_r2.size.width.value() + 0.5,
        "Confirm button overflows narrow SplitPicker panel: confirm_r={confirm_r:?} panel_r2={panel_r2:?}"
    );
    assert_no_overlap(&h);
}
