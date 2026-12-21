use std::{sync::Arc, time::Duration};

use audio::hub::AudioHub;
use data_core::download::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::memory::InMemoryKytrixHub;
use ui::{
    event::{InputKind, KeyCode, Modifiers, ScrollDelta, ScrollPhase},
    math::{LogicalPoint, px},
};
use widget::headless::harness::WidgetHarness;
use widget_news::{
    clock::{ManualNewsClock, NewsClock},
    config::{NewsConfig, NewsViewMode},
    engine::MAX_SESSION_ITEMS,
    view::{news_render_counters, reset_news_render_counters},
};

use crate::fixtures::{
    MockLocalTranslationService, NewsItemBuilder, assert_no_painted_text_overflow_or_overlap,
    click_slot_visual, click_text_in_subtree, close_settings_popover, default_now_ms,
    find_slot_for_wire, first_visible_item_slot, make_1k_news, make_news_harness,
    make_test_audio_hub, open_settings_popover, push_news_item, push_news_snapshot,
    right_click_slot, setup_hub, slot_visual_center, slot_visual_rect, wait_for_items,
    wait_for_subscription, wheel_feed_down, widget_ref,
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
fn wide_and_narrow_draw_calls_within_budget() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(40);
    let wide_dc = h.window().last_render_stats().draw_calls;
    assert!(
        wide_dc > 0 && wide_dc <= 36,
        "wide draw_calls={wide_dc} limit=36"
    );

    h.resize(320.0, 680.0);
    h.pump_until_idle(40);
    let narrow_dc = h.window().last_render_stats().draw_calls;
    assert!(
        narrow_dc > 0 && narrow_dc <= 32,
        "narrow draw_calls={narrow_dc} limit=32"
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
fn feed_1k_full_sweep_zero_node_churn_and_zero_overlap() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    let pool_len = widget_ref(&h).view().expect("view").row_slot_count();
    assert!(pool_len > 0 && pool_len <= 40);

    let mut max_delta = 0usize;
    for step in 0..24 {
        let dy = if step < 12 { 320.0 } else { -320.0 };
        wheel_feed_down(&mut h, 1, dy);
        h.pump_until_idle(60);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
        assert_eq!(
            widget_ref(&h).view().expect("view").row_slot_count(),
            pool_len
        );
        assert_no_painted_text_overflow_or_overlap(&h);
    }
    assert_eq!(max_delta, 0);
    assert_eq!(news_render_counters().slot_pool_rebuilds, 0);
}

#[test]
fn sticky_day_header_push_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    let second_header_y = {
        let eng = widget_ref(&h).engine();
        let row_idx = eng.day_headers[1].0;
        eng.row_offsets[row_idx]
    };
    let enter_push_y = (second_header_y - 16.0).max(0.0);
    let slot = first_visible_item_slot(&h);
    let (sx, sy) = slot_visual_center(&h, slot);
    h.wheel_px(sx, sy, 0.0, enter_push_y, Modifiers::empty());
    h.pump_until_idle(60);

    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(4.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout, "sticky push triggered layout");
    assert!(!out.did_paint, "sticky push triggered paint");
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(news_render_counters().sticky_header_rebuilds, 0);
    let sticky_state = widget_ref(&h)
        .engine()
        .sticky_day_header_at(widget_ref(&h).scroll_y())
        .expect("sticky state");
    assert!(sticky_state.push_y < 0.0);
}

#[test]
fn row_hover_sweep_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(40);
    let view = widget_ref(&h).view().expect("view");
    let vp = h.rect_of(view.rows_viewport());
    let vp_top = vp.origin.y.value();
    let vp_bottom = vp_top + vp.size.height.value();

    let mut targets = Vec::new();
    for idx in 0..view.row_slot_count() {
        if view.row_slot_wire_id(idx).is_none() {
            continue;
        }
        let (x, y, w, ht) = slot_visual_rect(&h, idx);
        let cy = y + ht * 0.5;
        if cy > vp_top + 32.0 && cy < vp_bottom - 4.0 {
            targets.push((x + w * 0.5, cy));
        }
    }
    assert!(targets.len() >= 3);

    reset_news_render_counters();
    let base_nodes = h.dom_nodes().len();
    for &(tx, ty) in &targets {
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(tx), px(ty)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "row hover triggered layout");
        assert!(!out.did_paint, "row hover triggered paint");
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    let counters = news_render_counters();
    assert_eq!(counters.header_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert_eq!(counters.slot_layout_mutations, 0);
}

#[test]
fn scroll_anchor_lock_live_arrival_zero_jump() {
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
    let after_slot = find_slot_for_wire(&h, anchor_wire.as_str()).expect("anchor still visible");
    let (_, anchor_y_after, _, _) = slot_visual_rect(&h, after_slot);
    assert!(
        (anchor_y_after - anchor_y_before).abs() < 0.05,
        "anchor jumped from {anchor_y_before} to {anchor_y_after}"
    );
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
fn search_and_category_filter_zero_header_zero_pool_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    reset_news_render_counters();

    let search_input = widget_ref(&h).view().expect("view").header_search_node();
    h.click_node(search_input);
    h.pump_frames(2, 16.6);
    for ch in ["b", "i", "t", "c", "o", "i", "n"] {
        h.type_text(ch);
        h.pump_frame(16.6);
    }
    h.pump_until_idle(20);
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(search_input, "", true);
    }
    h.pump_until_idle(20);

    let pop = open_settings_popover(&mut h);
    click_text_in_subtree(&mut h, pop, "Crypto");
    click_text_in_subtree(&mut h, pop, "Political");
    click_text_in_subtree(&mut h, pop, "Crypto");
    click_text_in_subtree(&mut h, pop, "Political");
    close_settings_popover(&mut h);

    let counters = news_render_counters();
    assert_eq!(counters.header_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn flash_decay_zero_layout_zero_paint_and_reduce_motion() {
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
fn docked_inspector_arrow_nav_zero_inspector_rebuild_zero_overlap() {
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
        assert_no_painted_text_overflow_or_overlap(&h);
    }
    assert_eq!(news_render_counters().inspector_rebuilds, 0);
}

#[test]
fn overlays_open_close_5x_zero_node_leak() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    let base_nodes = h.dom_nodes().len();
    assert_eq!(h.window().open_overlay_count(), 0);

    let settings_btn = widget_ref(&h).view().expect("view").settings_trigger_node();

    for iter in 0..5 {
        h.click_node(settings_btn);
        h.pump_until_idle(30);
        assert!(h.window().open_overlay_count() >= 1);
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(30);
        assert_eq!(h.window().open_overlay_count(), 0);
        assert_eq!(
            h.dom_nodes().len(),
            base_nodes,
            "settings popover leaked nodes at iter {iter}"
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
fn async_translation_and_stale_generation_drop() {
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Ready,
    ));
    let (mut h, hub, clock, _) = build_1k_harness(
        (960.0, 700.0),
        NewsViewMode::Feed,
        Some(Arc::clone(&translator)),
    );
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);

    reset_news_render_counters();
    let pop = open_settings_popover(&mut h);
    click_text_in_subtree(&mut h, pop, "自动翻译");
    close_settings_popover(&mut h);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);
    h.pump_until_idle(40);

    let counters = news_render_counters();
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert_eq!(counters.header_rebuilds, 0);

    translator.reset_calls();
    translator.set_delay(Some(Duration::from_millis(200)));
    push_news_item(
        &hub,
        NewsItemBuilder::new(
            "stale_en_live",
            clock.now_ms().as_i64() + 1_000,
            "Federal Reserve announces new liquidity standing facility",
        )
        .build(),
    );
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);

    h.set_language(Locale::En);
    h.pump_frames(2, 16.6);
    reset_news_render_counters();

    std::thread::sleep(Duration::from_millis(250));
    let out = h.pump_frame(16.6);
    assert!(!out.did_paint);
    assert_eq!(news_render_counters().slot_content_updates, 0);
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

    let _ = open_settings_popover(&mut h);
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
