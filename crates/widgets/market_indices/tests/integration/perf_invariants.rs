use std::{sync::Arc, time::Duration};

use kytrix_model::calendar::{CalendarSourceTier, MarketCalendarState, test_default_calendar};
use ui::{
    event::{InputKind, KeyCode, Modifiers},
    math::{LogicalPoint, px},
};
use widget::headless::{assertions::assert_no_visible_text_overlap, harness::WidgetHarness};
use widget_market_indices::{
    clock::{ManualIndicesClock, MarketIndicesClock},
    config::{
        MarketIndicesConfig, MarketIndicesSort, MarketIndicesSortColumn, MarketIndicesView,
        SortDirection,
    },
    engine::{MarketIndicesEngine, MarketIndicesFilter, UniverseId},
    flash::IndexFlashTracker,
    format::format_countdown_hms,
    model::{MarketIndexDirection, MarketIndexQuote, MarketIndexTopic, prepare_catalog},
    service::MarketIndicesService,
    view::{
        common::{TableWidthTier, ViewAction},
        inspector::InspectorPresentation,
    },
    widget::MarketIndicesWidget,
};

use crate::fixtures::{
    default_now_ms, make_catalog, make_indices_harness, make_intraday_series, make_quote,
    make_selection_from_catalog, seed_hub, ts, wait_until_loaded, widget_mut, widget_ref,
};

fn build_256_harness(
    view: MarketIndicesView,
    size: (f32, f32),
    with_calendar: bool,
) -> (
    WidgetHarness,
    Arc<kytrix_model::memory::InMemoryKytrixHub>,
    Arc<ManualIndicesClock>,
) {
    MarketIndicesWidget::reset_render_counters();
    let now_ms = default_now_ms();
    let catalog = make_catalog(4_096);
    let sel = make_selection_from_catalog(&catalog, 256);
    let mut config = MarketIndicesConfig {
        view,
        compare_topics: sel.iter().take(6).map(|s| s.topic.clone()).collect(),
        ..MarketIndicesConfig::default()
    };
    config.set_selection(sel);

    let hub = seed_hub(catalog, 256, 256, 48, now_ms);
    if with_calendar {
        hub.set_market_calendar(MarketCalendarState {
            calendar: test_default_calendar(),
            generation: 1,
            source_tier: CalendarSourceTier::EmbeddedBaseline,
            syncing: false,
            last_synced_at_ms: None,
            last_error: None,
        });
    }
    let clock = Arc::new(ManualIndicesClock::new(now_ms));
    let mut h = make_indices_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        config,
        size,
        Some("acct_1"),
        with_calendar,
    );
    wait_until_loaded(&mut h, 256);
    (h, hub, clock)
}

#[test]
fn inv_01_initial_mount_has_two_header_children_and_four_tabs() {
    let (h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let header_slot = h
        .manager
        .stage()
        .pane_chrome_nodes(&h.primary_pane)
        .expect("chrome")
        .header_slot;
    assert_eq!(h.window().children(header_slot).len(), 2);
    assert_eq!(widget_ref(&h).view().header_tabs().tabs().len(), 4);
}

#[test]
fn inv_02_steady_state_idle_frames_zero_layout_zero_paint() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Table, (1040.0, 720.0), false);
    h.pump_until_idle(60);
    for _ in 0..5 {
        let out = h.pump_frame(16.6);
        assert!(out.idle);
        assert!(!out.did_layout);
        assert!(!out.did_paint);
    }
}

#[test]
fn inv_03_grid_live_quote_burst_updates_slots_without_pool_rebuild_or_layout_churn() {
    let (mut h, hub, clock) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let base_counters = MarketIndicesWidget::render_counters();
    let now_ms = MarketIndicesClock::now_ms(&*clock);
    for i in 0..16usize {
        let code = format!("IDX_{i:04}");
        hub.publish_market_index_quote(make_quote(&code, i, 5, now_ms));
    }
    let mut layout_frames = 0usize;
    let mut settled = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let out = h.pump_frame(16.6);
        layout_frames += usize::from(out.did_layout);
        if MarketIndicesWidget::render_counters().slot_updates > base_counters.slot_updates
            && out.idle
        {
            settled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(settled);
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(after.slot_pool_rebuilds, base_counters.slot_pool_rebuilds);
    assert!(after.slot_updates > base_counters.slot_updates);
    assert_eq!(layout_frames, 0);
}

#[test]
fn inv_04_table_live_quote_burst_never_rebuilds_slot_pool_and_zero_layout() {
    let (mut h, hub, clock) = build_256_harness(MarketIndicesView::Table, (1040.0, 720.0), false);
    let base_counters = MarketIndicesWidget::render_counters();
    let now_ms = MarketIndicesClock::now_ms(&*clock);
    for i in 0..24usize {
        let code = format!("IDX_{i:04}");
        hub.publish_market_index_quote(make_quote(&code, i, 7, now_ms));
    }
    let mut layout_frames = 0usize;
    let mut settled = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let out = h.pump_frame(16.6);
        layout_frames += usize::from(out.did_layout);
        if MarketIndicesWidget::render_counters().slot_updates > base_counters.slot_updates
            && out.idle
        {
            settled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(settled);
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(after.slot_pool_rebuilds, base_counters.slot_pool_rebuilds);
    assert!(after.slot_updates > base_counters.slot_updates);
    assert_eq!(layout_frames, 0);
}

#[test]
fn inv_05_heatmap_equal_live_quote_updates_zero_layout_rebuild() {
    let (mut h, hub, clock) = build_256_harness(MarketIndicesView::Heatmap, (1040.0, 720.0), false);
    let base_counters = MarketIndicesWidget::render_counters();
    let now_ms = MarketIndicesClock::now_ms(&*clock);
    for i in 0..16usize {
        let code = format!("IDX_{i:04}");
        hub.publish_market_index_quote(make_quote(&code, i, 9, now_ms));
    }
    let mut layout_frames = 0usize;
    let mut updated = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let out = h.pump_frame(16.6);
        layout_frames += usize::from(out.did_layout);
        if MarketIndicesWidget::render_counters().slot_updates > base_counters.slot_updates
            && out.idle
        {
            updated = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(updated);
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(
        after.heatmap_layout_rebuilds,
        base_counters.heatmap_layout_rebuilds
    );
    assert_eq!(layout_frames, 0);
}

#[test]
fn inv_06_compare_live_quote_updates_zero_slot_pool_rebuild() {
    let (mut h, hub, clock) = build_256_harness(MarketIndicesView::Compare, (1040.0, 720.0), false);
    let base_counters = MarketIndicesWidget::render_counters();
    let prev_ts = widget_ref(&h)
        .engine()
        .quote(UniverseId(0))
        .expect("initial quote")
        .timestamp
        .as_i64();
    let now_ms = MarketIndicesClock::now_ms(&*clock);
    for i in 0..10usize {
        let code = format!("IDX_{i:04}");
        hub.publish_market_index_quote(make_quote(&code, i, 11, ts(now_ms.as_i64() + 5_000)));
    }
    let mut layout_frames = 0usize;
    let mut ingested = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let out = h.pump_frame(16.6);
        layout_frames += usize::from(out.did_layout);
        let curr_ts = widget_ref(&h)
            .engine()
            .quote(UniverseId(0))
            .map_or(0, |q| q.timestamp.as_i64());
        if curr_ts > prev_ts && out.idle {
            ingested = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(ingested);
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(after.slot_pool_rebuilds, base_counters.slot_pool_rebuilds);
    assert_eq!(layout_frames, 0);
}

#[test]
fn inv_07_grid_scroll_256_items_uses_gpu_translate_with_zero_pool_rebuild() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let base_counters = MarketIndicesWidget::render_counters();
    h.wheel_px(500.0, 360.0, 0.0, -240.0, Modifiers::empty());
    let mut layout_frames = 0usize;
    for _ in 0..100 {
        let out = h.pump_frame(16.6);
        layout_frames += usize::from(out.did_layout);
        if out.idle {
            break;
        }
    }
    assert!(widget_ref(&h).view().grid().scroll_offset() > 0.0);
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(after.slot_pool_rebuilds, base_counters.slot_pool_rebuilds);
    assert_eq!(layout_frames, 0);
}

#[test]
fn inv_08_table_scroll_256_items_uses_gpu_translate_with_zero_pool_rebuild_and_zero_layout() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Table, (1040.0, 720.0), false);
    let base_counters = MarketIndicesWidget::render_counters();
    h.wheel_px(500.0, 360.0, 0.0, -300.0, Modifiers::empty());
    let mut layout_frames = 0usize;
    for _ in 0..100 {
        let out = h.pump_frame(16.6);
        layout_frames += usize::from(out.did_layout);
        if out.idle {
            break;
        }
    }
    assert!(widget_ref(&h).view().table().scroll_offset() > 0.0);
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(after.slot_pool_rebuilds, base_counters.slot_pool_rebuilds);
    assert_eq!(layout_frames, 0);
}

#[test]
fn inv_09_selector_scroll_4096_items_zero_pool_rebuild_and_zero_layout() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let add_btn = widget_ref(&h).view().add_btn_node();
    h.click_node(add_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().selector().is_open());
    assert_eq!(widget_ref(&h).view().selector().filtered_count(), 4_096);

    let before = MarketIndicesWidget::render_counters();
    for step in 1..=5usize {
        widget_mut(&mut h)
            .view_mut()
            .selector_mut()
            .set_scroll_for_test((step as f32) * 340.0);
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
    }
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(after.selector_pool_rebuilds, before.selector_pool_rebuilds);
}

#[test]
fn inv_10_selector_search_4096_items_zero_pool_rebuild() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let add_btn = widget_ref(&h).view().add_btn_node();
    h.click_node(add_btn);
    h.pump_until_idle(40);
    let before = MarketIndicesWidget::render_counters();
    widget_mut(&mut h)
        .view_mut()
        .selector_mut()
        .set_query_for_test("IDX_40");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().selector().filtered_count() < 4_096);
    let after = MarketIndicesWidget::render_counters();
    assert_eq!(after.selector_pool_rebuilds, before.selector_pool_rebuilds);
}

#[test]
fn inv_11_compare_crosshair_scrub_zero_base_chart_rebuild() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Compare, (1040.0, 720.0), false);
    let base_before = widget_ref(&h).view().compare().compare_base_build_count();
    let counters_before = MarketIndicesWidget::render_counters().compare_base_rebuilds;
    for step in 1..=10usize {
        widget_mut(&mut h)
            .view_mut()
            .compare_mut()
            .set_crosshair_frac_for_test(Some((step as f32) * 0.08));
        h.pump_frame(16.6);
    }
    assert_eq!(
        widget_ref(&h).view().compare().compare_base_build_count(),
        base_before
    );
    assert_eq!(
        MarketIndicesWidget::render_counters().compare_base_rebuilds,
        counters_before
    );
}

#[test]
fn inv_12_inspector_crosshair_scrub_zero_base_chart_rebuild() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let first = widget_ref(&h).engine().topic(UniverseId(0)).clone();
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::InspectTopic(first));
    h.pump_until_idle(40);
    let base_before = widget_ref(&h).view().inspector().base_chart_build_count();
    let counters_before = MarketIndicesWidget::render_counters().inspector_base_rebuilds;
    let pt_len = widget_ref(&h).view().inspector().chart_point_count().max(2);
    for step in 0..8usize {
        widget_mut(&mut h)
            .view_mut()
            .inspector_mut()
            .set_crosshair_index_for_test(Some((step * 3) % pt_len));
        h.pump_frame(16.6);
    }
    assert_eq!(
        widget_ref(&h).view().inspector().base_chart_build_count(),
        base_before
    );
    assert_eq!(
        MarketIndicesWidget::render_counters().inspector_base_rebuilds,
        counters_before
    );
}

#[test]
fn inv_13_flash_tracker_reconcile_transfers_without_spurious_fresh_triggers() {
    let mut tracker = IndexFlashTracker::new();
    let t0 = MarketIndexTopic::from_code("IDX_0000").expect("t");
    let t1 = MarketIndexTopic::from_code("IDX_0001").expect("t");
    tracker.trigger(&t0, MarketIndexDirection::Up, 1.0, false);

    let empty = [None, None];
    let init_curr = [Some(t0.code()), Some(t1.code())];
    let mut actions = Vec::new();
    tracker.reconcile_slots(&init_curr, &empty, 1.1, false, &mut actions);
    assert_eq!(actions.len(), 2);
    assert!(matches!(
        actions[0],
        widget_market_indices::flash::IndexSlotFlashAction::TriggerFresh { .. }
    ));

    let prev = [
        Some(t0.as_smol_str().clone()),
        Some(t1.as_smol_str().clone()),
    ];
    let curr = [Some(t1.code()), Some(t0.code())];
    tracker.reconcile_slots(&curr, &prev, 1.3, false, &mut actions);
    assert_eq!(actions.len(), 2);
    assert!(matches!(
        actions[1],
        widget_market_indices::flash::IndexSlotFlashAction::TransferRemaining { .. }
    ));
}

#[test]
fn inv_14_reduce_motion_suppresses_all_flash_triggers() {
    let mut tracker = IndexFlashTracker::new();
    let t0 = MarketIndexTopic::from_code("IDX_0000").expect("t");
    tracker.trigger(&t0, MarketIndexDirection::Up, 1.0, true);
    assert!(!tracker.has_active(1.05, false));
}

#[test]
fn inv_15_hover_card_debounces_180ms_and_reuses_persistent_handle_without_rebuild() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let base_hc_rebuilds = MarketIndicesWidget::render_counters().hover_card_rebuilds;
    let first = widget_ref(&h).engine().topic(UniverseId(0)).clone();
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::HoverTargetChanged {
            topic: Some(first),
            pos: LogicalPoint::new(px(180.0), px(200.0)),
        });
    h.pump_frame(50.0);
    assert!(!widget_ref(&h).view().hover_card_visible());
    h.pump_frame(200.0);
    h.pump_frame(16.6);
    assert!(widget_ref(&h).view().hover_card_visible());
    assert_eq!(
        MarketIndicesWidget::render_counters().hover_card_rebuilds,
        base_hc_rebuilds
    );
}

#[test]
fn inv_16_inspector_open_suppresses_hover_card_immediately() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let first = widget_ref(&h).engine().topic(UniverseId(0)).clone();
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::HoverTargetChanged {
            topic: Some(first.clone()),
            pos: LogicalPoint::new(px(180.0), px(200.0)),
        });
    h.pump_frame(220.0);
    h.pump_frame(16.6);
    assert!(widget_ref(&h).view().hover_card_visible());

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::InspectTopic(first));
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().hover_card_visible());
}

#[test]
fn inv_17_countdown_1hz_timer_inactive_in_table_and_heatmap_without_inspector() {
    let (mut h_tbl, _, _) = build_256_harness(MarketIndicesView::Table, (1040.0, 720.0), true);
    assert!(!widget_mut(&mut h_tbl).is_countdown_wake_active());

    let (mut h_hm, _, _) = build_256_harness(MarketIndicesView::Heatmap, (1040.0, 720.0), true);
    assert!(!widget_mut(&mut h_hm).is_countdown_wake_active());
}

#[test]
fn inv_18_countdown_1hz_timer_active_only_when_countdown_visible_and_updates_paint_only() {
    let (mut h, _, clock) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), true);
    h.pump_until_idle(40);
    let has_cd = (0..widget_ref(&h).engine().len()).any(|i| {
        widget_ref(&h)
            .engine()
            .session(UniverseId(i as u16))
            .seconds_until_next
            .is_some()
    });
    assert!(has_cd);
    assert!(widget_mut(&mut h).is_countdown_wake_active());

    let target_topic = widget_ref(&h)
        .view()
        .grid()
        .card_slot_topic(0)
        .cloned()
        .expect("visible card 0");
    let target_id = widget_ref(&h)
        .engine()
        .id_of(&target_topic)
        .expect("target id");
    let before_secs = widget_ref(&h)
        .engine()
        .session(target_id)
        .seconds_until_next
        .expect("target countdown");
    let before_cd = format_countdown_hms(before_secs);
    assert!(
        h.dom_nodes()
            .iter()
            .any(|n| n.visible && n.text.as_deref() == Some(before_cd.as_str()))
    );
    let before_item_ver = widget_ref(&h).engine().item_version(target_id);
    let before_proj_ver = widget_ref(&h).engine().projection_version();

    clock.advance_ms(1_000);
    let mut layout_frames = 0usize;
    let mut ticked = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let out = h.pump_frame(16.6);
        layout_frames += usize::from(out.did_layout);
        let cur_secs = widget_ref(&h)
            .engine()
            .session(target_id)
            .seconds_until_next;
        if cur_secs.is_some_and(|s| s < before_secs) && out.idle {
            ticked = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ticked);
    assert_eq!(layout_frames, 0);
    assert_eq!(
        widget_ref(&h).engine().item_version(target_id),
        before_item_ver
    );
    assert_eq!(
        widget_ref(&h).engine().projection_version(),
        before_proj_ver
    );
    let after_secs = widget_ref(&h)
        .engine()
        .session(target_id)
        .seconds_until_next
        .expect("after countdown");
    let after_cd = format_countdown_hms(after_secs);
    assert_ne!(after_cd, before_cd);
    assert!(
        h.dom_nodes()
            .iter()
            .any(|n| n.visible && n.text.as_deref() == Some(after_cd.as_str()))
    );
}

#[test]
fn inv_19_sort_500ms_throttle_coalesces_mid_burst_and_settles_after_window() {
    let raw_catalog = make_catalog(8);
    let catalog = prepare_catalog(raw_catalog.clone()).expect("catalog");
    let sel = make_selection_from_catalog(&raw_catalog, 4);
    let mut cfg = MarketIndicesConfig::default();
    cfg.set_selection(sel.clone());
    cfg.group_by_category = false;
    cfg.sort = Some(MarketIndicesSort {
        column: MarketIndicesSortColumn::Latest,
        direction: SortDirection::Desc,
    });
    let mut engine = MarketIndicesEngine::new();
    let t0 = default_now_ms();
    engine.sync_universe(&cfg, Some(&catalog), Some(8), None, t0, None, None);
    let filter = MarketIndicesFilter::default();
    engine.project_if_needed(&cfg, &filter, i18n::locale::Locale::En, t0, true);

    let wire = make_quote(sel[3].topic.code(), 3, 1, ts(t0.as_i64() + 100));
    let mut boosted = MarketIndexQuote::from_wire(&wire).expect("quote");
    boosted.last_price = 99_999.0;
    engine.ingest_quotes(
        &[(sel[3].topic.clone(), boosted)],
        None,
        ts(t0.as_i64() + 100),
    );
    engine.project_if_needed(
        &cfg,
        &filter,
        i18n::locale::Locale::En,
        ts(t0.as_i64() + 100),
        false,
    );
    assert!(engine.is_sort_pending_throttle());

    engine.project_if_needed(
        &cfg,
        &filter,
        i18n::locale::Locale::En,
        ts(t0.as_i64() + 600),
        false,
    );
    assert!(!engine.is_sort_pending_throttle());
    assert_eq!(engine.ordered_item_ids()[0], UniverseId(3));
}

#[test]
fn inv_20_quote_channel_coalesces_rapid_ticks_for_same_topic() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let now_ms = default_now_ms();
    let catalog = make_catalog(4);
    let hub = seed_hub(catalog, 4, 4, 0, now_ms);
    let mut svc = MarketIndicesService::new(
        hub.clone(),
        None,
        rt.handle().clone(),
        ui::runtime::types::Dispatcher::new(),
    );
    let topics: Arc<[MarketIndexTopic]> =
        vec![MarketIndexTopic::from_code("IDX_0000").expect("t")].into();
    let _guard = rt.enter();
    svc.start_quotes(topics);
    rt.block_on(tokio::time::sleep(Duration::from_millis(20)));
    for step in 1..=10i64 {
        hub.publish_market_index_quote(make_quote("IDX_0000", 0, step, now_ms));
    }
    rt.block_on(tokio::time::sleep(Duration::from_millis(30)));
    let drained = svc.take_latest_quotes();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].1.timestamp, ts(now_ms.as_i64() + 10_000));
    svc.shutdown();
}

#[test]
fn inv_21_intraday_channel_preserves_fifo_batch_without_dropping_within_512() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let now_ms = default_now_ms();
    let catalog = make_catalog(32);
    let hub = seed_hub(catalog, 32, 0, 0, now_ms);
    let mut svc = MarketIndicesService::new(
        hub.clone(),
        None,
        rt.handle().clone(),
        ui::runtime::types::Dispatcher::new(),
    );
    let topics: Arc<[MarketIndexTopic]> = (0..32)
        .map(|i| MarketIndexTopic::from_code(&format!("IDX_{i:04}")).expect("t"))
        .collect::<Vec<_>>()
        .into();
    let _guard = rt.enter();
    svc.start_quotes(topics);
    rt.block_on(tokio::time::sleep(Duration::from_millis(20)));
    for i in 0..32usize {
        hub.publish_market_index_intraday(make_intraday_series(
            &format!("IDX_{i:04}"),
            i,
            10,
            now_ms,
        ));
    }
    rt.block_on(tokio::time::sleep(Duration::from_millis(30)));
    let drained = svc.drain_intraday_series();
    assert_eq!(drained.len(), 32);
    svc.shutdown();
}

#[test]
fn inv_22_zero_text_overlap_across_grid_table_heatmap_compare() {
    for view in [
        MarketIndicesView::Grid,
        MarketIndicesView::Table,
        MarketIndicesView::Heatmap,
        MarketIndicesView::Compare,
    ] {
        let (mut h, _, _) = build_256_harness(view, (1040.0, 720.0), false);
        h.pump_until_idle(40);
        assert_no_visible_text_overlap(h.window());
    }
}

#[test]
fn inv_23_responsive_table_width_tiers_adapt_across_minimal_compact_standard_full() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Table, (960.0, 640.0), false);
    assert_eq!(widget_ref(&h).view().table().tier(), TableWidthTier::Full);
    for (w, expected) in [
        (700.0, TableWidthTier::Standard),
        (460.0, TableWidthTier::Compact),
        (340.0, TableWidthTier::Minimal),
    ] {
        h.resize(w, 640.0);
        h.pump_until_idle(40);
        assert_eq!(widget_ref(&h).view().table().tier(), expected);
    }
}

#[test]
fn inv_24_adaptive_inspector_switches_between_docked_and_modal_at_800px() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (960.0, 640.0), false);
    let first = widget_ref(&h).engine().topic(UniverseId(0)).clone();
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::InspectTopic(first));
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().inspector().presentation(),
        InspectorPresentation::Docked
    );
    h.resize(700.0, 640.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().inspector().presentation(),
        InspectorPresentation::Modal
    );
    h.resize(960.0, 640.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().inspector().presentation(),
        InspectorPresentation::Docked
    );
}

#[test]
fn inv_25_quota_overflow_never_drops_pinned_and_trims_cleanly() {
    let now_ms = default_now_ms();
    let raw_catalog = make_catalog(12);
    let catalog = prepare_catalog(raw_catalog.clone()).expect("catalog");
    let sel = make_selection_from_catalog(&raw_catalog, 8);
    let mut cfg = MarketIndicesConfig::default();
    cfg.set_selection(sel.clone());
    cfg.pinned = vec![sel[6].topic.clone(), sel[7].topic.clone()];

    let mut engine = MarketIndicesEngine::new();
    engine.sync_universe(&cfg, Some(&catalog), Some(4), None, now_ms, None, None);
    assert_eq!(engine.overflow_count(), 4);
    assert_eq!(engine.active_topics().len(), 4);
    assert!(engine.active_topics().contains(&sel[6].topic));
    assert!(engine.active_topics().contains(&sel[7].topic));

    let trimmed = engine.trim_selection_to_quota(cfg.selection(), 4);
    assert_eq!(trimmed.len(), 4);
    assert!(trimmed.iter().any(|s| s.topic == sel[6].topic));
    assert!(trimmed.iter().any(|s| s.topic == sel[7].topic));
}

#[test]
fn inv_26_graceful_calendar_offline_fallback_and_dehydrate_warm_restore() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(8);
    let sel = make_selection_from_catalog(&catalog, 4);
    let mut config = MarketIndicesConfig::default();
    config.set_selection(sel);
    let hub = seed_hub(catalog, 8, 4, 24, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    let mut h = make_indices_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        config,
        (960.0, 640.0),
        Some("acct_1"),
        false,
    );
    wait_until_loaded(&mut h, 4);
    assert!(widget_ref(&h).compiled_calendar().is_none());

    let initial_ws = h.manager.entries()[0].id.clone();
    let other_ws = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Other", window, reactive, &h.registry, &h.host)
            .expect("add workspace")
    };
    h.pump_until_idle(40);
    assert_ne!(other_ws, initial_ws);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&initial_ws, window, reactive, &h.registry, &h.host)
        );
    }
    h.primary_pane = h.manager.stage().pane_ids()[0].clone();
    h.pump_until_idle(40);
    assert!(widget_ref(&h).engine().quote(UniverseId(0)).is_some());
    assert!(!widget_ref(&h).engine().intraday(UniverseId(0)).is_empty());
    let _ = (
        InputKind::PointerMove {
            position: LogicalPoint::ZERO,
            modifiers: Modifiers::empty(),
        },
        KeyCode::Escape,
    );
}

#[test]
fn inv_27_motionless_hover_after_debounce_stabilizes_to_idle_zero_paint() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    h.pump_until_idle(40);
    let first = widget_ref(&h).engine().topic(UniverseId(0)).clone();
    let pos = LogicalPoint::new(px(180.0), px(200.0));
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::HoverTargetChanged {
            topic: Some(first),
            pos,
        });
    h.pump_frame(50.0);
    assert!(!widget_ref(&h).view().hover_card_visible());
    h.pump_frame(200.0);
    h.pump_frame(16.6);
    assert!(widget_ref(&h).view().hover_card_visible());

    h.pump_until_idle(10);
    for frame in 0..10usize {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_paint && !out.did_layout,
            "motionless hover frame {frame} spun: idle={} did_paint={} did_layout={}",
            out.idle,
            out.did_paint,
            out.did_layout
        );
        assert!(widget_ref(&h).view().hover_card_visible());
    }

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::HoverTargetChanged {
            topic: None,
            pos: LogicalPoint::ZERO,
        });
    h.pump_until_idle(20);
    assert!(!widget_ref(&h).view().hover_card_visible());
    let out = h.pump_frame(16.6);
    assert!(out.idle && !out.did_paint && !out.did_layout);
}

#[test]
fn inv_28_compare_and_inspector_crosshair_scrub_zero_dom_churn_and_subsample_noop() {
    let (mut h, _, _) = build_256_harness(MarketIndicesView::Compare, (1040.0, 720.0), false);
    h.pump_until_idle(40);
    let base_nodes = h.dom_nodes().len();
    for step in 1..=10usize {
        widget_mut(&mut h)
            .view_mut()
            .compare_mut()
            .set_crosshair_frac_for_test(Some((step as f32) * 0.08));
        let out = h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        assert!(!out.did_layout);
    }

    widget_mut(&mut h)
        .view_mut()
        .compare_mut()
        .set_crosshair_frac_for_test(Some(24.0 / 47.0));
    h.pump_until_idle(20);
    for jitter in [
        24.0 / 47.0 + 0.0005,
        24.0 / 47.0 + 0.001,
        24.0 / 47.0 - 0.0005,
    ] {
        widget_mut(&mut h)
            .view_mut()
            .compare_mut()
            .set_crosshair_frac_for_test(Some(jitter));
        let out = h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        assert!(out.idle && !out.did_paint && !out.did_layout);
    }

    let first = widget_ref(&h).engine().topic(UniverseId(0)).clone();
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::InspectTopic(first));
    h.pump_until_idle(40);
    let insp_nodes = h.dom_nodes().len();
    let pt_len = widget_ref(&h).view().inspector().chart_point_count().max(2);
    for step in 0..10usize {
        widget_mut(&mut h)
            .view_mut()
            .inspector_mut()
            .set_crosshair_index_for_test(Some((step * 3) % pt_len));
        let out = h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), insp_nodes);
        assert!(!out.did_layout);
    }
}

#[test]
fn inv_29_selector_ignores_background_quote_ticks_and_maintains_category_counts() {
    let (mut h, hub, clock) = build_256_harness(MarketIndicesView::Grid, (1040.0, 720.0), false);
    let add_btn = widget_ref(&h).view().add_btn_node();
    h.click_node(add_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().selector().is_open());

    {
        let w = widget_ref(&h);
        let cat = w.catalog_ref().expect("catalog loaded");
        let selected_set: ahash::AHashSet<MarketIndexTopic> = w
            .config_ref()
            .selection()
            .iter()
            .map(|s| s.topic.clone())
            .collect();
        for (cat_idx, c) in cat.categories.iter().enumerate() {
            let expected = cat.selected_count_in_category(c.code.as_str(), &selected_set);
            assert_eq!(
                w.view().selector().category_selected_count(cat_idx),
                expected
            );
        }
    }

    let syncs_before = widget_ref(&h).view().selector().sync_count();
    let prev_ver = widget_ref(&h).engine().item_version(UniverseId(0));
    let now_ms = MarketIndicesClock::now_ms(&*clock);
    for i in 0..16usize {
        let code = format!("IDX_{i:04}");
        hub.publish_market_index_quote(make_quote(&code, i, 21, ts(now_ms.as_i64() + 5_000)));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut updated = false;
    while std::time::Instant::now() < deadline {
        let out = h.pump_frame(16.6);
        if widget_ref(&h).engine().item_version(UniverseId(0)) > prev_ver && out.idle {
            updated = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(updated);
    assert_eq!(widget_ref(&h).view().selector().sync_count(), syncs_before);
}
