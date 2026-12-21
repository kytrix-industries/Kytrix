use std::{sync::Arc, time::Duration};

use audio::hub::AudioHub;
use data_core::download::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::memory::InMemoryKytrixHub;
use ui::{
    event::{InputKind, KeyCode, Modifiers, ScrollDelta, ScrollPhase},
    math::{LogicalPoint, px},
};
use widget::headless::{assertions::assert_no_visible_text_overlap, harness::WidgetHarness};
use widget_news::{
    clock::{ManualNewsClock, NewsClock},
    config::{NewsConfig, NewsViewMode},
    engine::MAX_SESSION_ITEMS,
    view::{ToolbarTier, news_render_counters, reset_news_render_counters},
};

use crate::fixtures::{
    MockLocalTranslationService, NewsItemBuilder, click_slot_visual, default_now_ms,
    first_visible_item_slot, make_1k_news, make_news_harness, make_test_audio_hub, push_news_item,
    push_news_snapshot, right_click_slot, setup_hub, slot_visual_center, slot_visual_rect,
    wait_for_items, wait_for_subscription, wheel_feed_down, widget_ref,
};

fn build_1k_harness(
    size: (f32, f32),
    view_mode: NewsViewMode,
    translator: Option<Arc<MockLocalTranslationService>>,
) -> (
    WidgetHarness,
    Arc<InMemoryKytrixHub>,
    Arc<ManualNewsClock>,
    Arc<AudioHub>,
) {
    reset_news_render_counters();
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let config = NewsConfig {
        view_mode,
        ..NewsConfig::default()
    };
    let mut h = make_news_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        translator,
        config,
        size,
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(&hub, make_1k_news(now));
    wait_for_items(&mut h, MAX_SESSION_ITEMS);
    (h, hub, clock, audio)
}

#[test]
fn idle_10_frames_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn wide_screen_draw_calls_within_budget() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(40);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 40,
        "wide draw_calls={draw_calls} limit=40"
    );
}

#[test]
fn narrow_screen_draw_calls_within_budget() {
    let (mut h, _, _, _) = build_1k_harness((320.0, 680.0), NewsViewMode::Feed, None);
    h.pump_until_idle(40);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 36,
        "narrow draw_calls={draw_calls} limit=36"
    );
}

#[test]
fn headlines_1k_scroll_zero_layout_zero_pool_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Headlines, None);
    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    let slot = first_visible_item_slot(&h);
    let (sx, sy) = slot_visual_center(&h, slot);

    let mut max_delta = 0usize;
    for step in 0..20 {
        let dy = if step < 10 { 220.0 } else { -220.0 };
        h.headless.inject_input(
            h.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(sx), px(sy)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "headlines scroll step {step} triggered layout"
        );
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    let counters = news_render_counters();
    assert_eq!(max_delta, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn feed_sub_row_scroll_100pct_motion_only() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(40);
    let slot = first_visible_item_slot(&h);
    let (sx, sy) = slot_visual_center(&h, slot);
    h.wheel_px(sx, sy, 0.0, 24.0, Modifiers::empty());
    h.pump_until_idle(60);
    reset_news_render_counters();

    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(8.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    let counters = news_render_counters();
    assert!(!out.did_layout, "sub-row scroll triggered layout");
    assert!(!out.did_paint, "sub-row scroll triggered paint");
    assert_eq!(counters.slot_content_updates, 0);
    assert!(counters.motion_only_frames >= 1);
}

#[test]
fn feed_1k_full_sweep_zero_node_churn_bounded_pool() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    let pool_len = widget_ref(&h).view().expect("view").row_slot_count();
    assert!(pool_len > 0 && pool_len <= 40);

    let mut max_delta = 0usize;
    for step in 0..24 {
        let dy = if step < 12 { 320.0 } else { -320.0 };
        wheel_feed_down(&mut h, 1, dy);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
        assert_eq!(
            widget_ref(&h).view().expect("view").row_slot_count(),
            pool_len
        );
    }
    assert_eq!(max_delta, 0);
    assert_eq!(news_render_counters().slot_pool_rebuilds, 0);
}

#[test]
fn sticky_day_header_push_zero_layout_zero_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    let second_header_y = {
        let eng = widget_ref(&h).engine();
        let row_idx = eng.day_headers[1].0;
        eng.row_offsets[row_idx]
    };
    let target_y = (second_header_y - 12.0).max(0.0);
    let cur_y = widget_ref(&h).scroll_y();
    let delta = target_y - cur_y;

    let slot = first_visible_item_slot(&h);
    let (sx, sy) = slot_visual_center(&h, slot);
    let scroll_to_approach = delta - 120.0;
    h.wheel_px(sx, sy, 0.0, scroll_to_approach, Modifiers::empty());
    h.pump_until_idle(60);

    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    let remaining = target_y - widget_ref(&h).scroll_y();
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(remaining))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout, "sticky push triggered layout");
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(news_render_counters().sticky_header_rebuilds, 0);
    let sticky_state = widget_ref(&h)
        .engine()
        .sticky_day_header_at(widget_ref(&h).scroll_y())
        .expect("sticky state");
    assert!(sticky_state.push_y < 0.0);
}

#[test]
fn paused_50_live_arrivals_zero_row_updates() {
    let (mut h, hub, clock, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    let pause_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pause live stream"))
        .expect("pause btn")
        .id;
    h.click_node(pause_btn);
    h.pump_until_idle(20);
    assert!(widget_ref(&h).engine().paused);

    reset_news_render_counters();
    let base_ms = clock.now_ms().as_i64();
    for i in 0..50i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("paused_50_{i}"),
                base_ms + (i + 1) * 100,
                &format!("Paused arrival {i}"),
            )
            .build(),
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().paused_staging.len() == 50
    });
    h.pump_until_idle(40);

    let counters = news_render_counters();
    assert_eq!(counters.slot_content_updates, 0);
    assert_eq!(counters.slot_layout_mutations, 0);
}

#[test]
fn scroll_anchor_lock_live_arrival_zero_jump_zero_node_delta() {
    let (mut h, hub, clock, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    wheel_feed_down(&mut h, 4, 150.0);
    h.pump_until_idle(60);

    let scroll_before = widget_ref(&h).scroll_y();
    assert!(scroll_before > 100.0);
    let anchor_slot = first_visible_item_slot(&h);
    let anchor_wire = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_wire_id(anchor_slot)
        .expect("anchor wire");
    let (_, anchor_y_before, _, _) = slot_visual_rect(&h, anchor_slot);
    let base_nodes = h.dom_nodes().len();

    let base_ms = clock.now_ms().as_i64();
    push_news_item(
        &hub,
        NewsItemBuilder::new("anchor_new", base_ms + 5_000, "New item above anchor").build(),
    );
    clock.advance_ms(2_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().unseen_above_count == 1
    });
    h.pump_until_idle(140);

    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(widget_ref(&h).scroll_y() > scroll_before);
    let after_slot =
        find_slot_for_wire_opt(&h, anchor_wire.as_str()).expect("anchor still visible");
    let (_, anchor_y_after, _, _) = slot_visual_rect(&h, after_slot);
    assert!((anchor_y_after - anchor_y_before).abs() < 1.0);
}

fn find_slot_for_wire_opt(h: &WidgetHarness, wire_id: &str) -> Option<usize> {
    let view = widget_ref(h).view()?;
    (0..view.row_slot_count()).find(|&idx| view.row_slot_wire_id(idx).as_deref() == Some(wire_id))
}

#[test]
fn top_20_live_prepend_zero_node_delta_zero_pool_rebuild() {
    let (mut h, hub, clock, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    let base_ms = clock.now_ms().as_i64();

    for i in 0..20i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("top20_{i}"),
                base_ms + (i + 1) * 500,
                &format!("Top live item {i}"),
            )
            .build(),
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id("top20_19").is_some()
    });
    clock.advance_ms(2_000);
    h.pump_until_idle(140);

    let counters = news_render_counters();
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn relative_clock_1hz_tick_zero_layout_and_parked_paint() {
    reset_news_render_counters();
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_news_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("rel_1", now.as_i64() - 125_000, "Two minute old dispatch")
                .build(),
        ],
    );
    wait_for_items(&mut h, 1);

    let base_nodes = h.dom_nodes().len();
    for _ in 0..10 {
        clock.advance_ms(1_000);
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "1Hz tick triggered layout");
        assert!(!out.did_paint, "parked 1Hz tick triggered paint");
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }

    clock.advance_ms(60_000);
    let crossed = h.pump_frame(16.6);
    assert!(!crossed.did_layout);
    assert_eq!(h.dom_nodes().len(), base_nodes);
}

#[test]
fn search_keystrokes_zero_toolbar_zero_pool_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    reset_news_render_counters();

    let search_input = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && h.window().editor_text(n.id).is_some())
        .expect("search input")
        .id;
    h.click_node(search_input);
    h.pump_frames(2, 16.6);
    for ch in ["b", "i", "t", "c", "o", "i", "n"] {
        h.type_text(ch);
        h.pump_frame(16.6);
    }
    h.pump_until_idle(20);

    let counters = news_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn filter_toggle_zero_toolbar_zero_pool_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    reset_news_render_counters();

    for label in ["Crypto", "Political", "All"] {
        h.click_text(label);
        h.pump_until_idle(20);
    }

    let counters = news_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn flash_decay_zero_node_delta_and_respects_reduce_motion() {
    let (mut h, hub, clock, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    let base_nodes = h.dom_nodes().len();

    let t1 = clock.now_ms().as_i64() + 1_000;
    push_news_item(
        &hub,
        NewsItemBuilder::new("fl_1", t1, "[BREAKING] Live flash item").build(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id("fl_1").is_some()
    });
    assert_eq!(h.dom_nodes().len(), base_nodes);
    let now_s = h.window().clock_s();
    assert!(widget_ref(&h).flash_tracker().has_active(now_s, false));

    for tick in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "flash decay tick {tick} caused layout={} paint={}",
            out.did_layout,
            out.did_paint
        );
    }

    h.pump_until_idle(140);
    assert_eq!(h.dom_nodes().len(), base_nodes);

    h.set_reduce_motion(true);
    h.pump_until_idle(20);
    let t2 = clock.now_ms().as_i64() + 1_000;
    push_news_item(
        &hub,
        NewsItemBuilder::new("fl_rm", t2, "[BREAKING] Reduce motion flash item").build(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id("fl_rm").is_some()
    });
    let rm_s = h.window().clock_s();
    assert!(!widget_ref(&h).flash_tracker().has_active(rm_s, true));
    assert!(!h.window().has_active_animations());
}

#[test]
fn docked_inspector_arrow_nav_zero_inspector_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((980.0, 720.0), NewsViewMode::Feed, None);
    let slot = first_visible_item_slot(&h);
    click_slot_visual(&mut h, slot);
    assert!(widget_ref(&h).view().expect("view").docked_inspector_open());

    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    let root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(root, false);
    }

    for _ in 0..8 {
        h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
        h.pump_until_idle(60);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    assert_eq!(news_render_counters().inspector_rebuilds, 0);
}

#[test]
fn async_translation_arrival_zero_pool_zero_toolbar_rebuild() {
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Ready,
    ));
    let (mut h, _, _, _) = build_1k_harness(
        (960.0, 700.0),
        NewsViewMode::Feed,
        Some(Arc::clone(&translator)),
    );
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);

    reset_news_render_counters();
    let auto_tr_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Auto-translate"))
        .expect("auto translate btn")
        .id;
    h.click_node(auto_tr_btn);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);
    h.pump_until_idle(40);

    let counters = news_render_counters();
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert_eq!(counters.toolbar_rebuilds, 0);
}

#[test]
fn stale_translation_generation_dropped_zero_paint() {
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Ready,
    ));
    translator.set_delay(Some(Duration::from_millis(200)));
    let (mut h, _, _, _) = build_1k_harness(
        (960.0, 700.0),
        NewsViewMode::Feed,
        Some(Arc::clone(&translator)),
    );
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);

    let auto_tr_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Auto-translate"))
        .expect("auto translate btn")
        .id;
    h.click_node(auto_tr_btn);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);

    h.set_language(Locale::En);
    h.pump_until_idle(20);
    reset_news_render_counters();

    std::thread::sleep(Duration::from_millis(250));
    let out = h.pump_frame(16.6);
    assert!(!out.did_paint);
    assert_eq!(news_render_counters().slot_content_updates, 0);
}

#[test]
fn width_tier_resize_zero_text_overlap() {
    let (mut h, _, _, _) = build_1k_harness((920.0, 700.0), NewsViewMode::Feed, None);
    let mut tier = None;
    for &(w, expected) in &[
        (320.0, ToolbarTier::Narrow),
        (560.0, ToolbarTier::Medium),
        (920.0, ToolbarTier::Wide),
    ] {
        tier = Some(ToolbarTier::resolve(w, tier));
        assert_eq!(tier, Some(expected));
        h.resize(w, 700.0);
        h.pump_until_idle(40);
        assert_no_visible_text_overlap(h.window());
    }
}

#[test]
fn overlays_open_close_5x_zero_node_leak() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    let base_nodes = h.dom_nodes().len();
    assert_eq!(h.window().open_overlay_count(), 0);

    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    let alerts_btn = widget_ref(&h).view().expect("view").alerts_trigger_node();

    for iter in 0..5 {
        h.click_node(filter_btn);
        h.pump_until_idle(30);
        assert!(h.window().open_overlay_count() >= 1);
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(30);
        assert_eq!(h.window().open_overlay_count(), 0);
        assert_eq!(
            h.dom_nodes().len(),
            base_nodes,
            "filter popover leaked nodes at iter {iter}"
        );

        h.click_node(alerts_btn);
        h.pump_until_idle(30);
        assert!(h.window().open_overlay_count() >= 1);
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(30);
        assert_eq!(h.window().open_overlay_count(), 0);
        assert_eq!(
            h.dom_nodes().len(),
            base_nodes,
            "alerts popover leaked nodes at iter {iter}"
        );

        let slot = first_visible_item_slot(&h);
        right_click_slot(&mut h, slot);
        assert!(h.window().open_overlay_count() >= 1);
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(30);
        assert_eq!(h.window().open_overlay_count(), 0);
        assert_eq!(
            h.dom_nodes().len(),
            base_nodes,
            "context menu leaked nodes at iter {iter}"
        );
    }
    assert_eq!(h.dom_nodes().len(), base_nodes);

    h.resize(520.0, 680.0);
    h.pump_until_idle(40);
    let narrow_base = h.dom_nodes().len();
    for _ in 0..5 {
        let slot = first_visible_item_slot(&h);
        click_slot_visual(&mut h, slot);
        assert!(widget_ref(&h).view().expect("view").modal_inspector_open());
        assert!(h.window().open_overlay_count() >= 1);
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(20);
        assert!(!widget_ref(&h).view().expect("view").modal_inspector_open());
        assert_eq!(h.window().open_overlay_count(), 0);
    }
    assert_eq!(h.dom_nodes().len(), narrow_base);
}

#[test]
fn burst_20_live_alerts_coalesce_to_single_toast_and_unmount_cancels() {
    let (mut h, hub, clock, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.spy.clear_toasts();
    let base_ms = clock.now_ms().as_i64();

    for i in 0..20i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("burst20_{i}"),
                base_ms + (i + 1) * 100,
                &format!("[BREAKING] Burst story #{i}"),
            )
            .build(),
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    clock.advance_ms(2_000);
    h.pump_until_idle(140);
    assert!(
        h.spy.toasts().len() <= 1,
        "expected <= 1 coalesced toast, got {}",
        h.spy.toasts().len()
    );

    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    h.click_node(filter_btn);
    h.pump_until_idle(20);

    let empty_ws = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Empty", window, reactive, &h.registry, &h.host)
            .expect("empty ws")
    };
    h.pump_until_idle(40);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert!(h.window().children(h.window().portal_root()).is_empty());
    let _ = empty_ws;
}
