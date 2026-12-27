use std::{sync::Arc, time::Duration};

use audio::hub::AudioHub;
use data_core::translation::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::memory::InMemoryKytrixHub;
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers, ScrollDelta, ScrollPhase},
    kit::icon::IconName,
    math::{LogicalPoint, px},
};
use widget::headless::{
    assertions::{assert_contains_text, assert_not_contains_text},
    harness::WidgetHarness,
};
use widget_news::{
    clock::{ManualNewsClock, NewsClock},
    config::{CategoryMask, NewsConfig, NewsViewMode},
    engine::MAX_SESSION_ITEMS,
    toolbar::ToolbarPopoverKind,
    view::{news_render_counters, reset_news_render_counters},
};

use crate::fixtures::{
    MockLocalTranslationService, NewsItemBuilder, assert_no_painted_text_overflow_or_overlap,
    click_slot_visual, click_switch_in_popover, click_text_in_subtree, close_toolbar_popover,
    default_now_ms, find_slot_for_wire, first_visible_item_slot, make_1k_news, make_news_harness,
    make_test_audio_hub, open_toolbar_popover, push_news_item, push_news_snapshot,
    right_click_slot, select_view_mode, setup_hub, slot_visual_center, slot_visual_rect,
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
    assert_eq!(counters.toolbar_rebuilds, 0);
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
fn search_and_category_filter_zero_toolbar_zero_pool_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    reset_news_render_counters();

    let search_input = widget_ref(&h).view().expect("view").search_input_node();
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

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop, "Crypto");
    click_switch_in_popover(&mut h, pop, "Political");
    click_switch_in_popover(&mut h, pop, "Crypto");
    click_switch_in_popover(&mut h, pop, "Political");
    close_toolbar_popover(&mut h);

    let counters = news_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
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

    let view = widget_ref(&h).view().expect("view");
    let triggers = [
        view.filter_trigger_node(),
        view.alerts_trigger_node(),
        view.ai_trigger_node(),
    ];

    for iter in 0..5 {
        for btn in triggers {
            h.click_node(btn);
            h.pump_until_idle(30);
            assert!(h.window().open_overlay_count() >= 1);
            h.key_tap(KeyCode::Escape, Modifiers::empty());
            h.pump_until_idle(30);
            assert_eq!(h.window().open_overlay_count(), 0);
            assert_eq!(
                h.dom_nodes().len(),
                base_nodes,
                "toolbar popover leaked nodes at iter {iter}"
            );
        }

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
    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Ai);
    click_switch_in_popover(&mut h, pop, "AI 翻译");
    close_toolbar_popover(&mut h);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);
    h.pump_until_idle(40);

    let counters = news_render_counters();
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert_eq!(counters.toolbar_rebuilds, 0);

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

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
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

#[test]
fn toolbar_view_mode_segmented_switch_zero_toolbar_zero_pool_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    reset_news_render_counters();

    for step in 0..6 {
        let target = if step % 2 == 0 {
            NewsViewMode::Headlines
        } else {
            NewsViewMode::Feed
        };
        select_view_mode(&mut h, target);
        assert_eq!(widget_ref(&h).config_ref().view_mode, target);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        assert_no_painted_text_overflow_or_overlap(&h);
    }

    let counters = news_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert_eq!(counters.popover_rebuilds, 0);
}

#[test]
fn toolbar_filter_inline_label_tabular_paint_only_and_reset_zero_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(60);
    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    reset_news_render_counters();

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop, "General");
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window())
            .as_deref(),
        Some("1")
    );
    let w1 = h.rect_of(filter_btn).size.width.value();

    click_switch_in_popover(&mut h, pop, "Crypto");
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window())
            .as_deref(),
        Some("2")
    );
    let w2 = h.rect_of(filter_btn).size.width.value();

    click_switch_in_popover(&mut h, pop, "Political");
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window())
            .as_deref(),
        Some("3")
    );
    let w3 = h.rect_of(filter_btn).size.width.value();

    assert!(
        (w1 - w2).abs() < 0.05 && (w2 - w3).abs() < 0.05,
        "tabular inline_label width changed across 1/2/3: w1={w1} w2={w2} w3={w3}"
    );

    click_text_in_subtree(&mut h, pop, "Reset");
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window()),
        None
    );
    close_toolbar_popover(&mut h);

    let counters = news_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.popover_rebuilds, 1);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn toolbar_alerts_bell_icon_swap_zero_layout_zero_rebuild() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(60);
    let alerts_btn = widget_ref(&h).view().expect("view").alerts_trigger_node();
    let base_rect = h.rect_of(alerts_btn);
    assert!((base_rect.size.width.value() - 24.0).abs() <= 0.5);
    assert!((base_rect.size.height.value() - 24.0).abs() <= 0.5);

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    reset_news_render_counters();

    click_switch_in_popover(&mut h, pop, "Sound alerts");
    assert_eq!(
        widget_ref(&h).view().expect("view").alerts_button_icon(),
        Some(IconName::Bell)
    );
    click_switch_in_popover(&mut h, pop, "Popup alerts");
    assert_eq!(
        widget_ref(&h).view().expect("view").alerts_button_icon(),
        Some(IconName::BellSlash)
    );
    let r_slash = h.rect_of(alerts_btn);
    assert!((r_slash.size.width.value() - 24.0).abs() <= 0.5);
    assert!((r_slash.size.height.value() - 24.0).abs() <= 0.5);

    click_switch_in_popover(&mut h, pop, "Sound alerts");
    assert_eq!(
        widget_ref(&h).view().expect("view").alerts_button_icon(),
        Some(IconName::Bell)
    );
    let r_bell = h.rect_of(alerts_btn);
    assert!((r_bell.size.width.value() - 24.0).abs() <= 0.5);
    assert!((r_bell.size.height.value() - 24.0).abs() <= 0.5);

    close_toolbar_popover(&mut h);
    let counters = news_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.popover_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn toolbar_all_popovers_cycle_zero_node_leak_and_clean_unmount() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0), NewsViewMode::Feed, None);
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();

    for iter in 0..5 {
        for kind in [
            ToolbarPopoverKind::Filter,
            ToolbarPopoverKind::Alerts,
            ToolbarPopoverKind::Ai,
        ] {
            let pop = open_toolbar_popover(&mut h, kind);
            assert!(h.window().is_alive(pop));
            close_toolbar_popover(&mut h);
            assert_eq!(h.window().open_overlay_count(), 0);
            assert!(h.window().children(h.window().portal_root()).is_empty());
            assert_eq!(
                h.dom_nodes().len(),
                base_nodes,
                "popover {kind:?} leaked nodes at iter {iter}"
            );
        }
    }

    let news_ws = h.manager.entries()[0].id.clone();
    let empty_ws = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("EmptyClean", window, reactive, &h.registry, &h.host)
            .expect("empty ws")
    };
    h.pump_until_idle(40);

    for kind in [
        ToolbarPopoverKind::Filter,
        ToolbarPopoverKind::Alerts,
        ToolbarPopoverKind::Ai,
    ] {
        {
            let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
            assert!(
                h.manager
                    .switch_workspace(&news_ws, window, reactive, &h.registry, &h.host)
            );
        }
        h.primary_pane = h.manager.stage().pane_ids()[0].clone();
        h.pump_until_idle(40);
        let _ = open_toolbar_popover(&mut h, kind);
        assert!(h.window().open_overlay_count() >= 1);

        {
            let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
            assert!(
                h.manager
                    .switch_workspace(&empty_ws, window, reactive, &h.registry, &h.host)
            );
        }
        h.pump_until_idle(40);
        assert_eq!(h.window().open_overlay_count(), 0);
        assert!(h.window().children(h.window().portal_root()).is_empty());
        assert!(!h.window().has_active_animations());
    }
}

#[test]
fn toolbar_locale_switch_and_live_ai_status_sync_zero_rebuild() {
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::ModelNotLoaded,
    ));
    let (mut h, _, _, _) = build_1k_harness(
        (960.0, 700.0),
        NewsViewMode::Feed,
        Some(Arc::clone(&translator)),
    );
    h.pump_until_idle(40);
    reset_news_render_counters();

    let view = widget_ref(&h).view().expect("view");
    let seg_btns = view.view_mode_buttons().to_vec();
    let search_node = view.search_input_node();
    let filter_btn = view.filter_trigger_node();
    let alerts_btn = view.alerts_trigger_node();
    let ai_btn = view.ai_trigger_node();

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    assert_eq!(h.window().tooltip(seg_btns[0]), Some("标题与内容"));
    assert_eq!(h.window().tooltip(seg_btns[1]), Some("仅标题"));
    assert_eq!(h.window().tooltip(filter_btn), Some("筛选"));
    assert_eq!(h.window().tooltip(alerts_btn), Some("提醒"));
    assert_eq!(h.window().tooltip(ai_btn), Some("AI"));
    assert_eq!(h.window().a11y_label(search_node), Some("搜索快讯... (/)"));

    h.set_language(Locale::En);
    h.pump_until_idle(20);
    assert_eq!(h.window().tooltip(seg_btns[0]), Some("Title & content"));
    assert_eq!(h.window().tooltip(seg_btns[1]), Some("Headlines only"));
    assert_eq!(h.window().tooltip(filter_btn), Some("Filter"));
    assert_eq!(h.window().tooltip(alerts_btn), Some("Alerts"));
    assert_eq!(h.window().tooltip(ai_btn), Some("AI"));
    assert_eq!(
        h.window().a11y_label(search_node),
        Some("Search news... (/)")
    );
    assert_eq!(news_render_counters().toolbar_rebuilds, 0);

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Ai);
    assert_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );
    reset_news_render_counters();

    translator.set_status(LocalTranslationStatus::Ready);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Ready
    });
    h.pump_until_idle(20);
    assert_not_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );

    translator.set_status(LocalTranslationStatus::Unavailable);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Unavailable
    });
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Local AI translation is unavailable");

    translator.set_status(LocalTranslationStatus::Loading);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Loading
    });
    h.pump_until_idle(20);
    assert_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );

    let counters = news_render_counters();
    assert_eq!(counters.popover_rebuilds, 0);
    assert_eq!(counters.toolbar_rebuilds, 0);
    close_toolbar_popover(&mut h);
    let _ = SmolStr::new_static("");
}
