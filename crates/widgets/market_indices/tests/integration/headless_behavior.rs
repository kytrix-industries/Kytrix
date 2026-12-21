use std::sync::Arc;

use kytrix_model::calendar::{CalendarSourceTier, MarketCalendarState, test_default_calendar};
use ui::{
    event::{KeyCode, Modifiers},
    math::LogicalPoint,
};
use widget::headless::assertions::{assert_has_a11y_role, assert_non_zero_area, assert_not_blank};
use widget_market_indices::{
    clock::ManualIndicesClock,
    config::{HeatmapSizing, MarketIndicesConfig, MarketIndicesSortColumn, MarketIndicesView},
    engine::UniverseId,
    model::MarketIndexTopic,
    view::{common::ViewAction, inspector::InspectorPresentation},
    widget::MarketIndicesWidget,
};

use crate::fixtures::{
    default_now_ms, make_catalog, make_indices_harness, make_quote, make_selection_from_catalog,
    seed_hub, wait_until_loaded, widget_mut, widget_ref,
};

#[test]
fn mounts_v2_schema_renders_four_views_and_handles_calendar_and_offline_fallback() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(16);
    let sel = make_selection_from_catalog(&catalog, 8);
    let mut config = MarketIndicesConfig::default();
    config.set_selection(sel.clone());
    config.compare_topics = sel.iter().take(4).map(|s| s.topic.clone()).collect();

    let hub = seed_hub(catalog, 16, 8, 24, now_ms);
    hub.set_market_calendar(MarketCalendarState {
        calendar: test_default_calendar(),
        generation: 1,
        source_tier: CalendarSourceTier::EmbeddedBaseline,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    });
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    let mut h = make_indices_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        config.clone(),
        (1100.0, 720.0),
        Some("acct_1"),
        true,
    );
    wait_until_loaded(&mut h, 8);

    assert!(widget_ref(&h).compiled_calendar().is_some());
    let img = h.readback();
    assert_not_blank(&img);
    let header_slot = h
        .manager
        .stage()
        .pane_chrome_nodes(&h.primary_pane)
        .expect("chrome")
        .header_slot;
    assert_non_zero_area(h.window(), header_slot);
    assert_eq!(h.window().children(header_slot).len(), 2);
    assert_has_a11y_role(h.window(), accesskit::Role::TabList, "tabs");

    for (tab_idx, expected_view) in [
        (1usize, MarketIndicesView::Table),
        (2usize, MarketIndicesView::Heatmap),
        (3usize, MarketIndicesView::Compare),
        (0usize, MarketIndicesView::Grid),
    ] {
        let tab_node = widget_ref(&h).view().header_tabs().tabs()[tab_idx];
        h.click_node(tab_node);
        h.pump_until_idle(40);
        assert_eq!(widget_ref(&h).config_ref().view, expected_view);
        let tab_img = h.readback();
        assert_not_blank(&tab_img);
    }

    let hub_no_cal = seed_hub(make_catalog(8), 8, 8, 12, now_ms);
    let mut h_no_cal = make_indices_harness(
        hub_no_cal,
        Arc::clone(&clock),
        config,
        (960.0, 640.0),
        Some("acct_2"),
        false,
    );
    wait_until_loaded(&mut h_no_cal, 8);
    assert!(widget_ref(&h_no_cal).compiled_calendar().is_none());
    let nc_img = h_no_cal.readback();
    assert_not_blank(&nc_img);
}

#[test]
fn inspector_navigation_clipboard_and_quota_trim_work_end_to_end() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(12);
    let sel = make_selection_from_catalog(&catalog, 6);
    let mut config = MarketIndicesConfig::default();
    config.set_selection(sel.clone());
    config.pinned = vec![sel[4].topic.clone()];

    let hub = seed_hub(catalog, 3, 6, 20, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    let mut h = make_indices_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        config,
        (1000.0, 680.0),
        Some("acct_1"),
        true,
    );
    wait_until_loaded(&mut h, 3);

    assert!(widget_ref(&h).view().quota_bar_visible());
    assert_eq!(widget_ref(&h).engine().overflow_count(), 3);

    let trim_btn = widget_ref(&h).view().quota_trim_btn_node();
    h.click_node(trim_btn);
    h.pump_until_idle(60);

    assert_eq!(widget_ref(&h).engine().overflow_count(), 0);
    assert_eq!(widget_ref(&h).config_ref().selection().len(), 3);
    assert!(
        widget_ref(&h)
            .config_ref()
            .selection()
            .iter()
            .any(|s| s.topic == sel[4].topic)
    );

    let first_topic = widget_ref(&h).engine().topic(UniverseId(0)).clone();
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::InspectTopic(first_topic.clone()));
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().inspector().presentation(),
        InspectorPresentation::Docked
    );
    assert_eq!(widget_ref(&h).selected_topic(), Some(&first_topic));

    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(40);
    assert_ne!(widget_ref(&h).selected_topic(), Some(&first_topic));

    let cur = widget_ref(&h).selected_topic().cloned().expect("selected");
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::CopySummary(cur.clone()));
    h.pump_until_idle(40);
    assert!(
        h.spy
            .clipboard()
            .last()
            .is_some_and(|txt| txt.contains(cur.code()))
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().inspector().presentation(),
        InspectorPresentation::Closed
    );
}

#[test]
fn empty_selection_featured_cta_compare_limit_toast_and_heatmap_sizing_work() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(16);
    let config = MarketIndicesConfig::default();

    let hub = seed_hub(catalog, 16, 16, 16, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    let mut h = make_indices_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        config,
        (1000.0, 680.0),
        Some("acct_1"),
        false,
    );
    h.pump_until(std::time::Duration::from_secs(3), |harness| {
        widget_ref(harness).catalog_ref().is_some()
    });
    h.pump_until_idle(40);

    assert!(widget_ref(&h).config_ref().selection().is_empty());
    widget_mut(&mut h)
        .on_surface_action_for_test(widget_market_indices::model::ACTION_ADD_FEATURED);
    let _ = h.pump_frame(16.6);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).config_ref().selection().is_empty());

    let sel_topics: Vec<MarketIndexTopic> = widget_ref(&h)
        .config_ref()
        .selection()
        .iter()
        .map(|s| s.topic.clone())
        .collect();
    for topic in sel_topics.iter().take(7) {
        widget_mut(&mut h)
            .view()
            .actions_queue()
            .borrow_mut()
            .push(ViewAction::ToggleCompare(topic.clone()));
    }
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().compare_topics.len(), 6);

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::SwitchView(MarketIndicesView::Heatmap));
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::SetHeatmapSizing(
            HeatmapSizing::VolatilityWeighted,
        ));
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().heatmap_sizing,
        HeatmapSizing::VolatilityWeighted
    );
    assert!(widget_ref(&h).view().heatmap().visible_tile_count() > 0);
}

#[test]
fn table_sort_cycle_drag_reorder_and_selector_global_search_work() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(32);
    let sel = make_selection_from_catalog(&catalog, 6);
    let mut config = MarketIndicesConfig {
        view: MarketIndicesView::Table,
        ..MarketIndicesConfig::default()
    };
    config.set_selection(sel.clone());

    let hub = seed_hub(catalog, 32, 6, 12, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    let mut h = make_indices_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        config,
        (960.0, 640.0),
        Some("acct_1"),
        false,
    );
    wait_until_loaded(&mut h, 6);

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::CycleSortColumn(MarketIndicesSortColumn::Latest));
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().sort.is_some());

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::ReorderSelection {
            from_topic: sel[0].topic.clone(),
            to_topic: sel[2].topic.clone(),
        });
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().sort.is_none());
    assert_eq!(
        widget_ref(&h).config_ref().selection()[2].topic,
        sel[0].topic
    );

    let add_btn = widget_ref(&h).view().add_btn_node();
    h.click_node(add_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().selector().is_open());

    widget_mut(&mut h)
        .view_mut()
        .selector_mut()
        .set_query_for_test("IDX_0029");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).view().selector().filtered_count(), 1);

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::CloseSelector);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().selector().is_open());

    hub.publish_market_index_quote(make_quote(sel[0].topic.code(), 0, 1, now_ms));
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::OpenContextMenu {
            topic: sel[0].topic.clone(),
            pos: LogicalPoint::new(ui::math::px(120.0), ui::math::px(120.0)),
        });
    h.pump_until_idle(100);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
}

trait TestSurfaceActionExt {
    fn on_surface_action_for_test(&mut self, action_id: u16);
}

impl TestSurfaceActionExt for MarketIndicesWidget {
    fn on_surface_action_for_test(&mut self, action_id: u16) {
        self.view().actions_queue().borrow_mut().push(
            if action_id == widget_market_indices::model::ACTION_ADD_FEATURED {
                ViewAction::AddFeatured
            } else {
                ViewAction::OpenSelector
            },
        );
    }
}
