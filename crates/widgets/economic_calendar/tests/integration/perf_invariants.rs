use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use audio::hub::AudioHub;
use data_core::{download::BoxFuture, stream::DataStream};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarCategory, CalendarDate, CalendarImportance, CryptoEtfSnapshot,
        EconomicCalendarDetail, EconomicCalendarRange, EconomicCalendarSnapshot,
        FearAndGreedSnapshot, MarketIndexEvent, MarketIndicesCatalog, NewsEvent, WalletChain,
        WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    event::{InputKind, KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{assert_has_a11y_role, assert_no_visible_text_overlap},
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_economic_calendar::{
    clock::{CalendarClock, ManualCalendarClock, add_days_clamped},
    config::{
        AlertScope, CategoryMask, EconomicCalendarConfig, ImportanceMask, PreReleaseLeadTime,
    },
    sound::CUE_CALENDAR_LIVE_RELEASE,
    view::{ListWidthTier, ToolbarLayoutTier},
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

fn is_descendant(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

fn open_listbox_popup(h: &WidgetHarness) -> NodeId {
    let portal = h.window().portal_root();
    h.dom_nodes()
        .into_iter()
        .rev()
        .find(|n| {
            n.visible && n.parent == Some(portal) && n.a11y_role == Some(accesskit::Role::ListBox)
        })
        .expect("open listbox popup")
        .id
}

fn click_exact_text_in_subtree(h: &mut WidgetHarness, root: NodeId, exact: &str) {
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible && is_descendant(h.window(), n.id, root) && n.text.as_deref() == Some(exact)
        })
        .unwrap_or_else(|| panic!("no text node == {exact:?} inside {root:?}"))
        .id;
    let r = h.rect_of(node);
    h.click(
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + r.size.height.value() * 0.5,
    );
    h.pump_until_idle(80);
}

fn click_listbox_option(h: &mut WidgetHarness, exact: &str) {
    let lb = open_listbox_popup(h);
    click_exact_text_in_subtree(h, lb, exact);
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
    assert_eq!(counters.toolbar_rebuilds, 0);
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
    crate::fixtures::set_event_actual(&mut updated[0], Some(metric("3.6%", Some(3.6), Some("%"))));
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
                && e.seconds_of_day.is_some_and(|s| s.as_u32() > 12 * 3_600)
                && e.actual().is_none()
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
            crate::fixtures::set_event_actual(ev, Some(metric("4.9%", Some(4.9), Some("%"))));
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
    crate::fixtures::set_event_actual(&mut updated[0], Some(metric("3.8%", Some(3.8), Some("%"))));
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
fn cal_filter_toggle_zero_toolbar_rebuild() {
    let (mut h, _, _, _) = build_4k_harness((1000.0, 700.0));
    let header_slot_id = widget_ref(&h).view().header_slot_node();
    let toolbar_root_id = widget_ref(&h).view().toolbar_root_node();
    let search_text_node = widget_ref(&h).view().search_input().text_node();
    let filter_btn = widget_ref(&h).view().filter_btn_node();
    assert!(h.window().children(header_slot_id).is_empty());
    let init_r = h.rect_of(filter_btn);
    assert!((init_r.size.width.value() - 24.0).abs() <= 0.5);
    assert!((init_r.size.height.value() - 24.0).abs() <= 0.5);

    h.click_node(search_text_node);
    h.pump_frames(4, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_text_node));

    h.type_text("cpi");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_text_node));

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();

    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let upcoming_sw = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming switch");
    let pinned_sw = widget_ref(&h)
        .view()
        .filter_pinned_switch()
        .expect("pinned switch");
    h.click_node(upcoming_sw);
    h.pump_frames(4, 16.6);
    assert!(h.rect_of(filter_btn).size.width.value() > 28.0);
    h.click_node(pinned_sw);
    h.pump_frames(4, 16.6);
    h.click_node(pinned_sw);
    h.pump_frames(4, 16.6);
    h.click_node(upcoming_sw);
    h.pump_frames(4, 16.6);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let restored_r = h.rect_of(filter_btn);
    assert!((restored_r.size.width.value() - 24.0).abs() <= 0.5);
    assert!((restored_r.size.height.value() - 24.0).abs() <= 0.5);
    assert_eq!(
        EconomicCalendarWidget::render_counters().toolbar_rebuilds,
        0
    );
    assert_eq!(widget_ref(&h).view().toolbar_root_node(), toolbar_root_id);
    assert!(h.window().children(header_slot_id).is_empty());
    assert_eq!(h.dom_nodes().len(), base_nodes);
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
    crate::fixtures::set_event_actual(
        &mut released_live[0],
        Some(metric("3.9%", Some(3.9), Some("%"))),
    );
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
        crate::fixtures::set_event_actual(ev, Some(metric("250K", Some(250.0), Some("K"))));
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
    crate::fixtures::set_event_actual(&mut updated[0], Some(metric("2.9%", Some(2.9), Some("%"))));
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
    let (mut h, _, _, _) = build_4k_harness((1000.0, 708.0));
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
fn cal_toolbar_two_tier_collapse_zero_node_churn_and_zero_overlap() {
    let (mut h, hub, _, _) = build_4k_harness((1080.0, 700.0));
    let today = default_today();
    let now = default_now_ms(today);
    let custom_from = add_days_clamped(today, -30);
    let custom_to = add_days_clamped(today, -24);
    seed_range(
        &hub,
        custom_from,
        custom_to,
        vec![EventBuilder::new("ev_hist_col", custom_from, Some(13 * 3_600), "April CPI").build()],
        now,
    );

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
    });
    h.pump_until_idle(40);

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let header_slot_id = widget_ref(&h).view().header_slot_node();

    let mut seen = [false; 2];
    for &(w, expected_tier) in &[
        (1080.0, ToolbarLayoutTier::FullDate),
        (360.0, ToolbarLayoutTier::FullDate),
        (320.0, ToolbarLayoutTier::IconDate),
        (240.0, ToolbarLayoutTier::IconDate),
        (320.0, ToolbarLayoutTier::IconDate),
        (360.0, ToolbarLayoutTier::FullDate),
        (1080.0, ToolbarLayoutTier::FullDate),
    ] {
        h.resize(w, 700.0);
        h.pump_until_idle(40);
        let tier = widget_ref(&h).view().toolbar_tier();
        assert_eq!(tier, expected_tier, "width={w}");
        match tier {
            ToolbarLayoutTier::FullDate => seen[0] = true,
            ToolbarLayoutTier::IconDate => seen[1] = true,
        }
        assert_no_visible_text_overlap(h.window());
        assert!(h.window().children(header_slot_id).is_empty());
        assert!(h.dom_nodes().len() <= base_nodes + 64);
    }
    assert_eq!(seen, [true, true]);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        EconomicCalendarWidget::render_counters().toolbar_rebuilds,
        0
    );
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

#[test]
fn cal_toolbar_date_change_while_collapsed_zero_layout_and_zero_churn() {
    let (mut h, hub, clock, _) = build_4k_harness((1080.0, 700.0));
    let today = default_today();
    let now = default_now_ms(today);
    let custom_from = add_days_clamped(today, -30);
    let custom_to = add_days_clamped(today, -24);
    seed_range(
        &hub,
        custom_from,
        custom_to,
        vec![EventBuilder::new("ev_hist_d", custom_from, Some(13 * 3_600), "April CPI").build()],
        now,
    );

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
    });
    h.pump_until_idle(40);

    h.resize(320.0, 700.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::IconDate
    );

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    let dr = h.rect_of(date_btn);
    assert!((dr.size.width.value() - 24.0).abs() <= 0.5);
    assert!((dr.size.height.value() - 24.0).abs() <= 0.5);
    assert_eq!(
        h.window().tooltip(date_btn),
        Some("2026-04-13 至 2026-04-19")
    );
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        EconomicCalendarWidget::render_counters().toolbar_rebuilds,
        0
    );

    for tick in 0..10 {
        clock.advance_ms(1_000);
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "steady tick {tick} after collapsed locale switch triggered layout"
        );
    }
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        EconomicCalendarWidget::render_counters().toolbar_rebuilds,
        0
    );
}

#[test]
fn cal_toolbar_search_typing_zero_toolbar_rebuild_and_zero_node_churn() {
    let (mut h, _, _, _) = build_4k_harness((1080.0, 700.0));
    let search_root = widget_ref(&h).view().search_input().root();
    let search_txt = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_txt);
    h.pump_until_idle(20);
    assert_eq!(h.window().focused_node(), Some(search_txt));

    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();
    let base_rect = h.rect_of(search_root);

    for ch in ['c', 'p', 'i'] {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        h.type_text(s);
        h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        let r = h.rect_of(search_root);
        assert!((r.origin.x.value() - base_rect.origin.x.value()).abs() <= 0.5);
        assert!((r.size.width.value() - base_rect.size.width.value()).abs() <= 0.5);
    }
    for _ in 0..3 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
        h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        let r = h.rect_of(search_root);
        assert!((r.origin.x.value() - base_rect.origin.x.value()).abs() <= 0.5);
        assert!((r.size.width.value() - base_rect.size.width.value()).abs() <= 0.5);
    }
    assert_eq!(
        EconomicCalendarWidget::render_counters().toolbar_rebuilds,
        0
    );

    h.pump_until_idle(40);
    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "post-search idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}

#[test]
fn cal_toolbar_cross_splitter_pixel_alignment_zero_idle_redraw() {
    struct SplitCalendarSource {
        hub: Arc<InMemoryKytrixHub>,
        snapshots: Mutex<VecDeque<EconomicCalendarSnapshot>>,
    }

    impl KytrixDataSource for SplitCalendarSource {
        fn account_portal_url(&self) -> &str {
            self.hub.account_portal_url()
        }
        fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
            self.hub.subscribe_entitlements()
        }
        fn subscribe_crypto_etf(
            &self,
        ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
            self.hub.subscribe_crypto_etf()
        }
        fn subscribe_market_indices_catalog(
            &self,
        ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
            self.hub.subscribe_market_indices_catalog()
        }
        fn subscribe_economic_calendar(
            &self,
        ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
            let next = self.snapshots.lock().expect("lock").pop_front();
            if let Some(snap) = next {
                self.hub.state.write().calendar = Ok(Some(snap));
            }
            self.hub.subscribe_economic_calendar()
        }
        fn fetch_economic_calendar_range(
            &self,
            from: CalendarDate,
            to: CalendarDate,
        ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
            self.hub.fetch_economic_calendar_range(from, to)
        }
        fn fetch_economic_calendar_detail(
            &self,
            event_id: SmolStr,
            series_id: Option<SmolStr>,
            history_limit: Option<u16>,
        ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
            self.hub
                .fetch_economic_calendar_detail(event_id, series_id, history_limit)
        }
        fn subscribe_fear_and_greed(
            &self,
        ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
            self.hub.subscribe_fear_and_greed()
        }
        fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
            self.hub.subscribe_news()
        }
        fn subscribe_market_indices(
            &self,
            codes: Vec<SmolStr>,
        ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
            self.hub.subscribe_market_indices(codes)
        }
        fn subscribe_wallet_transfers(
            &self,
            chain: WalletChain,
        ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
            self.hub.subscribe_wallet_transfers(chain)
        }
        fn wallet_selections(
            &self,
            chain: WalletChain,
        ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
            self.hub.wallet_selections(chain)
        }
        fn add_wallet_selection(
            &self,
            chain: WalletChain,
            address: SmolStr,
        ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
            self.hub.add_wallet_selection(chain, address)
        }
        fn remove_wallet_selection(
            &self,
            chain: WalletChain,
            address: SmolStr,
        ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
            self.hub.remove_wallet_selection(chain, address)
        }
        fn resolve_x_handle(
            &self,
            handle: SmolStr,
        ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
            self.hub.resolve_x_handle(handle)
        }
        fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
            self.hub.x_selections()
        }
        fn add_x_selection(&self, user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
            self.hub.add_x_selection(user_id)
        }
        fn remove_x_selection(
            &self,
            user_id: u64,
        ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
            self.hub.remove_x_selection(user_id)
        }
        fn fetch_x_posts(
            &self,
            before_id: Option<u64>,
            limit: Option<u16>,
        ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
            self.hub.fetch_x_posts(before_id, limit)
        }
        fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
            self.hub.subscribe_x()
        }
    }

    EconomicCalendarWidget::reset_render_counters();
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let snap_with_next_up = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_up_split", today, Some(12 * 3_600 + 600), "US CPI")
                .importance(CalendarImportance::High)
                .build(),
            EventBuilder::new(
                "ev_low_split",
                today,
                Some(12 * 3_600 + 900),
                "Minor Speech",
            )
            .importance(CalendarImportance::Low)
            .build(),
        ],
        updated_at_ms: now,
    };
    let snap_without_next_up = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_up_split", today, Some(12 * 3_600 + 600), "US CPI")
                .importance(CalendarImportance::High)
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
            EventBuilder::new(
                "ev_low_split",
                today,
                Some(12 * 3_600 + 900),
                "Minor Speech",
            )
            .importance(CalendarImportance::Low)
            .build(),
        ],
        updated_at_ms: ts(now.as_i64() + 1_000),
    };
    let hub = setup_hub(Some(snap_with_next_up.clone()));
    let split_src = Arc::new(SplitCalendarSource {
        hub,
        snapshots: Mutex::new(VecDeque::from([snap_with_next_up, snap_without_next_up])),
    });
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<EconomicCalendarWidget>()
        .expect("register");

    let cfg = EconomicCalendarConfig::default();
    let left_id = PaneId::generate();
    let right_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("CrossSplitterInvariant"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: left_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(EconomicCalendarWidget::DESCRIPTOR.id.as_str()),
                            config: Some(VersionedWidgetConfig::encode(&cfg).expect("enc")),
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: right_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(EconomicCalendarWidget::DESCRIPTOR.id.as_str()),
                            config: Some(VersionedWidgetConfig::encode(&cfg).expect("enc")),
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1080.0), px(700.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_1")));
            services.insert::<dyn KytrixDataSource>(split_src as Arc<dyn KytrixDataSource>);
            services.insert::<dyn CalendarClock>(clock as Arc<dyn CalendarClock>);
            services.insert(sound);
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        let lw = harness
            .manager
            .stage()
            .pane_widget_ref::<EconomicCalendarWidget>(&left_id);
        let rw = harness
            .manager
            .stage()
            .pane_widget_ref::<EconomicCalendarWidget>(&right_id);
        lw.is_some_and(|w| w.engine().live_initialized)
            && rw.is_some_and(|w| w.engine().live_initialized)
    });
    h.pump_until_idle(60);

    let left_w = h
        .manager
        .stage()
        .pane_widget_ref::<EconomicCalendarWidget>(&left_id)
        .expect("left");
    let right_w = h
        .manager
        .stage()
        .pane_widget_ref::<EconomicCalendarWidget>(&right_id)
        .expect("right");
    assert!(
        h.rect_of(left_w.view().next_up_strip_node())
            .size
            .height
            .value()
            > 20.0
    );
    assert_eq!(
        h.rect_of(right_w.view().next_up_strip_node())
            .size
            .height
            .value(),
        0.0
    );
    assert!(
        h.window()
            .children(left_w.view().header_slot_node())
            .is_empty()
    );
    assert!(
        h.window()
            .children(right_w.view().header_slot_node())
            .is_empty()
    );

    let l_tb_r = h.rect_of(left_w.view().toolbar_root_node());
    let r_tb_r = h.rect_of(right_w.view().toolbar_root_node());
    assert!((l_tb_r.origin.y.value() - r_tb_r.origin.y.value()).abs() <= 0.5);
    assert!((l_tb_r.size.height.value() - 33.0).abs() <= 0.5);
    assert!((r_tb_r.size.height.value() - 33.0).abs() <= 0.5);

    let left_chrome = h
        .manager
        .stage()
        .pane_chrome_nodes(&left_id)
        .expect("left chrome");
    let right_chrome = h
        .manager
        .stage()
        .pane_chrome_nodes(&right_id)
        .expect("right chrome");
    let l_hdr_r = h.rect_of(left_chrome.header_row);
    let r_hdr_r = h.rect_of(right_chrome.header_row);
    assert!((l_hdr_r.origin.y.value() - r_hdr_r.origin.y.value()).abs() <= 0.5);

    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "split idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}

#[test]
fn cal_filter_popover_setting_row_in_place_sync_zero_rebuild_and_zero_orphan_popups() {
    let (mut h, _, _, _) = build_4k_harness((1080.0, 720.0));
    h.pump_until_idle(40);
    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let pop = widget_ref(&h).active_popup_root().expect("filter popover");

    let imp_select = widget_ref(&h)
        .view()
        .filter_importance_select()
        .expect("imp_select");
    h.click_node(imp_select.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "High");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!imp_select.is_open());

    let country_combo = widget_ref(&h)
        .view()
        .filter_country_combo()
        .expect("country_combo");
    h.click_node(country_combo.root());
    h.pump_frames(8, 16.6);
    assert!(country_combo.is_open());
    h.type_text("japan");
    h.pump_frames(4, 16.6);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!country_combo.is_open());

    click_exact_text_in_subtree(&mut h, pop, "US only");
    assert_eq!(
        widget_ref(&h).config_ref().countries,
        vec![SmolStr::new_static("US")]
    );

    let cat_select = widget_ref(&h)
        .view()
        .filter_category_select()
        .expect("cat_select");
    h.click_node(cat_select.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Inflation");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!cat_select.is_open());

    let upcoming_sw = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming_sw");
    h.click_node(upcoming_sw);
    h.pump_until_idle(80);

    let pinned_sw = widget_ref(&h)
        .view()
        .filter_pinned_switch()
        .expect("pinned_sw");
    h.click_node(pinned_sw);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 5);

    click_exact_text_in_subtree(&mut h, pop, "Reset all");
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config_ref().importances, ImportanceMask::ALL);
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert!(widget_ref(&h).config_ref().countries.is_empty());
    assert!(!widget_ref(&h).config_ref().upcoming_only);
    assert!(!widget_ref(&h).config_ref().pinned_only);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let counters = EconomicCalendarWidget::render_counters();
    assert_eq!(counters.filter_popover_opens, 1);
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert!(!h.window().has_open_popups());
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);

    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "post-filter idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}

#[test]
fn cal_alert_popover_setting_row_in_place_sync_zero_rebuild_and_zero_orphan_popups() {
    let (mut h, _, _, _) = build_4k_harness((1080.0, 720.0));
    h.pump_until_idle(40);
    EconomicCalendarWidget::reset_render_counters();
    let base_nodes = h.dom_nodes().len();

    let alert_btn = widget_ref(&h).view().alert_btn_node();
    h.click_node(alert_btn);
    h.pump_until_idle(40);
    let pop_open_nodes = h.dom_nodes().len();

    let switches = widget_ref(&h)
        .view()
        .alert_switches()
        .expect("alert switches");
    for sw in switches {
        h.click_node(sw);
        h.pump_until_idle(80);
        assert_eq!(h.dom_nodes().len(), pop_open_nodes);
        h.click_node(sw);
        h.pump_until_idle(80);
        assert_eq!(h.dom_nodes().len(), pop_open_nodes);
    }

    let scope_sel = widget_ref(&h)
        .view()
        .alert_scope_select()
        .expect("alert scope select");
    h.click_node(scope_sel.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Pinned only");
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        AlertScope::PinnedOnly
    );

    let lead_sel = widget_ref(&h)
        .view()
        .alert_lead_select()
        .expect("alert lead select");
    h.click_node(lead_sel.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "15 min");
    assert_eq!(
        widget_ref(&h).config_ref().alerts.lead_time,
        PreReleaseLeadTime::Min15
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let counters = EconomicCalendarWidget::render_counters();
    assert_eq!(counters.alert_popover_opens, 1);
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert!(!h.window().has_open_popups());
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);

    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "post-alert idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}

#[test]
fn cal_popover_locale_theme_switch_clean_teardown_zero_node_leak() {
    let (mut h, _, _, _) = build_4k_harness((1080.0, 720.0));
    h.pump_until_idle(40);
    let base_nodes = h.dom_nodes().len();
    let portal_children_before = h.window().children(h.window().portal_root()).len();

    h.click_node(widget_ref(&h).view().filter_btn_node());
    h.pump_until_idle(40);
    let imp_select = widget_ref(&h)
        .view()
        .filter_importance_select()
        .expect("imp_select");
    h.click_node(imp_select.root());
    h.pump_until_idle(40);
    assert!(imp_select.is_open());
    assert!(h.window().has_open_popups());
    assert!(h.window().open_overlay_count() >= 2);

    h.set_language(Locale::ZhCn);
    assert!(!h.window().has_open_popups());
    assert!(widget_ref(&h).active_popup_root().is_none());
    h.pump_until_idle(40);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(
        h.window().children(h.window().portal_root()).len(),
        portal_children_before
    );
    assert_eq!(h.dom_nodes().len(), base_nodes);

    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "post-filter-locale idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }

    h.click_node(widget_ref(&h).view().alert_btn_node());
    h.pump_until_idle(40);
    let scope_sel = widget_ref(&h)
        .view()
        .alert_scope_select()
        .expect("alert scope select");
    h.click_node(scope_sel.root());
    h.pump_until_idle(40);
    assert!(scope_sel.is_open());
    assert!(h.window().open_overlay_count() >= 2);

    h.set_market_scheme(MarketColorScheme::Asia);
    h.set_language(Locale::En);
    assert!(!h.window().has_open_popups());
    assert!(widget_ref(&h).active_popup_root().is_none());
    h.pump_until_idle(40);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(
        h.window().children(h.window().portal_root()).len(),
        portal_children_before
    );
    assert_eq!(h.dom_nodes().len(), base_nodes);

    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "post-alert-locale-theme idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}
