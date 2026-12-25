use std::{sync::Arc, time::Duration};

use audio::hub::AudioHub;
use kytrix_model::domains::{CalendarCategory, CalendarImportance, EconomicCalendarSnapshot};
use ui::{
    event::{InputKind, KeyCode, Modifiers},
    math::{LogicalPoint, px},
};
use widget::headless::{
    assertions::{assert_has_a11y_role, assert_no_visible_text_overlap},
    harness::WidgetHarness,
};
use widget_economic_calendar::{
    clock::{ManualCalendarClock, add_days_clamped},
    config::EconomicCalendarConfig,
    sound::CUE_CALENDAR_LIVE_RELEASE,
    view::{HeaderLayoutTier, ListWidthTier},
    widget::EconomicCalendarWidget,
};

use crate::fixtures::{
    EventBuilder, default_now_ms, default_today, make_4k_events, make_calendar_harness,
    make_detail, make_test_audio_hub, metric, push_live_snapshot, seed_detail, seed_range,
    setup_hub, ts, wait_until_loaded, week_bounds, widget_ref,
};

fn build_4k_harness(
    size: (f32, f32),
) -> (
    WidgetHarness,
    Arc<kytrix_model::memory::InMemoryKytrixHub>,
    Arc<ManualCalendarClock>,
    Arc<AudioHub>,
) {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = make_4k_events(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        size,
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    (h, hub, clock, sound)
}

fn first_visible_event_slot(h: &WidgetHarness) -> usize {
    let view = widget_ref(h).view();
    let list_r = h.rect_of(view.list_stage_node());
    let list_top = list_r.origin.y.value();
    let list_bot = list_top + list_r.size.height.value();
    let min_y = list_top + 32.0;
    let max_y = (list_bot - 4.0).max(min_y);
    let offset_y = view.list_motion_offset_y(h.window());
    (0..view.row_slot_count())
        .find(|&idx| {
            if view.row_slot_event_id(idx).is_none() {
                return false;
            }
            let Some(root) = view.row_slot_root(idx) else {
                return false;
            };
            let ty = h.window().node_motion(root).translate.y + offset_y;
            let r = h.rect_of(root);
            let cy = r.origin.y.value() + ty + r.size.height.value() * 0.5;
            cy >= min_y && cy <= max_y
        })
        .or_else(|| (0..view.row_slot_count()).find(|&idx| view.row_slot_event_id(idx).is_some()))
        .expect("visible event slot")
}

fn slot_visual_center(h: &WidgetHarness, slot_idx: usize) -> (f32, f32) {
    let view = widget_ref(h).view();
    let root = view.row_slot_root(slot_idx).expect("slot root");
    let ty = h.window().node_motion(root).translate.y + view.list_motion_offset_y(h.window());
    let r = h.rect_of(root);
    (
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + ty + r.size.height.value() * 0.5,
    )
}

fn click_slot_visual(h: &mut WidgetHarness, slot_idx: usize) {
    let (sx, sy) = slot_visual_center(h, slot_idx);
    h.click(sx, sy);
    h.pump_until_idle(40);
}

fn find_slot_for_event(h: &WidgetHarness, event_id: &str) -> Option<usize> {
    let w = widget_ref(h);
    (0..w.view().row_slot_count()).find(|&idx| w.view().row_slot_event_id(idx) == Some(event_id))
}

#[test]
fn cal_idle_frame_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    h.pump_until_idle(60);
    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}

#[test]
fn cal_draw_calls_bounded_wide() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    h.pump_until_idle(40);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 36,
        "wide draw_calls={draw_calls} limit=36"
    );
}

#[test]
fn cal_draw_calls_bounded_narrow() {
    let (mut h, _, _, _) = build_4k_harness((320.0, 680.0));
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).view().list_tier(), ListWidthTier::Narrow);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 36,
        "narrow draw_calls={draw_calls} limit=36"
    );
}

#[test]
fn cal_1hz_countdown_zero_node_churn() {
    let (mut h, _, clock, _) = build_4k_harness((1000.0, 700.0));
    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;
    for _ in 0..10 {
        clock.advance_ms(1_000);
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    let counters = EconomicCalendarWidget::render_counters();
    assert_eq!(max_delta, 0);
    assert_eq!(counters.header_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn cal_1hz_countdown_zero_full_layout() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_imm", today, Some(12 * 3_600 + 750), "Imminent CPI")
            .importance(CalendarImportance::High)
            .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        Arc::clone(&clock),
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let mut layout_ticks = 0u64;
    for _ in 0..10 {
        clock.advance_ms(1_000);
        let out = h.pump_frame(16.6);
        if out.did_layout {
            layout_ticks += 1;
        }
    }
    assert_eq!(layout_ticks, 0);
}

#[test]
fn cal_scroll_4k_zero_node_churn() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let base_slots = widget_ref(&h).view().row_slot_count();
    assert!(base_slots > 0 && base_slots <= 64);

    let mut max_delta = 0usize;
    for step in 0..20 {
        let slot = first_visible_event_slot(&h);
        let (sx, sy) = slot_visual_center(&h, slot);
        let dy = if step < 10 { 280.0 } else { -280.0 };
        h.wheel_px(sx, sy, 0.0, dy, Modifiers::empty());
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
        assert_eq!(widget_ref(&h).view().row_slot_count(), base_slots);
    }
    assert_eq!(max_delta, 0);
    assert_eq!(
        EconomicCalendarWidget::render_counters().slot_pool_rebuilds,
        0
    );
}

#[test]
fn cal_sticky_header_pushup_zero_layout() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    let cur_y = widget_ref(&h).scroll_y();
    let next_header_y = widget_ref(&h)
        .engine()
        .day_headers
        .iter()
        .map(|dh| widget_ref(&h).engine().row_offsets[dh.row_index])
        .find(|&y| y > cur_y + 28.0)
        .expect("next day header below current scroll");
    let pre_push_y = (next_header_y - 20.0).max(0.0);

    let ev_slot = first_visible_event_slot(&h);
    let (sx, sy) = slot_visual_center(&h, ev_slot);
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(
                px(0.0),
                px(pre_push_y - cur_y),
            )),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(80);

    let base_nodes = h.dom_nodes().len();
    let (sticky_root, _) = widget_ref(&h).view().sticky_header_nodes();
    let rows_clip_host = widget_ref(&h).view().rows_clip_host_node();
    let rows_layer = widget_ref(&h).view().rows_layer_node();
    let initial_sticky_ty = h.window().node_motion(sticky_root).translate.y;
    let initial_clip_ty = h.window().node_motion(rows_clip_host).translate.y;
    let initial_rows_ty = h.window().node_motion(rows_layer).translate.y;

    let ev_slot = first_visible_event_slot(&h);
    let (sx, sy) = slot_visual_center(&h, ev_slot);
    let (_, vp_h, _) = widget_ref(&h).view().measure_list_viewport(h.window());
    let cur_scroll = widget_ref(&h).scroll_y();
    let max_step_top = widget_ref(&h)
        .engine()
        .row_offsets
        .iter()
        .copied()
        .find(|&off| off > cur_scroll + 0.5)
        .map_or(28.0, |off| off - cur_scroll);
    let max_step_bot = widget_ref(&h)
        .engine()
        .row_offsets
        .iter()
        .copied()
        .find(|&off| off >= cur_scroll + vp_h)
        .map_or(28.0, |off| off - (cur_scroll + vp_h));
    let safe_span = max_step_top.min(max_step_bot);
    let delta = if safe_span > 2.0 {
        (safe_span * 0.5).min(14.0)
    } else {
        1.0
    };
    let target_y = (cur_scroll + delta).max(0.0);
    let _ = target_y;
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(delta))),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(!out.did_layout);
    assert!(!out.did_paint);
    assert!(out.motion_only_update);
    let push_state = widget_ref(&h)
        .engine()
        .sticky_day_header_at(widget_ref(&h).scroll_y())
        .expect("sticky state");
    assert!(push_state.push_up_offset_y < 0.0);
    let next_sticky_ty = h.window().node_motion(sticky_root).translate.y;
    let next_clip_ty = h.window().node_motion(rows_clip_host).translate.y;
    let next_rows_ty = h.window().node_motion(rows_layer).translate.y;
    assert_ne!(initial_sticky_ty, next_sticky_ty);
    assert_ne!(initial_clip_ty, next_clip_ty);
    assert!((next_rows_ty - initial_rows_ty).abs() <= 0.2);
    assert!(
        ((next_clip_ty + next_rows_ty) - (initial_clip_ty + initial_rows_ty) + delta).abs() <= 0.2
    );
    assert!((next_sticky_ty - push_state.push_up_offset_y).abs() <= 0.1);
    assert!((next_clip_ty - (28.0 + push_state.push_up_offset_y).max(0.0)).abs() <= 0.1);
}

#[test]
fn cal_live_actual_flash_zero_node_churn() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_live", today, Some(12 * 3_600 + 60), "US Core CPI")
            .importance(CalendarImportance::High)
            .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events.clone(),
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let base_nodes = h.dom_nodes().len();
    let mut updated = events;
    updated[0].actual = Some(metric("3.6%", Some(3.6), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: updated,
            updated_at_ms: ts(now.as_i64() + 1_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("3.6%"))
    });

    assert_eq!(h.dom_nodes().len(), base_nodes);
    let now_s = h.window().clock_s();
    assert!(widget_ref(&h).has_active_flash(now_s, false));
}

#[test]
fn cal_flash_transfer_across_scroll() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let mut events = make_4k_events(today);
    let target_id = events
        .iter()
        .find(|e| {
            e.date == today
                && e.seconds_of_day.is_some_and(|s| s > 12 * 3_600)
                && e.actual.is_none()
        })
        .expect("upcoming today event")
        .event_id
        .clone();

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events.clone(),
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    for ev in &mut events {
        if ev.event_id == target_id {
            ev.actual = Some(metric("4.9%", Some(4.9), Some("%")));
            break;
        }
    }
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events,
            updated_at_ms: ts(now.as_i64() + 1_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        find_slot_for_event(harness, target_id.as_str()).is_some()
            && harness.visible_texts().iter().any(|t| t.contains("4.9%"))
    });

    let old_slot = find_slot_for_event(&h, target_id.as_str()).expect("old slot");
    let old_flash_node = widget_ref(&h)
        .view()
        .row_slot_flash_node(old_slot)
        .expect("old flash node");
    assert!(h.window().has_active_animations_for(old_flash_node));

    let (sx, sy) = slot_visual_center(&h, old_slot);
    h.wheel_px(sx, sy, 0.0, 84.0, Modifiers::empty());

    let new_slot = find_slot_for_event(&h, target_id.as_str()).expect("target still visible");
    assert_ne!(new_slot, old_slot);
    let new_flash_node = widget_ref(&h)
        .view()
        .row_slot_flash_node(new_slot)
        .expect("new flash node");
    assert!(h.window().has_active_animations_for(new_flash_node));
    assert!(!h.window().has_active_animations_for(old_flash_node));
    assert_eq!(
        h.window()
            .node_motion(old_flash_node)
            .opacity
            .unwrap_or(0.0),
        0.0
    );
}

#[test]
fn cal_reduce_motion_suppresses_flash() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_rm", today, Some(12 * 3_600 + 60), "US CPI RM")
            .importance(CalendarImportance::High)
            .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events.clone(),
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    h.set_reduce_motion(true);
    h.pump_until_idle(40);

    let mut updated = events;
    updated[0].actual = Some(metric("3.8%", Some(3.8), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: updated,
            updated_at_ms: ts(now.as_i64() + 1_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("3.8%"))
    });
    let now_s = h.window().clock_s();
    assert!(!widget_ref(&h).has_active_flash(now_s, true));
    assert!(!widget_ref(&h).has_active_flash(now_s, false));
    assert!(!h.window().has_active_animations());
}

#[test]
fn cal_hover_card_row_sweep_zero_churn() {
    let (mut h, hub, _, _) = build_4k_harness((1000.0, 700.0));
    EconomicCalendarWidget::reset_render_counters();
    hub.state.write().calendar_detail_calls.clear();

    let stage_rect = h.rect_of(widget_ref(&h).view().list_stage_node());
    let hx = stage_rect.origin.x.value() + stage_rect.size.width.value() * 0.5;
    h.hover(hx, stage_rect.origin.y.value() + 38.0);
    h.pump_frame(16.6);

    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;
    for step in 1..=15usize {
        let hy = stage_rect.origin.y.value() + 38.0 + ((step % 12) as f32) * 28.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(hx), px(hy)),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    h.hover(4.0, 4.0);
    h.pump_until_idle(40);
    assert_eq!(max_delta, 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        EconomicCalendarWidget::render_counters().hover_card_rebuilds,
        0
    );
    assert_eq!(hub.state.read().calendar_detail_calls.len(), 0);
}

#[test]
fn cal_filter_toggle_zero_header_rebuild() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    EconomicCalendarWidget::reset_render_counters();
    let header_slot_id = widget_ref(&h).view().header_slot_node();
    let search_text_node = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_text_node);
    h.pump_frames(4, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_text_node));

    h.type_text("cpi");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_text_node));
    assert_eq!(widget_ref(&h).view().header_slot_node(), header_slot_id);

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let switches = widget_ref(&h)
        .view()
        .filter_importance_switches()
        .expect("switches");
    h.click_node(switches[1].1);
    h.pump_frames(4, 16.6);
    h.click_node(switches[2].1);
    h.pump_frames(4, 16.6);
    h.click_node(switches[2].1);
    h.pump_frames(4, 16.6);
    h.click_node(switches[1].1);
    h.pump_frames(4, 16.6);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    assert_eq!(EconomicCalendarWidget::render_counters().header_rebuilds, 0);
    assert_eq!(widget_ref(&h).view().header_slot_node(), header_slot_id);
}

#[test]
fn cal_width_tier_switch_bounded_nodes() {
    let (mut h, _, _, _) = build_4k_harness((960.0, 700.0));
    assert_eq!(widget_ref(&h).view().list_tier(), ListWidthTier::Wide);
    let baseline_960 = h.dom_nodes().len();

    for &(w, expected_tier) in &[
        (320.0, ListWidthTier::Narrow),
        (520.0, ListWidthTier::Medium),
        (960.0, ListWidthTier::Wide),
        (320.0, ListWidthTier::Narrow),
        (520.0, ListWidthTier::Medium),
        (960.0, ListWidthTier::Wide),
    ] {
        h.resize(w, 700.0);
        h.pump_until_idle(40);
        assert_eq!(widget_ref(&h).view().list_tier(), expected_tier);
        assert!(h.dom_nodes().len() <= baseline_960 + 64);
    }
    assert_eq!(h.dom_nodes().len(), baseline_960);
}

#[test]
fn cal_inspector_keyboard_step_zero_slot_rebuild() {
    let (mut h, hub, _, _) = build_4k_harness((1100.0, 760.0));
    let today = default_today();
    let first_ev_slot = first_visible_event_slot(&h);
    let first_eid = widget_ref(&h)
        .view()
        .row_slot_event_id(first_ev_slot)
        .expect("eid")
        .to_owned();
    seed_detail(
        &hub,
        first_eid.as_str(),
        make_detail(first_eid.as_str(), None, today, 24),
    );
    click_slot_visual(&mut h, first_ev_slot);
    assert!(widget_ref(&h).docked_inspector_open());

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let body_root = widget_ref(&h).view().body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(body_root, false);
    }
    let mut max_delta = 0usize;
    for _ in 0..10 {
        h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
        h.pump_until_idle(20);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    assert_eq!(max_delta, 0);
    assert_eq!(
        EconomicCalendarWidget::render_counters().slot_pool_rebuilds,
        0
    );
}

#[test]
fn cal_chart_crosshair_scrub_zero_base_rebuild() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_chart", today, Some(13 * 3_600), "US Core CPI")
            .series(Some("ser_cpi_60"))
            .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
            .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_cpi_60",
        make_detail("ev_chart", Some("ser_cpi_60"), today, 60),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_chart").expect("ev_chart slot");
    click_slot_visual(&mut h, slot);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .view()
            .dock_inspector()
            .chart_points_len()
            > 0
    });
    let all_btn = widget_ref(&h).view().dock_inspector().period_buttons()[2];
    h.click_node(all_btn);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().dock_inspector().chart_points_len(),
        36
    );

    let builds_before = widget_ref(&h).view().dock_inspector().chart_build_count();
    EconomicCalendarWidget::reset_render_counters();
    let plot_rect = h.rect_of(widget_ref(&h).view().dock_inspector().plot_box_node());
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for step in 0..20usize {
        let frac = (step as f32 + 0.5) / 20.0;
        let px_x = plot_rect.origin.x.value() + plot_rect.size.width.value() * frac;
        let px_y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    h.hover(4.0, 4.0);
    h.pump_until_idle(40);

    let builds_after = widget_ref(&h).view().dock_inspector().chart_build_count();
    assert_eq!(builds_after - builds_before, 0);
    assert_eq!(
        EconomicCalendarWidget::render_counters().chart_base_rebuilds,
        0
    );
    assert_eq!(max_delta, 0);
}

#[test]
fn cal_narrow_modal_open_close_clean_portal() {
    let (mut h, hub, _, _) = build_4k_harness((360.0, 680.0));
    let today = default_today();
    let slot = first_visible_event_slot(&h);
    let eid = widget_ref(&h)
        .view()
        .row_slot_event_id(slot)
        .expect("eid")
        .to_owned();
    seed_detail(
        &hub,
        eid.as_str(),
        make_detail(eid.as_str(), None, today, 12),
    );

    let list_stage = widget_ref(&h).view().list_stage_node();
    let base_nodes = h.dom_nodes().len();
    assert_eq!(h.window().open_overlay_count(), 0);

    click_slot_visual(&mut h, slot);
    assert!(widget_ref(&h).is_modal_inspector_open());
    assert!(h.window().open_overlay_count() >= 1);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(h.window().focused_node(), Some(list_stage));
}

#[test]
fn cal_column_header_cell_alignment_wide() {
    let (h, _, _, _) = build_4k_harness((1000.0, 700.0));
    let w = widget_ref(&h);
    assert_eq!(w.view().list_tier(), ListWidthTier::Wide);
    let (ha, hs, hf, hp) = w.view().header_cell_nodes();
    let ev_slot = first_visible_event_slot(&h);
    let (ca, cs, cf, cp) = w.view().row_slot_wide_cells(ev_slot).expect("wide cells");
    for (hdr, cell) in [(ha, ca), (hs, cs), (hf, cf), (hp, cp)] {
        let hr = h.rect_of(hdr);
        let cr = h.rect_of(cell);
        let h_right = hr.origin.x.value() + hr.size.width.value();
        let c_right = cr.origin.x.value() + cr.size.width.value();
        assert!(
            (h_right - c_right).abs() <= 1.0,
            "column right edge drift: hdr={h_right} cell={c_right}"
        );
    }
}

#[test]
fn cal_narrow_320px_zero_text_overlap() {
    let (h, _, _, _) = build_4k_harness((320.0, 680.0));
    let w = widget_ref(&h);
    assert_eq!(w.view().list_tier(), ListWidthTier::Narrow);
    let ev_slot = first_visible_event_slot(&h);
    let (n_name, _, _, _) = w
        .view()
        .row_slot_narrow_nodes(ev_slot)
        .expect("narrow nodes");
    let name_w = h.rect_of(n_name).size.width.value();
    assert!(name_w >= 120.0, "narrow name width {name_w} < 120.0");
    assert_no_visible_text_overlap(h.window());
}

#[test]
fn cal_background_live_alerts_during_history() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hist_from = add_days_clamped(today, -30);
    let hist_to = add_days_clamped(today, -24);

    let live_events = vec![
        EventBuilder::new(
            "ev_bg_live",
            today,
            Some(12 * 3_600 + 240),
            "US Live Alert Event",
        )
        .importance(CalendarImportance::High)
        .build(),
    ];
    let hist_events = vec![
        EventBuilder::new(
            "ev_hist_row",
            hist_from,
            Some(14 * 3_600),
            "Historical CPI Row",
        )
        .actual(Some(metric("2.9%", Some(2.9), Some("%"))))
        .build(),
    ];

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: live_events.clone(),
        updated_at_ms: now,
    }));
    seed_range(&hub, hist_from, hist_to, hist_events, now);
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let date_btn = widget_ref(&h).view().date_btn_node();
    h.click_node(date_btn);
    h.pump_until_idle(40);
    let pop = widget_ref(&h).active_popup_root().expect("date pop");
    let inputs: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| h.window().editor_text(n.id).is_some() && n.visible)
        .filter(|n| {
            let mut cur = Some(n.id);
            while let Some(c) = cur {
                if c == pop {
                    return true;
                }
                cur = h.window().parent(c);
            }
            false
        })
        .map(|n| n.id)
        .collect();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(inputs[0], "2026-04-13", true);
        win.set_editor_text_undoable(inputs[1], "2026-04-19", true);
    }
    h.pump_until_idle(20);
    h.click_text("Apply");
    h.pump_until(Duration::from_secs(3), |harness| {
        !widget_ref(harness).engine().active_is_live
            && harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("Historical CPI Row"))
    });
    h.pump_until_idle(40);
    h.spy.clear_toasts();
    sound.clear_recorded_cues();

    let mut released_live = live_events;
    released_live[0].actual = Some(metric("3.9%", Some(3.9), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: released_live,
            updated_at_ms: ts(now.as_i64() + 5_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });

    assert_eq!(sound.count_cue(CUE_CALENDAR_LIVE_RELEASE.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);
    assert!(!widget_ref(&h).engine().active_is_live);
    assert!(
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Historical CPI Row"))
    );
}

#[test]
fn cal_cold_start_and_history_zero_spurious_alerts() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hist_from = add_days_clamped(today, -30);
    let hist_to = add_days_clamped(today, -24);

    let events = vec![
        EventBuilder::new("ev_cold_rel", today, Some(10 * 3_600), "Already Released")
            .actual(Some(metric("3.1%", Some(3.1), Some("%"))))
            .build(),
        EventBuilder::new(
            "ev_cold_imm",
            today,
            Some(12 * 3_600 + 180),
            "Already Imminent",
        )
        .build(),
    ];
    let hist_events = vec![
        EventBuilder::new("ev_hist_rel", hist_from, Some(14 * 3_600), "Old Released")
            .actual(Some(metric("2.5%", Some(2.5), Some("%"))))
            .build(),
    ];

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events.clone(),
        updated_at_ms: now,
    }));
    seed_range(&hub, hist_from, hist_to, hist_events, now);
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    assert_eq!(sound.recorded_cues().len(), 0);
    assert_eq!(h.spy.toasts().len(), 0);
    assert!(!widget_ref(&h).has_active_flash(h.window().clock_s(), false));

    hub.state.write().calendar_producers.clear();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    hub.state.write().calendar = Ok(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: ts(now.as_i64() + 5_000),
    }));
    h.click_text("Retry");
    wait_until_loaded(&mut h);

    assert_eq!(sound.recorded_cues().len(), 0);
    assert!(h.spy.toasts().is_empty());
    assert!(!widget_ref(&h).has_active_flash(h.window().clock_s(), false));

    let date_btn = widget_ref(&h).view().date_btn_node();
    h.click_node(date_btn);
    h.pump_until_idle(40);
    let pop = widget_ref(&h).active_popup_root().expect("date pop");
    let inputs: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| h.window().editor_text(n.id).is_some() && n.visible)
        .filter(|n| {
            let mut cur = Some(n.id);
            while let Some(c) = cur {
                if c == pop {
                    return true;
                }
                cur = h.window().parent(c);
            }
            false
        })
        .map(|n| n.id)
        .collect();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(inputs[0], "2026-04-13", true);
        win.set_editor_text_undoable(inputs[1], "2026-04-19", true);
    }
    h.pump_until_idle(20);
    h.click_text("Apply");
    h.pump_until(Duration::from_secs(3), |harness| {
        !widget_ref(harness).engine().active_is_live
            && harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("Old Released"))
    });
    h.pump_until_idle(40);

    assert_eq!(sound.recorded_cues().len(), 0);
    assert!(h.spy.toasts().is_empty());
    assert!(!widget_ref(&h).has_active_flash(h.window().clock_s(), false));
}

#[test]
fn cal_same_minute_batch_alert_dedup() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut events = Vec::new();
    for i in 0..5usize {
        events.push(
            EventBuilder::new(
                &format!("ev_nfp_{i}"),
                today,
                Some(12 * 3_600 + 60),
                &format!("NFP Metric {i}"),
            )
            .importance(CalendarImportance::High)
            .build(),
        );
    }

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events.clone(),
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    for ev in &mut events {
        ev.actual = Some(metric("250K", Some(250.0), Some("K")));
    }
    let released_snap = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: ts(now.as_i64() + 1_000),
    };
    push_live_snapshot(&hub, released_snap.clone());
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    h.pump_until_idle(140);
    assert_eq!(h.spy.toasts().len(), 1);
    assert_eq!(sound.count_cue(CUE_CALENDAR_LIVE_RELEASE.as_str()), 1);

    push_live_snapshot(&hub, released_snap);
    h.pump_frames(4, 16.6);
    assert_eq!(h.spy.toasts().len(), 1);
    assert_eq!(sound.count_cue(CUE_CALENDAR_LIVE_RELEASE.as_str()), 1);
}

#[test]
fn cal_detail_cache_invalidated_on_live_print() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_cache", today, Some(12 * 3_600 + 60), "US Core PCE")
            .series(Some("ser_pce"))
            .build(),
    ];

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events.clone(),
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_pce",
        make_detail("ev_cache", Some("ser_pce"), today, 12),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_cache").expect("slot");
    click_slot_visual(&mut h, slot);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).detail_cache_len() == 1
    });
    assert_eq!(hub.state.read().calendar_detail_calls.len(), 1);

    let mut updated = events;
    updated[0].actual = Some(metric("2.9%", Some(2.9), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: updated,
            updated_at_ms: ts(now.as_i64() + 1_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        hub.state.read().calendar_detail_calls.len() >= 2
            && harness.visible_texts().iter().any(|t| t.contains("2.9%"))
    });
}

#[test]
fn cal_unmount_zero_leaked_nodes_and_tasks() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new(
            "ev_unmount",
            today,
            Some(12 * 3_600 + 300),
            "US Unmount Test",
        )
        .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();

    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    let primary_pane = h.primary_pane.clone();
    assert!(
        h.manager
            .stage_mut()
            .pane_widget_mut::<EconomicCalendarWidget>(&primary_pane)
            .expect("economic_calendar")
            .is_countdown_wake_active()
    );

    let empty_ws = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Empty", window, reactive, &h.registry, &h.host)
            .expect("empty workspace")
    };
    h.pump_until_idle(40);
    let empty_nodes = h.dom_nodes().len();

    let cal_ws = h.manager.entries()[0].id.clone();
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&cal_ws, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_until_idle(40);
    let rehydrated_pane = h.manager.stage().pane_ids()[0].clone();
    h.primary_pane = rehydrated_pane;

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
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
    assert_eq!(h.dom_nodes().len(), empty_nodes);
}

#[test]
fn cal_standard_ui_gates() {
    let (mut h, _, _, _) = build_4k_harness((1100.0, 720.0));
    h.run_standard_ui_gates();
    assert_has_a11y_role(h.window(), accesskit::Role::Grid, "Economic Calendar");
}

#[test]
fn cal_subrow_scroll_and_sticky_pushup_motion_only() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    let cur_y = widget_ref(&h).scroll_y();
    let next_header_y = widget_ref(&h)
        .engine()
        .day_headers
        .iter()
        .map(|dh| widget_ref(&h).engine().row_offsets[dh.row_index])
        .find(|&y| y > cur_y + 64.0)
        .expect("next day header");
    let pre_push_y = (next_header_y - 20.0).max(0.0);

    let ev_slot = first_visible_event_slot(&h);
    let (sx, sy) = slot_visual_center(&h, ev_slot);
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(
                px(0.0),
                px(pre_push_y - cur_y),
            )),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(80);

    let (_, vp_h, _) = widget_ref(&h).view().measure_list_viewport(h.window());
    let base_scroll = widget_ref(&h).scroll_y();
    let max_step_top = widget_ref(&h)
        .engine()
        .row_offsets
        .iter()
        .copied()
        .find(|&off| off > base_scroll + 0.5)
        .map_or(28.0, |off| off - base_scroll);
    let max_step_bot = widget_ref(&h)
        .engine()
        .row_offsets
        .iter()
        .copied()
        .find(|&off| off >= base_scroll + vp_h)
        .map_or(28.0, |off| off - (base_scroll + vp_h));
    let safe_budget = (max_step_top.min(max_step_bot) - 1.0).max(0.0);
    let sub_step = ui::math::clamp_f32(safe_budget / 3.0, 1.0, 6.0);
    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    for step_dy in [sub_step, sub_step, sub_step, -sub_step] {
        let ev_slot = first_visible_event_slot(&h);
        let (px_x, px_y) = slot_visual_center(&h, ev_slot);
        h.headless.inject_input(
            h.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(step_dy))),
                phase: ui::event::ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        assert!(
            !out.did_layout && !out.did_paint && out.motion_only_update,
            "expected motion-only frame on step_dy={step_dy} (safe_budget={safe_budget}), got did_layout={} did_paint={} motion_only={} counters={:?}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update,
            EconomicCalendarWidget::render_counters()
        );
    }
    let push_state = widget_ref(&h)
        .engine()
        .sticky_day_header_at(widget_ref(&h).scroll_y())
        .expect("sticky state");
    assert!(push_state.push_up_offset_y < 0.0);
}

#[test]
fn cal_modal_chart_crosshair_scrub_zero_layout_zero_dom_growth() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_modal_chart", today, Some(13 * 3_600), "US Core CPI")
            .series(Some("ser_modal_60"))
            .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
            .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_modal_60",
        make_detail("ev_modal_chart", Some("ser_modal_60"), today, 60),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (680.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_modal_chart").expect("ev_modal_chart slot");
    click_slot_visual(&mut h, slot);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open() && widget_ref(harness).detail_cache_len() == 1
    });
    h.pump_until_idle(40);

    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let chart_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible && n.kind == "Chart" && {
                let mut cur = Some(n.id);
                let mut inside = false;
                while let Some(c) = cur {
                    if c == modal_panel {
                        inside = true;
                        break;
                    }
                    cur = h.window().parent(c);
                }
                inside
            }
        })
        .expect("modal chart node")
        .id;
    let plot_box = h.window().parent(chart_node).expect("modal plot_box");
    let plot_rect = h.rect_of(plot_box);

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for step in 0..20usize {
        let frac = (step as f32 + 0.5) / 20.0;
        let px_x = plot_rect.origin.x.value() + plot_rect.size.width.value() * frac;
        let px_y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "modal chart scrub frame {step} caused layout"
        );
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }

    assert_eq!(max_delta, 0);
    assert_eq!(
        EconomicCalendarWidget::render_counters().chart_base_rebuilds,
        0
    );
}

#[test]
fn cal_hover_card_wrap_sweep_zero_node_churn_and_zero_overlap() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events: Vec<_> = (0..12usize)
        .map(|i| {
            let title = if i % 2 == 0 {
                format!("US CPI #{i}")
            } else {
                format!(
                    "Eurozone Harmonised Index of Consumer Prices Flash Core Estimate Excluding Food Energy and Tobacco YoY #{i}"
                )
            };
            let cat = if i % 2 == 0 {
                CalendarCategory::Inflation
            } else {
                CalendarCategory::Unspecified
            };
            EventBuilder::new(&format!("ev_wrap_{i}"), today, Some(12 * 3_600 + 300 + (i as u32) * 60), &title)
                .category(cat)
                .build()
        })
        .collect();
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let first_slot = first_visible_event_slot(&h);
    let (fx, fy) = slot_visual_center(&h, first_slot);
    h.hover(fx, fy);
    h.pump_until_idle(20);
    assert_no_visible_text_overlap(h.window());

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for i in 0..12usize {
        let eid = format!("ev_wrap_{i}");
        let slot = find_slot_for_event(&h, &eid).expect("wrap slot");
        let (sx, sy) = slot_visual_center(&h, slot);
        h.hover(sx, sy);
        h.pump_until_idle(20);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
        assert_no_visible_text_overlap(h.window());
    }

    assert_eq!(max_delta, 0);
    assert_eq!(
        EconomicCalendarWidget::render_counters().hover_card_rebuilds,
        0
    );
}

#[test]
fn cal_header_staged_collapse_zero_node_churn_and_zero_overlap() {
    let (mut h, _, _, _) = build_4k_harness((1080.0, 700.0));
    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let header_slot_id = widget_ref(&h).view().header_slot_node();

    let mut seen = [false; 4];
    for &(w, expected_tier) in &[
        (1080.0, HeaderLayoutTier::FullDateAndSearch),
        (320.0, HeaderLayoutTier::IconDateAndSearch),
        (240.0, HeaderLayoutTier::IconDateOnly),
        (170.0, HeaderLayoutTier::RightClusterOnly),
        (240.0, HeaderLayoutTier::IconDateOnly),
        (320.0, HeaderLayoutTier::IconDateAndSearch),
        (1080.0, HeaderLayoutTier::FullDateAndSearch),
    ] {
        h.resize(w, 700.0);
        h.pump_until_idle(40);
        let tier = widget_ref(&h).view().header_tier();
        assert_eq!(tier, expected_tier, "width={w}");
        match tier {
            HeaderLayoutTier::FullDateAndSearch => seen[0] = true,
            HeaderLayoutTier::IconDateAndSearch => seen[1] = true,
            HeaderLayoutTier::IconDateOnly => seen[2] = true,
            HeaderLayoutTier::RightClusterOnly => seen[3] = true,
        }
        assert_no_visible_text_overlap(h.window());
        assert_eq!(widget_ref(&h).view().header_slot_node(), header_slot_id);
        assert!(h.dom_nodes().len() <= base_nodes + 64);
    }
    assert_eq!(seen, [true, true, true, true]);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(EconomicCalendarWidget::render_counters().header_rebuilds, 0);
}

#[test]
fn cal_1hz_countdown_zero_layout_with_pinned_and_major_next_up() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new(
            "ev_pin_soon",
            today,
            Some(12 * 3_600 + 20),
            "Pinned Soon Low",
        )
        .importance(CalendarImportance::Low)
        .series(None)
        .build(),
        EventBuilder::new(
            "ev_major_later",
            today,
            Some(12 * 3_600 + 900),
            "Major Later High",
        )
        .importance(CalendarImportance::High)
        .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut cfg = EconomicCalendarConfig::default();
    cfg.toggle_pin("ev_pin_soon", None, now.as_i64() + 3_600_000, now.as_i64());
    let mut h = make_calendar_harness(
        hub,
        Arc::clone(&clock),
        sound,
        cfg,
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let (prefix, _, _) = widget_ref(&h).view().next_up_child_nodes();
    assert_eq!(h.window().text(prefix), Some("Next pinned"));

    let mut layout_ticks = 0u64;
    for _ in 0..10 {
        clock.advance_ms(1_000);
        let out = h.pump_frame(16.6);
        if out.did_layout {
            layout_ticks += 1;
        }
    }
    assert_eq!(layout_ticks, 0);

    clock.advance_ms(15_000);
    h.pump_until_idle(20);
    assert_eq!(h.window().text(prefix), Some("Next major"));

    for _ in 0..10 {
        clock.advance_ms(1_000);
        let out = h.pump_frame(16.6);
        if out.did_layout {
            layout_ticks += 1;
        }
    }
    assert_eq!(layout_ticks, 0);
}

#[test]
fn cal_row_hover_zero_layout_and_bounded_draw_calls() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    let ev_slot = first_visible_event_slot(&h);
    let root = widget_ref(&h)
        .view()
        .row_slot_root(ev_slot)
        .expect("ev root");
    let r = h.rect_of(root);
    let (cx, cy) = slot_visual_center(&h, ev_slot);

    h.hover(cx, cy);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().row_hover_card_root().is_some());

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    for step in 0..8usize {
        let px_x = r.origin.x.value() + 40.0 + (step as f32) * 32.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "same-row hover move {step} caused layout");
        let draw_calls = h.window().last_render_stats().draw_calls;
        assert!(
            draw_calls > 0 && draw_calls <= 40,
            "row hover draw_calls={draw_calls} limit=40"
        );
    }

    h.hover(4.0, 4.0);
    h.pump_until_idle(40);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        EconomicCalendarWidget::render_counters().slot_pool_rebuilds,
        0
    );
    assert_eq!(
        EconomicCalendarWidget::render_counters().hover_card_rebuilds,
        0
    );
}

#[test]
fn cal_scroll_skips_engine_rebuild_and_footer_sync() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    h.pump_until_idle(60);

    let rebuilds_before = widget_ref(&h).engine().view_rebuild_count();
    EconomicCalendarWidget::reset_render_counters();
    let initial_scroll_y = widget_ref(&h).scroll_y();

    for step in 0..12usize {
        let slot = first_visible_event_slot(&h);
        let (sx, sy) = slot_visual_center(&h, slot);
        let dy = if step < 6 { 180.0 } else { -120.0 };
        h.wheel_px(sx, sy, 0.0, dy, Modifiers::empty());
        h.pump_frame(16.6);
    }

    assert!((widget_ref(&h).scroll_y() - initial_scroll_y).abs() > 1.0);
    assert_eq!(
        widget_ref(&h).engine().view_rebuild_count(),
        rebuilds_before
    );
    let counters = EconomicCalendarWidget::render_counters();
    assert_eq!(counters.footer_syncs, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
}

#[test]
fn econ_cal_chart_same_point_cursor_follow_motion_only_zero_paint_zero_layout() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_chart_m", today, Some(13 * 3_600), "US Core CPI")
            .series(Some("ser_cpi_m"))
            .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
            .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_cpi_m",
        make_detail("ev_chart_m", Some("ser_cpi_m"), today, 60),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_chart_m").expect("ev_chart_m slot");
    click_slot_visual(&mut h, slot);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .view()
            .dock_inspector()
            .chart_points_len()
            > 0
    });
    h.pump_until_idle(40);

    let (plot_box, pt_x, builds_before) = {
        let insp = widget_ref(&h).view().dock_inspector();
        (
            insp.plot_box_node(),
            insp.chart_point_x(2).expect("pt 2"),
            insp.chart_build_count(),
        )
    };
    let plot_rect = h.rect_of(plot_box);
    let base_x = plot_rect.origin.x.value() + pt_x;
    let base_y = plot_rect.origin.y.value() + 30.0;
    h.hover(base_x, base_y);
    h.pump_until_idle(20);

    let card_root = widget_ref(&h)
        .view()
        .dock_inspector()
        .chart_hover_card_root()
        .expect("chart hover card");
    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    let mut prev_rect = h.visual_rect_of(card_root);

    for step in 1..=10usize {
        let cy = base_y + (step as f32) * 8.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(base_x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint && out.motion_only_update,
            "step {step} expected motion_only_update: did_layout={} did_paint={} motion_only={}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update
        );
        assert_eq!(h.headless.batch_rebuilds(h.win) - rebuilds_before, 0);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        let next_rect = h.visual_rect_of(card_root);
        assert!((next_rect.origin.y.value() - cy).abs() <= 1.0);
        assert_ne!(next_rect.origin.y, prev_rect.origin.y);
        prev_rect = next_rect;
    }

    assert_eq!(
        widget_ref(&h).view().dock_inspector().chart_build_count(),
        builds_before
    );
    assert_eq!(
        EconomicCalendarWidget::render_counters().chart_base_rebuilds,
        0
    );
}

#[test]
fn econ_cal_modal_chart_same_point_cursor_follow_motion_only() {
    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_modal_m", today, Some(13 * 3_600), "US Core CPI")
            .series(Some("ser_modal_m"))
            .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
            .build(),
    ];
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events,
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_modal_m",
        make_detail("ev_modal_m", Some("ser_modal_m"), today, 60),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (680.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_modal_m").expect("ev_modal_m slot");
    click_slot_visual(&mut h, slot);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open() && widget_ref(harness).detail_cache_len() == 1
    });
    h.pump_until_idle(40);

    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let plot_box = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible && n.kind == "Chart" && {
                let mut cur = Some(n.id);
                let mut inside = false;
                while let Some(c) = cur {
                    if c == modal_panel {
                        inside = true;
                        break;
                    }
                    cur = h.window().parent(c);
                }
                inside
            }
        })
        .and_then(|n| h.window().parent(n.id))
        .expect("modal plot_box");
    let plot_rect = h.rect_of(plot_box);
    let base_x = plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.25;
    let base_y = plot_rect.origin.y.value() + 30.0;
    h.hover(base_x, base_y);
    h.pump_until_idle(20);

    let modal_card = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.parent == Some(h.window().portal_root())
                && h.window().node_motion(n.id).opacity.unwrap_or(1.0) > 0.01
                && n.id != h.window().parent(modal_panel).unwrap()
        })
        .expect("modal chart hover card")
        .id;

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    let mut prev_rect = h.visual_rect_of(modal_card);

    for step in 1..=10usize {
        let cy = base_y + (step as f32) * 8.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(base_x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint && out.motion_only_update,
            "modal step {step} expected motion_only_update: did_layout={} did_paint={} motion_only={}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update
        );
        assert_eq!(h.headless.batch_rebuilds(h.win) - rebuilds_before, 0);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        let next_rect = h.visual_rect_of(modal_card);
        assert!((next_rect.origin.y.value() - cy).abs() <= 1.0);
        assert_ne!(next_rect.origin.y, prev_rect.origin.y);
        prev_rect = next_rect;
    }

    assert_eq!(
        EconomicCalendarWidget::render_counters().chart_base_rebuilds,
        0
    );
}

#[test]
fn econ_cal_row_hover_same_row_cursor_follow_motion_only_zero_churn() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    let ev_slot = first_visible_event_slot(&h);
    let root = widget_ref(&h)
        .view()
        .row_slot_root(ev_slot)
        .expect("ev root");
    let r = h.rect_of(root);
    let (_, cy) = slot_visual_center(&h, ev_slot);
    let start_x = r.origin.x.value() + 100.0;

    h.hover(start_x, cy - 4.0);
    h.pump_until_idle(40);
    let card_root = widget_ref(&h)
        .view()
        .row_hover_card_root()
        .expect("row hover card");

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    let mut prev_rect = h.visual_rect_of(card_root);

    for step in 1..=10usize {
        let px_x = start_x + (step as f32) * 20.0;
        let px_y = cy - 4.0 + ((step % 3) as f32) * 3.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint && out.motion_only_update,
            "row follow step {step} expected motion_only_update: did_layout={} did_paint={} motion_only={}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update
        );
        assert_eq!(h.headless.batch_rebuilds(h.win) - rebuilds_before, 0);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        let next_rect = h.visual_rect_of(card_root);
        assert!((next_rect.origin.x.value() - (px_x + 12.0)).abs() <= 1.0);
        assert!((next_rect.origin.y.value() - px_y).abs() <= 1.0);
        assert_ne!(next_rect.origin.x, prev_rect.origin.x);
        prev_rect = next_rect;
    }

    assert_eq!(
        EconomicCalendarWidget::render_counters().slot_pool_rebuilds,
        0
    );
    assert_eq!(
        EconomicCalendarWidget::render_counters().hover_card_rebuilds,
        0
    );
}
