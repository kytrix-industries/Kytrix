use std::{sync::Arc, time::Duration};

use i18n::locale::Locale;
use kytrix_model::domains::{
    CalendarCategory, CalendarImportance, CalendarPolarity, EconomicCalendarSnapshot,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::ChartLayer,
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    kit::icon::IconName,
    math::{CornerRadii, LogicalPoint, px},
    theme::{MarketColorScheme, blend_over},
    tree::NodeId,
};
use widget::{
    headless::{
        assertions::{assert_contains_text, assert_not_contains_text, find_node_by_a11y},
        harness::WidgetHarness,
    },
    persistence::{VersionedWidgetConfig, WidgetConfigSchemaVersion},
};
use widget_economic_calendar::{
    clock::{ManualCalendarClock, add_days_clamped, event_utc_ms},
    config::{
        AlertScope, DateRangePreset, EconomicCalendarConfig, HistoryPeriod,
        PINNED_EVENT_EXPIRY_GRACE_MS, PreReleaseLeadTime,
    },
    engine::DisplayRow,
    sound::{CUE_CALENDAR_LIVE_RELEASE, CUE_CALENDAR_PRE_RELEASE},
};

use crate::fixtures::{
    EventBuilder, default_now_ms, default_today, entitled_session, make_calendar_harness,
    make_detail, make_test_audio_hub, metric, push_live_snapshot, seed_detail, seed_range,
    setup_hub, ts, wait_until_loaded, week_bounds, widget_ref,
};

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

fn click_text_in_subtree(h: &mut WidgetHarness, root: NodeId, needle: &str) {
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, root)
                && n.text.as_deref().is_some_and(|t| t.contains(needle))
        })
        .unwrap_or_else(|| panic!("no text node containing {needle:?} inside {root:?}"));
    h.click(node.x + node.width * 0.5, node.y + node.height * 0.5);
    h.pump_frames(8, 16.6);
}

fn visual_rect_in_slot(h: &WidgetHarness, slot_idx: usize, node: NodeId) -> (f32, f32, f32, f32) {
    let view = widget_ref(h).view();
    let slot_root = view.row_slot_root(slot_idx).expect("slot root");
    let ty = h.window().node_motion(slot_root).translate.y + view.list_motion_offset_y(h.window());
    let r = h.rect_of(node);
    (
        r.origin.x.value(),
        r.origin.y.value() + ty,
        r.size.width.value(),
        r.size.height.value(),
    )
}

fn click_slot_child_visual(h: &mut WidgetHarness, slot_idx: usize, node: NodeId) {
    let (x, y, w, height) = visual_rect_in_slot(h, slot_idx, node);
    h.click(x + w * 0.5, y + height * 0.5);
    h.pump_until_idle(40);
}

fn wheel_over_first_event_slot(h: &mut WidgetHarness, steps: usize, step_dy: f32) {
    let view = widget_ref(h).view();
    let list_r = h.rect_of(view.list_stage_node());
    let list_top = list_r.origin.y.value();
    let min_y = list_top + 32.0;
    let max_y = (list_top + list_r.size.height.value() - 4.0).max(min_y);
    let slot_idx = (0..view.row_slot_count())
        .find(|&idx| {
            if view.row_slot_event_id(idx).is_none() {
                return false;
            }
            let Some(root) = view.row_slot_root(idx) else {
                return false;
            };
            let (_, y, _, height) = visual_rect_in_slot(h, idx, root);
            let cy = y + height * 0.5;
            cy >= min_y && cy <= max_y
        })
        .or_else(|| (0..view.row_slot_count()).find(|&idx| view.row_slot_event_id(idx).is_some()))
        .expect("visible event slot");
    let root = widget_ref(h)
        .view()
        .row_slot_root(slot_idx)
        .expect("slot root");
    let (x, y, w, height) = visual_rect_in_slot(h, slot_idx, root);
    let sx = x + w * 0.5;
    let sy = y + height * 0.5;
    for _ in 0..steps {
        h.wheel_px(sx, sy, 0.0, step_dy, Modifiers::empty());
    }
}

fn find_slot_for_event(h: &WidgetHarness, event_id: &str) -> usize {
    let w = widget_ref(h);
    (0..w.view().row_slot_count())
        .find(|&idx| w.view().row_slot_event_id(idx) == Some(event_id))
        .unwrap_or_else(|| panic!("event {event_id} not bound to any visible slot"))
}

fn right_click_slot(h: &mut WidgetHarness, slot_idx: usize) {
    let root = widget_ref(h)
        .view()
        .row_slot_root(slot_idx)
        .expect("slot root");
    let (x, y, w, height) = visual_rect_in_slot(h, slot_idx, root);
    let pos = LogicalPoint::new(px(x + w * 0.5), px(y + height * 0.5));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
}

fn slot_text_color(h: &WidgetHarness, node: NodeId) -> ui::color::Color {
    h.window()
        .text_content(node)
        .expect("text content")
        .style_override
        .as_ref()
        .expect("style override")
        .color
}

#[test]
fn auth_entitlement_disconnect_and_reconnect_flow() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let snap = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_cpi", today, Some(13 * 3_600), "US Core CPI")
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    };

    let hub = setup_hub(Some(snap));
    hub.set_entitlements(Some(entitled_session(false)));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();

    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        None,
    );
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "register or log in");
    assert!(!widget_ref(&h).engine().live_initialized);

    h.set_account(Some("acct_1"));
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Your current plan"))
    });
    assert!(!widget_ref(&h).engine().live_initialized);

    hub.set_entitlements(Some(entitled_session(true)));
    wait_until_loaded(&mut h);
    assert_contains_text(h.window(), "US Core CPI");

    hub.state.write().calendar_producers.clear();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });

    let snap2 = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new(
                "ev_nfp",
                today,
                Some(13 * 3_600 + 1800),
                "US Nonfarm Payrolls",
            )
            .build(),
        ],
        updated_at_ms: ts(now.as_i64() + 5_000),
    };
    hub.state.write().calendar = Ok(Some(snap2));
    h.click_text("Retry");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("US Nonfarm Payrolls"))
    });
}

#[test]
fn default_this_week_now_anchor_and_jump_pill() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut events = Vec::new();
    for i in 0..8usize {
        events.push(
            EventBuilder::new(
                &format!("past_{i}"),
                today,
                Some(8 * 3_600 + (i as u32) * 1_200),
                &format!("Past Event {i}"),
            )
            .actual(Some(metric("1.0%", Some(1.0), Some("%"))))
            .build(),
        );
    }
    for i in 0..36usize {
        events.push(
            EventBuilder::new(
                &format!("fut_{i}"),
                today,
                Some(12 * 3_600 + 1_800 + (i as u32) * 600),
                &format!("Future Event {i}"),
            )
            .build(),
        );
    }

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
        (1000.0, 560.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let w = widget_ref(&h);
    assert_eq!(w.config_ref().date_preset, DateRangePreset::ThisWeek);
    assert!(w.scroll_y() > 0.0);
    assert_contains_text(h.window(), "NOW");

    let now_idx = w.engine().now_row_index.expect("now divider present");
    let now_y = w.engine().row_offsets[now_idx];
    assert!(now_y >= w.scroll_y() && now_y <= w.scroll_y() + 120.0);

    wheel_over_first_event_slot(&mut h, 8, 120.0);
    h.pump_until_idle(160);
    assert!(widget_ref(&h).scroll_y() > now_y + 40.0);

    let jump_btn = widget_ref(&h).view().jump_pill_node();
    h.click_node(jump_btn);
    h.pump_until_idle(160);
    assert!(widget_ref(&h).scroll_y() <= now_y);
}

#[test]
fn all_day_pinned_top_sticky_header_past_dimming_and_imminent_badge() {
    let today = default_today();
    let tomorrow = add_days_clamped(today, 1);
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut events = vec![
        EventBuilder::new("ev_all_day", today, None, "US Market Holiday")
            .importance(CalendarImportance::Low)
            .category(CalendarCategory::Holiday)
            .actual(None)
            .forecast(None)
            .previous(None)
            .build(),
        EventBuilder::new("ev_past", today, Some(10 * 3_600), "Past Release")
            .actual(Some(metric("2.4%", Some(2.4), Some("%"))))
            .build(),
        EventBuilder::new("ev_imminent", today, Some(12 * 3_600 + 75), "Imminent CPI").build(),
    ];
    for i in 0..24usize {
        events.push(
            EventBuilder::new(
                &format!("tmr_{i}"),
                tomorrow,
                Some(9 * 3_600 + (i as u32) * 900),
                &format!("Tomorrow Event {i}"),
            )
            .build(),
        );
    }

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
        (1000.0, 520.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let w = widget_ref(&h);
    assert!(matches!(
        w.engine().rows[0],
        DisplayRow::DayHeader { date: d, .. } if d == today
    ));
    assert_eq!(
        w.engine().row_event(1).expect("row 1").raw.event_id,
        "ev_all_day"
    );
    assert!(w.engine().row_event(1).expect("row 1").all_day);

    let (_, sticky_text) = w.view().sticky_header_nodes();
    let sticky_str = h
        .window()
        .text_content(sticky_text)
        .expect("sticky text")
        .text
        .to_string();
    assert!(sticky_str.contains("Today"));

    let past_slot = find_slot_for_event(&h, "ev_past");
    let imm_slot = find_slot_for_event(&h, "ev_imminent");
    let past_root = w.view().row_slot_root(past_slot).expect("past slot");
    let imm_root = w.view().row_slot_root(imm_slot).expect("imm slot");
    let past_r = visual_rect_in_slot(&h, past_slot, past_root);
    let imm_r = visual_rect_in_slot(&h, imm_slot, imm_root);
    assert!(
        past_r.1 < imm_r.1,
        "past_slot={past_slot} imm_slot={imm_slot} past={past_r:?} imm={imm_r:?} past_ty={} imm_ty={}",
        h.window().node_motion(past_root).translate.y,
        h.window().node_motion(imm_root).translate.y
    );
    assert_contains_text(h.window(), "All day");
    assert_contains_text(h.window(), "1m");

    let theme = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.host.current_theme(reactive)
    };
    let past_name_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, past_root)
                && n.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Past Release"))
        })
        .expect("past name node")
        .id;
    let imm_name_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, imm_root)
                && n.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Imminent CPI"))
        })
        .expect("imm name node")
        .id;
    assert_eq!(
        slot_text_color(&h, past_name_node),
        theme.palette.text_muted
    );
    assert_eq!(
        slot_text_color(&h, imm_name_node),
        theme.palette.text_primary
    );

    clock.advance_ms(20_000);
    h.pump_frame(16.6);
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "55s");

    wheel_over_first_event_slot(&mut h, 8, 120.0);
    h.pump_until_idle(160);
    let (_, sticky_text_after) = widget_ref(&h).view().sticky_header_nodes();
    let after_str = h
        .window()
        .text_content(sticky_text_after)
        .expect("sticky text")
        .text
        .to_string();
    assert!(after_str.contains("Tomorrow"));
}

#[test]
fn next_up_priority_and_click_jump() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_med", today, Some(12 * 3_600 + 300), "Medium Soon")
            .importance(CalendarImportance::Medium)
            .build(),
        EventBuilder::new("ev_high", today, Some(12 * 3_600 + 900), "High Later")
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new(
            "ev_low_pin",
            today,
            Some(12 * 3_600 + 1800),
            "Pinned Low Target",
        )
        .importance(CalendarImportance::Low)
        .series(Some("ser_pinned_low"))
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
        "ser_pinned_low",
        make_detail("ev_low_pin", Some("ser_pinned_low"), today, 12),
    );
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

    let strip = widget_ref(&h).view().next_up_strip_node();
    let strip_texts = |harness: &WidgetHarness| -> String {
        harness
            .dom_nodes()
            .into_iter()
            .filter(|n| n.visible && is_descendant(harness.window(), n.id, strip))
            .filter_map(|n| n.text)
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert!(strip_texts(&h).contains("High Later"));
    assert!(strip_texts(&h).contains("00:15:00"));

    let pin_slot = find_slot_for_event(&h, "ev_low_pin");
    let pin_btn = widget_ref(&h)
        .view()
        .row_slot_pin_btn(pin_slot)
        .expect("pin btn");
    click_slot_child_visual(&mut h, pin_slot, pin_btn);
    assert!(strip_texts(&h).contains("Pinned Low Target"));
    assert!(strip_texts(&h).contains("00:30:00"));

    h.click_node(strip);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).selected_event_id() == Some("ev_low_pin")
            && widget_ref(harness).docked_inspector_open()
    });
}

#[test]
fn filter_popover_regions_multicombobox_search_and_config_persistence() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_us_cpi", today, Some(13 * 3_600), "US Core CPI")
            .country("US", Some("USD"))
            .category(CalendarCategory::Inflation)
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_jp_pmi", today, Some(14 * 3_600), "Japan Tankan PMI")
            .country("JP", Some("JPY"))
            .category(CalendarCategory::Manufacturing)
            .importance(CalendarImportance::Medium)
            .build(),
        EventBuilder::new("ev_past_eu", today, Some(10 * 3_600), "EU Past Retail")
            .country("EU", Some("EUR"))
            .category(CalendarCategory::Consumer)
            .importance(CalendarImportance::Low)
            .actual(Some(metric("0.2%", Some(0.2), Some("%"))))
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
        Arc::clone(&clock),
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let pop_root = widget_ref(&h).active_popup_root().expect("filter popover");

    click_text_in_subtree(&mut h, pop_root, "US only");
    assert_eq!(
        widget_ref(&h).config_ref().countries,
        vec![SmolStr::new_static("US")]
    );
    assert_contains_text(h.window(), "US Core CPI");
    assert_not_contains_text(h.window(), "Japan Tankan PMI");

    click_text_in_subtree(&mut h, pop_root, "G7");
    assert!(
        widget_ref(&h)
            .config_ref()
            .countries
            .contains(&SmolStr::new_static("JP"))
    );
    assert_contains_text(h.window(), "Japan Tankan PMI");

    let combo = widget_ref(&h)
        .view()
        .filter_country_combo()
        .expect("country combo");
    h.click_node(combo.root());
    h.pump_frames(4, 16.6);
    h.type_text("japan");
    h.pump_frames(6, 16.6);
    assert!(combo.is_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(6, 16.6);

    let cat_sel = widget_ref(&h)
        .view()
        .filter_category_select()
        .expect("cat select");
    h.click_node(cat_sel.root());
    h.pump_frames(6, 16.6);
    assert!(cat_sel.is_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(6, 16.6);

    click_text_in_subtree(&mut h, pop_root, "Upcoming only");
    assert!(widget_ref(&h).config_ref().upcoming_only);
    assert_not_contains_text(h.window(), "EU Past Retail");

    click_text_in_subtree(&mut h, pop_root, "Reset all");
    assert!(!widget_ref(&h).config_ref().has_active_filters());
    assert_contains_text(h.window(), "EU Past Retail");

    click_text_in_subtree(&mut h, pop_root, "US only");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(6, 16.6);

    let search_node = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_node);
    h.pump_frames(4, 16.6);
    h.type_text("core cpi");
    h.pump_frames(6, 16.6);
    assert_eq!(widget_ref(&h).engine().matched_events, 1);

    let saved_cfg = widget_ref(&h).config_ref().clone();
    let encoded = VersionedWidgetConfig::encode(&saved_cfg).expect("encode v2");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(2));
    let decoded: EconomicCalendarConfig = encoded.decode().expect("decode v2");
    assert_eq!(decoded.countries, vec![SmolStr::new_static("US")]);

    let mut h2 = make_calendar_harness(hub, clock, sound, decoded, (1080.0, 720.0), Some("acct_1"));
    wait_until_loaded(&mut h2);
    assert_eq!(
        widget_ref(&h2).config_ref().countries,
        vec![SmolStr::new_static("US")]
    );
    assert_eq!(widget_ref(&h2).view().search_input().value(h2.window()), "");
    assert_eq!(
        widget_ref(&h2).config_ref().date_preset,
        DateRangePreset::ThisWeek
    );
}

#[test]
fn range_rpc_cache_back_to_this_week_and_background_live() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hist_from = add_days_clamped(today, -30);
    let hist_to = add_days_clamped(today, -24);

    let live_snap = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_live", today, Some(12 * 3_600 + 600), "Live Today Event").build(),
        ],
        updated_at_ms: now,
    };
    let hist_events = vec![
        EventBuilder::new(
            "ev_hist",
            hist_from,
            Some(14 * 3_600),
            "Historical Payrolls",
        )
        .actual(Some(metric("250K", Some(250.0), Some("K"))))
        .build(),
    ];

    let hub = setup_hub(Some(live_snap));
    seed_range(&hub, hist_from, hist_to, hist_events, now);
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();

    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1080.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert_contains_text(h.window(), "Live Today Event");

    let date_btn = widget_ref(&h).view().date_btn_node();
    h.click_node(date_btn);
    h.pump_until_idle(40);
    let pop_root = widget_ref(&h).active_popup_root().expect("date popover");

    let text_inputs: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop_root)
                && h.window().editor_text(n.id).is_some()
        })
        .map(|n| n.id)
        .collect();
    assert_eq!(text_inputs.len(), 2);
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(text_inputs[0], "2026-04-13", true);
        win.set_editor_text_undoable(text_inputs[1], "2026-04-19", true);
    }
    h.pump_until_idle(20);
    click_text_in_subtree(&mut h, pop_root, "Apply");

    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Historical Payrolls"))
    });
    h.pump_until_idle(40);
    assert_eq!(hub.state.read().calendar_range_calls.len(), 1);
    assert!(!widget_ref(&h).engine().active_is_live);
    assert_contains_text(h.window(), "Historical range");

    let back_btn = widget_ref(&h).view().footer_back_btn_node();
    h.click_node(back_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).engine().active_is_live);
    assert_contains_text(h.window(), "Live Today Event");

    h.click_node(widget_ref(&h).view().date_btn_node());
    h.pump_until_idle(40);
    let pop2 = widget_ref(&h).active_popup_root().expect("date popover 2");
    let text_inputs_2: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop2)
                && h.window().editor_text(n.id).is_some()
        })
        .map(|n| n.id)
        .collect();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(text_inputs_2[0], "2026-04-13", true);
        win.set_editor_text_undoable(text_inputs_2[1], "2026-04-19", true);
    }
    h.pump_until_idle(20);
    click_text_in_subtree(&mut h, pop2, "Apply");
    assert_contains_text(h.window(), "Historical Payrolls");
    assert_eq!(hub.state.read().calendar_range_calls.len(), 1);
}

#[test]
fn beat_miss_market_scheme_neutral_and_revised_previous() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_beat", today, Some(9 * 3_600), "Higher Stronger Beat")
            .polarity(CalendarPolarity::HigherIsStronger)
            .actual(Some(metric("3.5%", Some(3.5), Some("%"))))
            .forecast(Some(metric("3.1%", Some(3.1), Some("%"))))
            .previous(Some(metric("3.0%", Some(3.0), Some("%"))))
            .revised_previous(Some(metric("2.8%", Some(2.8), Some("%"))))
            .build(),
        EventBuilder::new(
            "ev_miss_inv",
            today,
            Some(9 * 3_600 + 60),
            "Lower Stronger Miss",
        )
        .polarity(CalendarPolarity::LowerIsStronger)
        .actual(Some(metric("4.2%", Some(4.2), Some("%"))))
        .forecast(Some(metric("3.9%", Some(3.9), Some("%"))))
        .build(),
        EventBuilder::new(
            "ev_neutral",
            today,
            Some(9 * 3_600 + 120),
            "Neutral Auction",
        )
        .polarity(CalendarPolarity::Neutral)
        .actual(Some(metric("4.50%", Some(4.50), Some("%"))))
        .forecast(Some(metric("4.10%", Some(4.10), Some("%"))))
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
        "ser_ev_beat",
        make_detail("ev_beat", Some("ser_ev_beat"), today, 10),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();

    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        h.set_market_scheme(scheme);
        h.pump_until_idle(40);
        let theme = {
            let (_, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
            h.host.current_theme(reactive)
        };
        let beat_slot = find_slot_for_event(&h, "ev_beat");
        let miss_slot = find_slot_for_event(&h, "ev_miss_inv");
        let neut_slot = find_slot_for_event(&h, "ev_neutral");
        let (beat_act, _, _, _) = widget_ref(&h)
            .view()
            .row_slot_wide_cells(beat_slot)
            .expect("beat cells");
        let (miss_act, _, _, _) = widget_ref(&h)
            .view()
            .row_slot_wide_cells(miss_slot)
            .expect("miss cells");
        let (neut_act, _, _, _) = widget_ref(&h)
            .view()
            .row_slot_wide_cells(neut_slot)
            .expect("neutral cells");
        assert_eq!(slot_text_color(&h, beat_act), theme.palette.market_up);
        assert_eq!(slot_text_color(&h, miss_act), theme.palette.market_down);
        assert_eq!(slot_text_color(&h, neut_act), theme.palette.text_primary);
    }

    let beat_slot = find_slot_for_event(&h, "ev_beat");
    let beat_root = widget_ref(&h)
        .view()
        .row_slot_root(beat_slot)
        .expect("beat slot");
    click_slot_child_visual(&mut h, beat_slot, beat_root);
    assert_contains_text(h.window(), "2.8% -> 3.0%");
}

#[test]
fn wide_docked_vs_narrow_modal_inspector_chart_and_open_url() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_cpi", today, Some(13 * 3_600), "US CPI YoY")
            .series(Some("ser_us_cpi"))
            .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
            .build(),
        EventBuilder::new("ev_ppi", today, Some(14 * 3_600), "US PPI YoY")
            .series(Some("ser_us_ppi"))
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
        "ser_us_cpi",
        make_detail("ev_cpi", Some("ser_us_cpi"), today, 60),
    );
    seed_detail(
        &hub,
        "ser_us_ppi",
        make_detail("ev_ppi", Some("ser_us_ppi"), today, 48),
    );

    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 1040.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let cpi_slot = find_slot_for_event(&h, "ev_cpi");
    let cpi_root = widget_ref(&h)
        .view()
        .row_slot_root(cpi_slot)
        .expect("cpi slot");
    click_slot_child_visual(&mut h, cpi_slot, cpi_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(40);

    let all_period_btn = widget_ref(&h).view().dock_inspector().period_buttons()[2];
    h.click_node(all_period_btn);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).inspector_period(), HistoryPeriod::All);
    assert_eq!(
        widget_ref(&h).view().dock_inspector().chart_points_len(),
        36
    );

    let src_btn = widget_ref(&h).view().dock_inspector().source_btn_node();
    h.click_node(src_btn);
    h.pump_until_idle(20);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://www.bls.gov/cpi")]
    );

    let body_root = widget_ref(&h).view().body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(body_root, false);
    }
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).selected_event_id() == Some("ev_ppi")
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                == 36
    });

    h.resize(380.0, 680.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(widget_ref(&h).is_modal_inspector_open());
    assert!(h.window().open_overlay_count() >= 1);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(h.window().open_overlay_count(), 0);
}

#[test]
fn pin_series_vs_event_id_and_30d_expiry() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_series_may", today, Some(13 * 3_600), "US CPI May")
            .series(Some("ser_cpi"))
            .build(),
        EventBuilder::new(
            "ev_series_jun",
            add_days_clamped(today, 1),
            Some(13 * 3_600),
            "US CPI Jun",
        )
        .series(Some("ser_cpi"))
        .build(),
        EventBuilder::new(
            "ev_speech_once",
            today,
            Some(15 * 3_600),
            "Fed Chair Speech",
        )
        .series(None)
        .category(CalendarCategory::Speech)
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
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let cpi_slot = find_slot_for_event(&h, "ev_series_may");
    let speech_slot = find_slot_for_event(&h, "ev_speech_once");
    let cpi_pin = widget_ref(&h)
        .view()
        .row_slot_pin_btn(cpi_slot)
        .expect("cpi pin");
    click_slot_child_visual(&mut h, cpi_slot, cpi_pin);
    let speech_pin = widget_ref(&h)
        .view()
        .row_slot_pin_btn(speech_slot)
        .expect("speech pin");
    click_slot_child_visual(&mut h, speech_slot, speech_pin);

    let mut cfg = widget_ref(&h).config_ref().clone();
    assert!(cfg.pinned_series.iter().any(|s| s == "ser_cpi"));
    assert!(cfg.is_pinned("ev_series_jun", Some("ser_cpi")));
    assert!(
        cfg.pinned_events
            .iter()
            .any(|e| e.event_id == "ev_speech_once")
    );

    let speech_at = event_utc_ms(today, Some(15 * 3_600)).expect("ms");
    let far_future = speech_at + PINNED_EVENT_EXPIRY_GRACE_MS * 2 + 10_000;
    cfg.normalize_at(far_future);
    assert!(cfg.pinned_series.iter().any(|s| s == "ser_cpi"));
    assert!(cfg.pinned_events.is_empty());
}

#[test]
fn alert_scope_lead_on_release_mute_and_same_minute_batch() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut base_events = vec![
        EventBuilder::new(
            "ev_pre",
            today,
            Some(12 * 3_600 + 320),
            "US Pre-Release CPI",
        )
        .importance(CalendarImportance::High)
        .build(),
    ];
    for i in 0..5usize {
        base_events.push(
            EventBuilder::new(
                &format!("ev_batch_{i}"),
                today,
                Some(12 * 3_600 + 60),
                &format!("US NFP Component {i}"),
            )
            .importance(CalendarImportance::High)
            .build(),
        );
    }

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: base_events.clone(),
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();

    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        (1080.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert_eq!(h.spy.toasts().len(), 0);
    assert_eq!(sound.recorded_cues().len(), 0);

    let alert_btn = widget_ref(&h).view().alert_btn_node();
    h.click_node(alert_btn);
    h.pump_until_idle(40);
    let pop = widget_ref(&h).active_popup_root().expect("alert popover");
    click_text_in_subtree(&mut h, pop, "Pinned only");
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        AlertScope::PinnedOnly
    );
    click_text_in_subtree(&mut h, pop, "High importance & pinned");
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        AlertScope::HighAndPinned
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    clock.advance_ms(30_000);
    h.pump_frame(16.6);
    h.pump_until_idle(40);
    assert_eq!(sound.count_cue(CUE_CALENDAR_PRE_RELEASE.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);

    h.spy.clear_toasts();
    sound.clear_recorded_cues();
    clock.advance_ms(1_500);

    let mut released = base_events;
    for ev in &mut released[1..6] {
        ev.actual = Some(metric("220K", Some(220.0), Some("K")));
    }
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: released,
            updated_at_ms: ts(now.as_i64() + 60_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    h.pump_until_idle(140);

    assert_eq!(h.spy.toasts().len(), 1);
    assert!(h.spy.toasts()[0].title.contains("5"));
    assert_eq!(sound.count_cue(CUE_CALENDAR_LIVE_RELEASE.as_str()), 1);

    h.click_node(widget_ref(&h).view().alert_btn_node());
    h.pump_until_idle(40);
    let pop_mute = widget_ref(&h)
        .active_popup_root()
        .expect("alert popover for sound toggle");
    click_text_in_subtree(&mut h, pop_mute, "Sound alerts");
    h.pump_until_idle(80);
    assert!(!widget_ref(&h).config_ref().alerts.sound_enabled);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let mut cfg = widget_ref(&h).config_ref().clone();
    cfg.alerts.lead_time = PreReleaseLeadTime::Min15;
    assert_eq!(cfg.alerts.lead_time.minutes(), Some(15));
}

#[test]
fn context_menu_actions_and_clipboard() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_us", today, Some(13 * 3_600), "US CPI Core")
            .country("US", Some("USD"))
            .category(CalendarCategory::Inflation)
            .actual(Some(metric("3.3%", Some(3.3), Some("%"))))
            .build(),
        EventBuilder::new("ev_eu", today, Some(14 * 3_600), "EU GDP Flash")
            .country("EU", Some("EUR"))
            .category(CalendarCategory::Growth)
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
        "ser_ev_us",
        make_detail("ev_us", Some("ser_ev_us"), today, 6),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();

    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1080.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let us_slot = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, us_slot);
    h.click_text("Copy summary");
    h.pump_until_idle(40);
    let copied = h.spy.clipboard();
    assert_eq!(copied.len(), 1);
    assert!(copied[0].contains("[US] US CPI Core"));
    assert!(copied[0].contains("3.3%"));

    let us_slot = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, us_slot);
    h.click_text("Only this country/region: US");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().countries,
        vec![SmolStr::new_static("US")]
    );
    assert_eq!(widget_ref(&h).engine().matched_events, 1);
    let stage = widget_ref(&h).view().list_stage_node();
    assert!(!h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, stage)
            && n.text
                .as_deref()
                .is_some_and(|t| t.contains("EU GDP Flash"))
    }));

    let us_slot = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, us_slot);
    h.click_text("Clear all filters");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().countries.is_empty());
    assert_contains_text(h.window(), "EU GDP Flash");

    let us_slot = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, us_slot);
    h.click_text("View details & chart");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
}

#[test]
fn dehydrate_rehydrate_timezone_locale_and_theme() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_late", today, Some(22 * 3_600), "US FOMC Late")
            .series(Some("ser_fomc"))
            .actual(Some(metric("5.25%", Some(5.25), Some("%"))))
            .build(),
        EventBuilder::new("ev_mid", today, Some(14 * 3_600), "US Retail Sales")
            .series(Some("ser_retail"))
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
        "ser_fomc",
        make_detail("ev_late", Some("ser_fomc"), today, 12),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();

    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1080.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let late_slot = find_slot_for_event(&h, "ev_late");
    let late_root = widget_ref(&h)
        .view()
        .row_slot_root(late_slot)
        .expect("late");
    click_slot_child_visual(&mut h, late_slot, late_root);
    let search_node = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_node);
    h.pump_frames(4, 16.6);
    h.type_text("fomc");
    h.pump_frames(6, 16.6);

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
    wait_until_loaded(&mut h);
    let primary_after = h.manager.stage().pane_ids()[0].clone();
    h.primary_pane = primary_after;
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "fomc"
    );
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_late"));

    let clear_btn = widget_ref(&h).view().search_input().clear_button();
    h.click_node(clear_btn);
    h.pump_until_idle(40);

    h.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    h.pump_until_idle(40);
    let late_ev = widget_ref(&h)
        .engine()
        .active_dataset()
        .expect("ds")
        .get_by_id("ev_late")
        .expect("ev_late");
    assert_eq!(late_ev.local_date, add_days_clamped(today, 1));
    assert_eq!(late_ev.local_hhmm, Some((6, 0)));
    assert_contains_text(h.window(), "UTC+8");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "实际");
    assert_contains_text(h.window(), "预期");
    assert_contains_text(h.window(), "前值");

    h.set_language(Locale::En);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Actual");

    assert!(find_node_by_a11y(h.window(), accesskit::Role::Grid, "Economic Calendar").is_some());
}

#[test]
fn two_loaded_snapshots_in_one_tick_preserve_all_release_alerts() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let mut events = vec![
        EventBuilder::new("ev_a", today, Some(12 * 3_600 + 60), "US CPI A")
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_b", today, Some(12 * 3_600 + 120), "US PPI B")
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
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    h.spy.clear_toasts();
    sound.clear_recorded_cues();

    events[0].actual = Some(metric("3.5%", Some(3.5), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: events.clone(),
            updated_at_ms: ts(now.as_i64() + 1_000),
        },
    );
    events[1].actual = Some(metric("2.8%", Some(2.8), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events,
            updated_at_ms: ts(now.as_i64() + 2_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("2.8%"))
    });
    h.pump_frames(6, 16.6);

    let toasts = h.spy.toasts();
    let mentions_a = toasts.iter().any(|t| {
        t.title.contains("US CPI A") || t.detail.as_deref().is_some_and(|d| d.contains("US CPI A"))
    });
    let mentions_b = toasts.iter().any(|t| {
        t.title.contains("US PPI B") || t.detail.as_deref().is_some_and(|d| d.contains("US PPI B"))
    });
    let batch_of_2 = toasts.iter().any(|t| t.title.contains('2'));
    assert!(
        (mentions_a && mentions_b) || batch_of_2,
        "ev_a alert was dropped when 2 Loaded snapshots arrived in one tick! toasts={toasts:?}"
    );
}

#[test]
fn live_push_during_history_after_ttl_expiry_does_not_refetch_or_reset_scroll() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hist_from = add_days_clamped(today, -30);
    let hist_to = add_days_clamped(today, -24);

    let mut live_events = vec![
        EventBuilder::new("ev_live", today, Some(12 * 3_600 + 600), "Live Today Event").build(),
    ];
    let hist_events: Vec<_> = (0..40)
        .map(|i| {
            EventBuilder::new(
                &format!("ev_hist_{i}"),
                hist_from,
                Some(8 * 3_600 + (i as u32) * 300),
                &format!("Historical Event {i}"),
            )
            .actual(Some(metric("2.1%", Some(2.1), Some("%"))))
            .build()
        })
        .collect();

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
        sound,
        EconomicCalendarConfig::default(),
        (1080.0, 500.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    h.click_node(widget_ref(&h).view().date_btn_node());
    h.pump_until_idle(40);
    let pop = widget_ref(&h).active_popup_root().expect("date pop");
    let inputs: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop)
                && h.window().editor_text(n.id).is_some()
        })
        .map(|n| n.id)
        .collect();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(inputs[0], "2026-04-13", true);
        win.set_editor_text_undoable(inputs[1], "2026-04-19", true);
    }
    h.pump_until_idle(20);
    click_text_in_subtree(&mut h, pop, "Apply");
    h.pump_until(Duration::from_secs(3), |harness| {
        !widget_ref(harness).engine().active_is_live
            && harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("Historical Event 0"))
    });
    h.pump_until_idle(40);
    assert_eq!(hub.state.read().calendar_range_calls.len(), 1);

    wheel_over_first_event_slot(&mut h, 4, 100.0);
    h.pump_until_idle(160);
    let scroll_before = widget_ref(&h).scroll_y();
    assert!(scroll_before > 50.0);

    clock.advance_ms(305_000);
    live_events[0].actual = Some(metric("3.9%", Some(3.9), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: live_events,
            updated_at_ms: ts(now.as_i64() + 305_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    h.pump_frames(10, 16.6);

    assert_eq!(
        hub.state.read().calendar_range_calls.len(),
        1,
        "live push triggered spurious range RPC after cache TTL expiry"
    );
    assert!(
        (widget_ref(&h).scroll_y() - scroll_before).abs() < 1.0,
        "live push reset historical scroll_y from {scroll_before} to {}",
        widget_ref(&h).scroll_y()
    );
}

#[test]
fn closed_inspector_does_not_refetch_detail_on_live_print() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let mut events = vec![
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

    let slot = find_slot_for_event(&h, "ev_cache");
    let slot_root = widget_ref(&h)
        .view()
        .row_slot_root(slot)
        .expect("slot root");
    click_slot_child_visual(&mut h, slot, slot_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open() && widget_ref(harness).detail_cache_len() == 1
    });
    assert_eq!(hub.state.read().calendar_detail_calls.len(), 1);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());

    events[0].actual = Some(metric("2.9%", Some(2.9), Some("%")));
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
        harness.visible_texts().iter().any(|t| t.contains("2.9%"))
    });
    h.pump_frames(10, 16.6);
    assert_eq!(
        hub.state.read().calendar_detail_calls.len(),
        1,
        "closed inspector should not trigger detail RPC on live print"
    );
}

#[test]
fn alert_scope_all_matched_respects_pinned_only_filter() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let mut events = vec![
        EventBuilder::new("ev_unpinned", today, Some(12 * 3_600 + 60), "Unpinned CPI")
            .importance(CalendarImportance::High)
            .series(Some("ser_unpinned"))
            .build(),
        EventBuilder::new("ev_pinned", today, Some(12 * 3_600 + 120), "Pinned Speech")
            .importance(CalendarImportance::Low)
            .series(Some("ser_pinned"))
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
    let mut cfg = EconomicCalendarConfig {
        pinned_only: true,
        pinned_series: vec![SmolStr::new_static("ser_pinned")],
        ..EconomicCalendarConfig::default()
    };
    cfg.alerts.scope = AlertScope::AllMatched;

    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        Arc::clone(&sound),
        cfg,
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    h.spy.clear_toasts();
    sound.clear_recorded_cues();

    events[0].actual = Some(metric("3.5%", Some(3.5), Some("%")));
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
        widget_ref(harness)
            .engine()
            .live_store
            .get_by_id("ev_unpinned")
            .and_then(|e| e.raw.actual.as_ref())
            .is_some()
    });
    h.pump_frames(6, 16.6);

    assert_eq!(
        h.spy.toasts().len(),
        0,
        "unpinned event fired alert under AlertScope::AllMatched + pinned_only=true: {:?}",
        h.spy.toasts()
    );
    assert_eq!(sound.recorded_cues().len(), 0);
}

#[test]
fn narrow_row_displays_event_reference_with_name() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_ref", today, Some(13 * 3_600), "US Core CPI")
            .series(Some("ser_ref"))
            .actual(Some(metric("3.0%", Some(3.0), Some("%"))))
            .forecast(Some(metric("3.0%", Some(3.0), Some("%"))))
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
        (320.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert_eq!(
        widget_ref(&h).view().list_tier(),
        widget_economic_calendar::view::ListWidthTier::Narrow
    );
    assert_contains_text(h.window(), "US Core CPI (May)");
}

#[test]
fn docked_inspector_chart_rebuilds_geometry_on_panel_resize() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_cpi", today, Some(13 * 3_600), "US Core CPI")
            .series(Some("ser_cpi"))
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
        "ser_cpi",
        make_detail("ev_cpi", Some("ser_cpi"), today, 12),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (820.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_cpi");
    let slot_root = widget_ref(&h)
        .view()
        .row_slot_root(slot)
        .expect("slot root");
    click_slot_child_visual(&mut h, slot, slot_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(40);

    let plot_w_820 = h
        .rect_of(widget_ref(&h).view().dock_inspector().plot_box_node())
        .size
        .width
        .value();
    let x_last_820 = widget_ref(&h)
        .view()
        .dock_inspector()
        .chart_point_x(11)
        .expect("x_last_820");

    h.resize(1200.0, 760.0);
    h.pump_until_idle(40);
    let plot_w_1200 = h
        .rect_of(widget_ref(&h).view().dock_inspector().plot_box_node())
        .size
        .width
        .value();
    let x_last_1200 = widget_ref(&h)
        .view()
        .dock_inspector()
        .chart_point_x(11)
        .expect("x_last_1200");
    assert!(
        (x_last_1200 - x_last_820).abs() > 20.0,
        "chart geometry stayed stale after resize ({plot_w_820} -> {plot_w_1200}): x_last={x_last_820} -> {x_last_1200}"
    );
}

fn current_theme(h: &mut WidgetHarness) -> Arc<ui::theme::Theme> {
    let (_, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
    h.host.current_theme(reactive)
}

fn first_icon_in_subtree(window: &ui::app::Window, root: NodeId) -> Option<IconName> {
    if let Some(img) = window.image_content(root)
        && let Some(icon) = IconName::from_resource_id(img.resource_id)
    {
        return Some(icon);
    }
    for child in window.children(root) {
        if let Some(found) = first_icon_in_subtree(window, child) {
            return Some(found);
        }
    }
    None
}

fn subtree_texts(h: &WidgetHarness, root: NodeId) -> Vec<String> {
    h.dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant(h.window(), n.id, root))
        .filter_map(|n| n.text)
        .filter(|t| !t.trim().is_empty())
        .collect()
}

fn find_modal_chart_and_plot(h: &WidgetHarness, modal_panel: NodeId) -> (NodeId, NodeId) {
    let chart_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.kind == "Chart" && is_descendant(h.window(), n.id, modal_panel))
        .expect("modal chart node")
        .id;
    let plot_box = h.window().parent(chart_node).expect("modal plot_box");
    (chart_node, plot_box)
}

fn chart_grid_end_and_last_disc_x(window: &ui::app::Window, chart_node: NodeId) -> (f32, f32) {
    let content = window.chart_content(chart_node).expect("chart content");
    let grid_end_x = content
        .layers
        .iter()
        .find_map(|layer| match layer {
            ChartLayer::Polyline(p) if p.points.len() == 2 => Some(p.points[1].x.0),
            _ => None,
        })
        .expect("horizontal gridline");
    let last_disc_x = content
        .layers
        .iter()
        .filter_map(|layer| match layer {
            ChartLayer::Discs(discs) => discs.last().map(|d| d.center.x.0),
            _ => None,
        })
        .next_back()
        .expect("actual disc");
    (grid_end_x, last_disc_x)
}

#[test]
fn sticky_header_centered_matches_day_row_and_clips_underneath() {
    let today = default_today();
    let tomorrow = add_days_clamped(today, 1);
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut events = Vec::new();
    for i in 0..6usize {
        events.push(
            EventBuilder::new(
                &format!("td_{i}"),
                today,
                Some(12 * 3_600 + 600 + (i as u32) * 300),
                &format!("Today Event {i}"),
            )
            .build(),
        );
    }
    for i in 0..16usize {
        events.push(
            EventBuilder::new(
                &format!("tmr_{i}"),
                tomorrow,
                Some(9 * 3_600 + (i as u32) * 300),
                &format!("Tomorrow Event {i}"),
            )
            .build(),
        );
    }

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
        (1000.0, 480.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    wheel_over_first_event_slot(&mut h, 1, 20.0);
    h.pump_until_idle(60);

    let theme = current_theme(&mut h);
    let w = widget_ref(&h);
    let (sticky_root, sticky_text) = w.view().sticky_header_nodes();
    let sticky_r = h.rect_of(sticky_root);
    let text_r = h.rect_of(sticky_text);
    let sticky_cy = sticky_r.origin.y.value() + sticky_r.size.height.value() * 0.5;
    let text_cy = text_r.origin.y.value() + text_r.size.height.value() * 0.5;
    assert!(
        (sticky_cy - text_cy).abs() <= 1.0,
        "sticky text not vertically centered: sticky_cy={sticky_cy} text_cy={text_cy}"
    );
    assert_eq!(
        h.window().visual_style(sticky_root).unwrap().background,
        theme.palette.section_card
    );

    let tmr_header_slot = (0..w.view().row_slot_count())
        .find(|&idx| {
            let root = w.view().row_slot_root(idx).expect("slot");
            subtree_texts(&h, root)
                .iter()
                .any(|t| t.contains("Tomorrow"))
        })
        .expect("visible tomorrow day header");
    let tmr_slot_root = w.view().row_slot_root(tmr_header_slot).expect("slot root");
    let day_box_bg = h
        .window()
        .children(tmr_slot_root)
        .into_iter()
        .filter_map(|c| h.window().visual_style(c))
        .find(|v| v.background == theme.palette.section_card);
    assert!(day_box_bg.is_some());

    let clip_host = w.view().rows_clip_host_node();
    let rows_layer = w.view().rows_layer_node();
    let clip_ty = h.window().node_motion(clip_host).translate.y;
    let rows_ty = h.window().node_motion(rows_layer).translate.y;
    assert!((clip_ty - 28.0).abs() <= 0.1);
    let scroll_y = w.scroll_y();
    let vis_start = w.engine().visible_window(scroll_y, 400.0, 2).start;
    let frac = scroll_y - w.engine().row_offsets[vis_start];
    assert!(((clip_ty + rows_ty) + frac).abs() <= 0.2);

    let list_r = h.rect_of(w.view().list_stage_node());
    let probe_x = list_r.origin.x.value() + list_r.size.width.value() * 0.5;
    let probe_y = list_r.origin.y.value() + 14.0;
    h.hover(probe_x, probe_y);
    assert!(widget_ref(&h).view().row_hover_card_root().is_none());
    h.click(probe_x, probe_y);
    h.pump_until_idle(20);
    assert!(widget_ref(&h).selected_event_id().is_none());

    let next_header_y = widget_ref(&h)
        .engine()
        .day_headers
        .iter()
        .map(|dh| widget_ref(&h).engine().row_offsets[dh.row_index])
        .find(|&y| y > widget_ref(&h).scroll_y() + 28.0)
        .expect("next header");
    let push_delta = (next_header_y - 12.0) - widget_ref(&h).scroll_y();
    h.wheel_px(
        probe_x,
        list_r.origin.y.value() + 80.0,
        0.0,
        push_delta,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);
    let push_state = widget_ref(&h)
        .engine()
        .sticky_day_header_at(widget_ref(&h).scroll_y())
        .expect("sticky push state");
    assert!(push_state.push_up_offset_y < 0.0);
    let expected_bottom = (28.0 + push_state.push_up_offset_y).max(0.0);
    assert!((h.window().node_motion(clip_host).translate.y - expected_bottom).abs() <= 0.2);

    let search_node = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_node);
    h.pump_frames(2, 16.6);
    h.type_text("zzzz_no_match");
    h.pump_until_idle(40);
    assert!((h.window().node_motion(sticky_root).translate.y + 28.0).abs() <= 0.1);
    assert!((h.window().node_motion(clip_host).translate.y).abs() <= 0.1);
}

#[test]
fn jump_pill_top_center_liquidations_style_and_direction_icon() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut events = Vec::new();
    for i in 0..20usize {
        events.push(
            EventBuilder::new(
                &format!("past_{i}"),
                today,
                Some(6 * 3_600 + (i as u32) * 600),
                &format!("Past Event {i}"),
            )
            .actual(Some(metric("1.0%", Some(1.0), Some("%"))))
            .build(),
        );
    }
    for i in 0..32usize {
        events.push(
            EventBuilder::new(
                &format!("fut_{i}"),
                today,
                Some(12 * 3_600 + 1_200 + (i as u32) * 600),
                &format!("Future Event {i}"),
            )
            .build(),
        );
    }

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
        (1000.0, 520.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let jump_btn = widget_ref(&h).view().jump_pill_node();
    let jump_icon = widget_ref(&h).view().jump_pill_icon_node();
    assert!(h.window().is_pointer_transparent(jump_btn));

    wheel_over_first_event_slot(&mut h, 10, 120.0);
    h.pump_until_idle(120);

    let theme = current_theme(&mut h);
    let p = theme.palette;
    assert!(!h.window().is_pointer_transparent(jump_btn));
    let list_r = h.rect_of(widget_ref(&h).view().list_stage_node());
    let pill_r = h.rect_of(jump_btn);
    assert!((pill_r.size.height.value() - 22.0).abs() <= 0.5);
    assert!((pill_r.origin.y.value() - (list_r.origin.y.value() + 34.0)).abs() <= 1.0);
    let list_cx = list_r.origin.x.value() + list_r.size.width.value() * 0.5;
    let pill_cx = pill_r.origin.x.value() + pill_r.size.width.value() * 0.5;
    assert!((pill_cx - list_cx).abs() <= 1.5);

    let vis = h.window().visual_style(jump_btn).expect("jump visual");
    assert_eq!(vis.background, blend_over(p.glass_floating, p.canvas));
    assert_eq!(vis.corner_radius, CornerRadii::all(theme.radius.base));
    assert_eq!(vis.shadow, Some(p.shadow_floating));
    assert_eq!(
        first_icon_in_subtree(h.window(), jump_icon),
        Some(IconName::ArrowLineUp)
    );

    h.click_node(jump_btn);
    h.pump_until_idle(120);
    assert!(h.window().is_pointer_transparent(jump_btn));
    assert_eq!(
        h.window().visual_style(jump_btn).unwrap().background,
        Color::TRANSPARENT
    );

    wheel_over_first_event_slot(&mut h, 10, -120.0);
    h.pump_until_idle(120);
    assert!(!h.window().is_pointer_transparent(jump_btn));
    assert_eq!(
        first_icon_in_subtree(h.window(), jump_icon),
        Some(IconName::ArrowLineDown)
    );

    h.click_node(jump_btn);
    h.pump_until_idle(120);
    assert!(h.window().is_pointer_transparent(jump_btn));
}

#[test]
fn filter_importance_checkboxes_multiselect_and_min_one_guard() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_h", today, Some(13 * 3_600), "High Event")
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_m", today, Some(13 * 3_600 + 60), "Med Event")
            .importance(CalendarImportance::Medium)
            .build(),
        EventBuilder::new("ev_l", today, Some(13 * 3_600 + 120), "Low Event")
            .importance(CalendarImportance::Low)
            .build(),
        EventBuilder::new("ev_u", today, Some(13 * 3_600 + 180), "Unspec Event")
            .importance(CalendarImportance::Unspecified)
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
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    h.click_node(widget_ref(&h).view().filter_btn_node());
    h.pump_until_idle(40);

    let checks = widget_ref(&h)
        .view()
        .filter_importance_checkboxes()
        .expect("importance checkboxes");
    let r0 = h.rect_of(checks[0].1);
    let r1 = h.rect_of(checks[1].1);
    let r2 = h.rect_of(checks[2].1);
    let r3 = h.rect_of(checks[3].1);
    assert!((r0.origin.y.value() - r1.origin.y.value()).abs() <= 1.0);
    assert!(r0.origin.x.value() < r1.origin.x.value());
    assert!((r2.origin.y.value() - r3.origin.y.value()).abs() <= 1.0);
    assert!(r2.origin.x.value() < r3.origin.x.value());
    assert!(r2.origin.y.value() > r0.origin.y.value() + 10.0);

    for &(_, node) in &checks {
        assert_eq!(
            h.dom_nodes()
                .into_iter()
                .find(|n| n.id == node)
                .and_then(|n| n.a11y_toggled),
            Some(accesskit::Toggled::True)
        );
    }

    for &(_, cb_id) in checks.iter().skip(1) {
        h.click_node(cb_id);
        h.pump_until_idle(20);
    }
    assert!(
        widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::High)
    );
    assert!(
        !widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::Medium)
    );
    assert!(
        !widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::Low)
    );
    assert!(
        !widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::Unspecified)
    );

    let theme = current_theme(&mut h);
    let high_btn = widget_ref(&h).view().high_btn_node();
    assert_eq!(
        h.window().visual_style(high_btn).unwrap().background,
        theme.palette.accent_soft
    );

    h.click_node(checks[0].1);
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::High)
    );
    assert_eq!(
        h.dom_nodes()
            .into_iter()
            .find(|n| n.id == checks[0].1)
            .and_then(|n| n.a11y_toggled),
        Some(accesskit::Toggled::True)
    );

    h.click_node(checks[1].1);
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::Medium)
    );
    assert_ne!(
        h.window().visual_style(high_btn).unwrap().background,
        theme.palette.accent_soft
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.click_node(high_btn);
    h.pump_until_idle(20);
    h.click_node(widget_ref(&h).view().filter_btn_node());
    h.pump_until_idle(40);
    let checks_after = widget_ref(&h)
        .view()
        .filter_importance_checkboxes()
        .expect("checkboxes");
    let toggled: Vec<_> = checks_after
        .iter()
        .map(|&(imp, node)| {
            (
                imp,
                h.dom_nodes()
                    .into_iter()
                    .find(|n| n.id == node)
                    .and_then(|n| n.a11y_toggled),
            )
        })
        .collect();
    assert_eq!(
        toggled,
        vec![
            (CalendarImportance::High, Some(accesskit::Toggled::True)),
            (CalendarImportance::Medium, Some(accesskit::Toggled::False)),
            (CalendarImportance::Low, Some(accesskit::Toggled::False)),
            (
                CalendarImportance::Unspecified,
                Some(accesskit::Toggled::False)
            ),
        ]
    );
}

#[test]
fn pane_header_alert_button_toolbar_order_and_no_mute() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![EventBuilder::new("ev1", today, Some(13 * 3_600), "US CPI").build()],
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let v = widget_ref(&h).view();
    let alert_btn = v.alert_btn_node();
    let toolbar = v.toolbar_node();
    let alert_r = h.rect_of(alert_btn);
    let toolbar_r = h.rect_of(toolbar);
    assert!(!is_descendant(h.window(), alert_btn, toolbar));
    assert!(alert_r.origin.y.value() < toolbar_r.origin.y.value());
    assert!((alert_r.size.height.value() - 24.0).abs() <= 1.0);
    assert_eq!(
        first_icon_in_subtree(h.window(), alert_btn),
        Some(IconName::Bell)
    );

    let date_seg_x = h.rect_of(v.date_seg_node()).origin.x.value();
    let prev_x = h.rect_of(v.prev_btn_node()).origin.x.value();
    let date_x = h.rect_of(v.date_btn_node()).origin.x.value();
    let next_x = h.rect_of(v.next_btn_node()).origin.x.value();
    let search_x = h.rect_of(v.search_input().root()).origin.x.value();
    let high_x = h.rect_of(v.high_btn_node()).origin.x.value();
    let pinned_x = h.rect_of(v.pinned_btn_node()).origin.x.value();
    let filter_x = h.rect_of(v.filter_btn_node()).origin.x.value();
    assert!(date_seg_x < prev_x);
    assert!(prev_x < date_x);
    assert!(date_x < next_x);
    assert!(next_x < search_x);
    assert!(search_x < high_x);
    assert!(high_x < pinned_x);
    assert!(pinned_x < filter_x);

    let has_volume_icon = h.dom_nodes().into_iter().any(|n| {
        h.window()
            .image_content(n.id)
            .and_then(|img| IconName::from_resource_id(img.resource_id))
            .is_some_and(|ic| matches!(ic, IconName::VolumeOn | IconName::VolumeOff))
    });
    assert!(!has_volume_icon);

    h.click_node(alert_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().is_alert_popover_open());
    let pop = widget_ref(&h).active_popup_root().expect("alert pop");
    assert!(
        subtree_texts(&h, pop)
            .iter()
            .any(|t| t.contains("Sound alerts"))
    );
}

#[test]
fn pin_icons_switch_between_star_and_star_fill() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_star", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_star"))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_star",
        make_detail("ev_star", Some("ser_star"), today, 10),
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

    let slot = find_slot_for_event(&h, "ev_star");
    let slot_root = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, slot_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
    h.pump_until_idle(40);

    let v = widget_ref(&h).view();
    let row_pin_btn = v.row_slot_pin_btn(slot).expect("row pin btn");
    let toolbar_pinned_btn = v.pinned_btn_node();
    let insp_pin_btn = v.dock_inspector().pin_btn_node();

    assert_eq!(
        first_icon_in_subtree(h.window(), row_pin_btn),
        Some(IconName::Star)
    );
    assert_eq!(
        first_icon_in_subtree(h.window(), toolbar_pinned_btn),
        Some(IconName::Star)
    );
    assert_eq!(
        first_icon_in_subtree(h.window(), insp_pin_btn),
        Some(IconName::Star)
    );

    click_slot_child_visual(&mut h, slot, row_pin_btn);
    assert_eq!(
        first_icon_in_subtree(h.window(), row_pin_btn),
        Some(IconName::StarFill)
    );
    assert_eq!(
        first_icon_in_subtree(h.window(), insp_pin_btn),
        Some(IconName::StarFill)
    );

    h.click_node(toolbar_pinned_btn);
    h.pump_until_idle(40);
    assert_eq!(
        first_icon_in_subtree(h.window(), toolbar_pinned_btn),
        Some(IconName::StarFill)
    );

    h.click_node(insp_pin_btn);
    h.pump_until_idle(40);
    assert_eq!(
        first_icon_in_subtree(h.window(), insp_pin_btn),
        Some(IconName::Star)
    );
    assert_eq!(
        first_icon_in_subtree(h.window(), toolbar_pinned_btn),
        Some(IconName::StarFill)
    );
}

#[test]
fn next_up_order_transparent_bg_and_bottom_separator() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let mut events = vec![
        EventBuilder::new("ev_next", today, Some(12 * 3_600 + 600), "US CPI Next")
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

    let v = widget_ref(&h).view();
    let strip = v.next_up_strip_node();
    let divider = v.next_up_divider_node();
    let (badge, countdown, name) = v.next_up_child_nodes();
    let strip_r = h.rect_of(strip);
    let div_r = h.rect_of(divider);
    let badge_r = h.rect_of(badge);
    let cd_r = h.rect_of(countdown);
    let name_r = h.rect_of(name);

    assert!(strip_r.size.height.value() > 10.0);
    assert!(div_r.size.height.value() >= 0.5);
    assert!(div_r.origin.y.value() >= strip_r.origin.y.value() + strip_r.size.height.value() - 1.0);
    assert!(badge_r.origin.x.value() < cd_r.origin.x.value());
    assert!(cd_r.origin.x.value() < name_r.origin.x.value());
    assert_eq!(
        h.window().visual_style(strip).unwrap().background,
        Color::TRANSPARENT
    );

    events[0].actual = Some(metric("3.4%", Some(3.4), Some("%")));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events,
            updated_at_ms: ts(now.as_i64() + 5_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("3.4%"))
    });
    h.pump_until_idle(140);

    let strip_vis = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == strip)
        .is_some_and(|n| n.visible);
    let div_vis = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == divider)
        .is_some_and(|n| n.visible);
    assert!(!strip_vis);
    assert!(!div_vis);
}

#[test]
fn table_header_left_blank_right_aligned_and_country_region_i18n() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_us", today, Some(13 * 3_600), "US Core CPI")
                .country("US", Some("USD"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let w = widget_ref(&h);
    let (ht, hc, hi, hn) = w.view().left_header_cell_nodes();
    for node in [ht, hc, hi, hn] {
        assert!(h.window().text(node).is_none());
        assert!(h.window().children(node).is_empty());
    }

    let (ha, hs, hf, hp) = w.view().header_cell_nodes();
    let slot = find_slot_for_event(&h, "ev_us");
    let (ca, cs, cf, cp) = w.view().row_slot_wide_cells(slot).expect("wide cells");
    for (hdr, cell) in [(ha, ca), (hs, cs), (hf, cf), (hp, cp)] {
        let hr = h.rect_of(hdr);
        let cr = h.rect_of(cell);
        let h_right = hr.origin.x.value() + hr.size.width.value();
        let c_right = cr.origin.x.value() + cr.size.width.value();
        assert!((h_right - c_right).abs() <= 1.0);
    }

    let ph_en = h
        .window()
        .editor(w.view().search_input().text_node())
        .expect("search editor")
        .placeholder
        .clone();
    assert!(ph_en.contains("countries/regions"));

    h.click_node(widget_ref(&h).view().filter_btn_node());
    h.pump_until_idle(40);
    let pop_en = widget_ref(&h).active_popup_root().expect("filter pop en");
    let pop_en_texts = subtree_texts(&h, pop_en);
    assert!(pop_en_texts.iter().any(|t| t == "Country/Region"));
    assert!(pop_en_texts.iter().any(|t| t == "All Countries/Regions"));
    assert!(!pop_en_texts.iter().any(|t| t == "Country"));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    right_click_slot(&mut h, slot);
    assert_contains_text(h.window(), "Only this country/region: US");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);

    let ph_zh = h
        .window()
        .editor(widget_ref(&h).view().search_input().text_node())
        .expect("search editor zh")
        .placeholder
        .clone();
    assert!(ph_zh.contains("国家或地区"));

    h.click_node(widget_ref(&h).view().filter_btn_node());
    h.pump_until_idle(40);
    let pop_zh = widget_ref(&h).active_popup_root().expect("filter pop zh");
    let pop_zh_texts = subtree_texts(&h, pop_zh);
    assert!(pop_zh_texts.iter().any(|t| t == "国家或地区"));
    assert!(pop_zh_texts.iter().any(|t| t == "全部国家或地区"));
    for t in &pop_zh_texts {
        if t.contains("国家") {
            assert!(
                t.contains("国家或地区"),
                "found legacy bare '国家' in {t:?}"
            );
        }
    }
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let slot_zh = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, slot_zh);
    assert_contains_text(h.window(), "仅看该国家或地区: US");
}

#[test]
fn inspector_layout_tintonly_below_cursor_and_dual_y_axes() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_insp", today, Some(13 * 3_600), "US CPI YoY")
                .series(Some("ser_insp"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_insp",
        make_detail("ev_insp", Some("ser_insp"), today, 24),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 860.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_insp");
    let slot_root = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    let (x, y, w_px, height) = visual_rect_in_slot(&h, slot, slot_root);
    h.click(x + w_px * 0.5, y + height * 0.5);
    h.pump_until_idle(80);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(80);

    let insp = widget_ref(&h).view().dock_inspector();
    let imp_r = h.rect_of(insp.imp_bars_node());
    let meta_r = h.rect_of(insp.meta_text_node());
    let cat_r = h.rect_of(insp.category_badge_node());
    assert!(imp_r.origin.x.value() < meta_r.origin.x.value());
    assert!(meta_r.origin.x.value() < cat_r.origin.x.value());

    for btn in [insp.pin_btn_node(), insp.copy_btn_node()] {
        let vis = h.window().visual_style(btn).expect("tint btn");
        assert_eq!(vis.background, Color::TRANSPARENT);
    }

    let plot_vis = h
        .window()
        .visual_style(insp.plot_box_node())
        .expect("plot visual");
    assert_eq!(plot_vis.background, Color::TRANSPARENT);
    assert_eq!(plot_vis.border.width.0, 0.0);

    let legend_texts = subtree_texts(&h, insp.chart_legend_row_node());
    assert!(legend_texts.iter().any(|t| t == "Surprise Δ (Left)"));
    assert!(legend_texts.iter().any(|t| t == "Actual (Right)"));
    assert!(legend_texts.iter().any(|t| t == "Forecast (Right)"));

    let left_y_r = h.rect_of(insp.left_y_axis_node());
    let plot_r = h.rect_of(insp.plot_box_node());
    let right_y_r = h.rect_of(insp.right_y_axis_node());
    assert!(
        left_y_r.origin.x.value() + left_y_r.size.width.value() <= plot_r.origin.x.value() + 1.0
    );
    assert!(
        plot_r.origin.x.value() + plot_r.size.width.value() <= right_y_r.origin.x.value() + 1.0
    );
    assert!(
        !insp.chart_geom().left_y_ticks.is_empty() && insp.chart_geom().left_y_ticks.len() <= 3
    );
    assert!(
        !insp.chart_geom().right_y_ticks.is_empty() && insp.chart_geom().right_y_ticks.len() <= 3
    );

    let cursor_x = plot_r.origin.x.value() + plot_r.size.width.value() * 0.5;
    let cursor_y = plot_r.origin.y.value() + 24.0;
    h.hover(cursor_x, cursor_y);
    h.pump_until_idle(20);
    let hover_root = widget_ref(&h)
        .view()
        .dock_inspector()
        .chart_hover_card_root()
        .expect("hover card visible");
    let card_r = h.rect_of(hover_root);
    assert!(
        card_r.origin.y.value() >= cursor_y + 8.0,
        "expected hover card below cursor: card_y={} cursor_y={cursor_y}",
        card_r.origin.y.value()
    );

    h.wheel_px(
        cursor_x,
        plot_r.origin.y.value() - 30.0,
        0.0,
        80.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(80);
    let scrolled_plot_r = h
        .window()
        .node_screen_rect(widget_ref(&h).view().dock_inspector().plot_box_node());
    h.hover(
        scrolled_plot_r.origin.x.value() + scrolled_plot_r.size.width.value() * 0.6,
        scrolled_plot_r.origin.y.value() + 24.0,
    );
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );
}

#[test]
fn locale_switch_updates_segmented_controls_search_placeholder_and_inspector() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_loc", today, Some(13 * 3_600), "US CPI")
                .series(Some("ser_loc"))
                .actual(Some(metric("3.1%", Some(3.1), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_loc",
        make_detail("ev_loc", Some("ser_loc"), today, 12),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 820.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_loc");
    let slot_root = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, slot_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(40);

    let check_locale = |h: &WidgetHarness,
                        expected_date: [&str; 4],
                        expected_ph: &str,
                        expected_period: [&str; 3],
                        expected_legend: &str| {
        let v = widget_ref(h).view();
        let date_texts = subtree_texts(h, v.date_seg_node());
        for lbl in expected_date {
            assert!(
                date_texts.iter().any(|t| t == lbl),
                "missing {lbl} in {date_texts:?}"
            );
        }
        let ph = h
            .window()
            .editor(v.search_input().text_node())
            .expect("search editor")
            .placeholder
            .clone();
        assert_eq!(ph, expected_ph);
        let period_texts: Vec<String> = v
            .dock_inspector()
            .period_buttons()
            .iter()
            .flat_map(|&b| subtree_texts(h, b))
            .collect();
        for lbl in expected_period {
            assert!(
                period_texts.iter().any(|t| t == lbl),
                "missing {lbl} in {period_texts:?}"
            );
        }
        let legend_texts = subtree_texts(h, v.dock_inspector().chart_legend_row_node());
        assert!(legend_texts.iter().any(|t| t == expected_legend));
    };

    check_locale(
        &h,
        ["Today", "Tomorrow", "This week", "Next week"],
        "Search events, countries/regions, currencies...",
        ["1Y", "3Y", "All"],
        "Surprise Δ (Left)",
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    check_locale(
        &h,
        ["今日", "明日", "本周", "下周"],
        "搜索事件、国家或地区、货币...",
        ["1年", "3年", "全部"],
        "偏差 Δ (左轴)",
    );

    let date_seg_root = widget_ref(&h).view().date_seg_node();
    let seg_children = h.window().children(date_seg_root);
    let capsule = seg_children[0];
    let selected_btn = seg_children[3];
    let btn_r = h.window().node_screen_rect(selected_btn);
    let cap_override = h
        .window()
        .node_motion(capsule)
        .rect_override()
        .expect("capsule rect override");
    assert!((cap_override[0] - btn_r.origin.x.0).abs() <= 1.0);
    assert!((cap_override[2] - btn_r.size.width.0).abs() <= 1.0);

    h.set_language(Locale::En);
    h.pump_until_idle(60);
    check_locale(
        &h,
        ["Today", "Tomorrow", "This week", "Next week"],
        "Search events, countries/regions, currencies...",
        ["1Y", "3Y", "All"],
        "Surprise Δ (Left)",
    );
}

#[test]
fn docked_to_modal_resize_refreshes_chart_width_without_pointer() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_modal_reflow", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_reflow"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_reflow",
        make_detail("ev_modal_reflow", Some("ser_reflow"), today, 36),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_modal_reflow");
    let slot_root = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, slot_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(40);

    h.resize(700.0, 760.0);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(widget_ref(&h).is_modal_inspector_open());

    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let (chart_700, plot_700) = find_modal_chart_and_plot(&h, modal_panel);
    let plot_w_700 = h.rect_of(plot_700).size.width.value();
    assert!(plot_w_700 > 320.0);
    let (grid_end_700, last_x_700) = chart_grid_end_and_last_disc_x(h.window(), chart_700);
    assert!((grid_end_700 + 8.0 - plot_w_700).abs() <= 1.0);
    assert!(last_x_700 > plot_w_700 * 0.85);

    h.resize(580.0, 760.0);
    h.pump_until_idle(60);
    let modal_panel_580 = widget_ref(&h).modal_root_node().expect("modal panel 580");
    let (chart_580, plot_580) = find_modal_chart_and_plot(&h, modal_panel_580);
    let plot_w_580 = h.rect_of(plot_580).size.width.value();
    assert!(
        plot_w_580 < plot_w_700,
        "plot_w_580={plot_w_580} plot_w_700={plot_w_700} modal_580={:?} modal_700={:?}",
        h.rect_of(modal_panel_580),
        h.rect_of(modal_panel)
    );
    let (grid_end_580, last_x_580) = chart_grid_end_and_last_disc_x(h.window(), chart_580);
    assert!((grid_end_580 + 8.0 - plot_w_580).abs() <= 1.0);
    assert!(last_x_580 < last_x_700);

    h.resize(740.0, 760.0);
    h.pump_until_idle(60);
    let modal_panel_740 = widget_ref(&h).modal_root_node().expect("modal panel 740");
    let (chart_740, plot_740) = find_modal_chart_and_plot(&h, modal_panel_740);
    let plot_w_740 = h.rect_of(plot_740).size.width.value();
    assert!(plot_w_740 > plot_w_580);
    let (grid_end_740, _) = chart_grid_end_and_last_disc_x(h.window(), chart_740);
    assert!((grid_end_740 + 8.0 - plot_w_740).abs() <= 1.0);

    h.resize(1100.0, 760.0);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());
    let dock_insp = widget_ref(&h).view().dock_inspector();
    let dock_plot_w = h.rect_of(dock_insp.plot_box_node()).size.width.value();
    assert!((dock_insp.chart_geom().width - dock_plot_w).abs() <= 1.0);
}

#[test]
fn modal_chart_hover_card_z_order_above_modal_and_zero_leak() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_z", today, Some(13 * 3_600), "US CPI")
                .series(Some("ser_z"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(&hub, "ser_z", make_detail("ev_z", Some("ser_z"), today, 24));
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

    let portal_children_before = h.window().children(h.window().portal_root()).len();
    let dom_nodes_before = h.dom_nodes().len();

    let slot = find_slot_for_event(&h, "ev_z");
    let slot_root = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, slot_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open() && widget_ref(harness).detail_cache_len() == 1
    });
    h.pump_until_idle(40);

    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let scrim = h.window().parent(modal_panel).expect("modal scrim");
    let (_, plot_box) = find_modal_chart_and_plot(&h, modal_panel);
    let plot_r = h.rect_of(plot_box);

    h.hover(
        plot_r.origin.x.value() + plot_r.size.width.value() * 0.5,
        plot_r.origin.y.value() + 24.0,
    );
    h.pump_until_idle(20);

    let portal_root = h.window().portal_root();
    let portal_children = h.window().children(portal_root);
    let nodes = h.dom_nodes();
    let scrim_dump = nodes.iter().find(|n| n.id == scrim).expect("scrim in dom");
    let hover_dump = nodes
        .iter()
        .find(|n| {
            n.visible
                && h.window().node_motion(n.id).opacity.unwrap_or(1.0) > 0.01
                && n.parent == Some(portal_root)
                && n.id != scrim
                && n.width > 1.0
        })
        .expect("visible hover card in portal");
    assert!(
        hover_dump.z_index > scrim_dump.z_index,
        "hover_dump={hover_dump:?} scrim_dump={scrim_dump:?} portal_nodes={:?}",
        nodes
            .iter()
            .filter(|n| n.parent == Some(portal_root))
            .map(|n| (
                n.id,
                n.visible,
                n.z_index,
                n.width,
                n.height,
                n.text.clone()
            ))
            .collect::<Vec<_>>()
    );
    assert!(scrim_dump.z_index >= 2_000_000);
    assert!(hover_dump.z_index >= 2_000_000);

    let scrim_pos = portal_children
        .iter()
        .position(|&id| id == scrim)
        .expect("scrim idx");
    let hover_pos = portal_children
        .iter()
        .position(|&id| id == hover_dump.id)
        .expect("hover idx");
    assert!(hover_pos > scrim_pos);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(
        h.window().children(h.window().portal_root()).len(),
        portal_children_before
    );
    assert_eq!(h.dom_nodes().len(), dom_nodes_before);
}
