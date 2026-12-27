use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use audio::hub::AudioHub;
use data_core::{download::BoxFuture, stream::DataStream};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarCategory, CalendarDate, CalendarImportance, CalendarPolarity, CryptoEtfSnapshot,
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
use time::UtcOffset;
use tokio::sync::{oneshot, watch};
use ui::{
    chart::{ActiveBarGlowShape, ChartLayer},
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{CornerRadii, LogicalPoint, LogicalSize, px},
    style::VisualStyle,
    theme::{MarketColorScheme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contains_text, assert_no_visible_text_overlap, assert_not_contains_text,
            find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_economic_calendar::{
    chart::{
        HOVER_GLOW_INNER_SIGMA, HOVER_GLOW_OUTER_SIGMA, HOVER_TIP_RADIUS_PX, PLOT_PAD_LEFT_PX,
        PLOT_PAD_RIGHT_PX, PLOT_PAD_TOP_PX,
    },
    clock::{CalendarClock, ManualCalendarClock, add_days_clamped, event_utc_ms},
    config::{
        AlertScope, CategoryMask, DateRangePreset, EconomicCalendarConfig, HistoryPeriod,
        ImportanceMask, PINNED_EVENT_EXPIRY_GRACE_MS, PreReleaseLeadTime,
    },
    engine::DisplayRow,
    sound::{CUE_CALENDAR_LIVE_RELEASE, CUE_CALENDAR_PRE_RELEASE},
    view::ToolbarLayoutTier,
    widget::EconomicCalendarWidget,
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

fn click_exact_text_in_subtree(h: &mut WidgetHarness, root: NodeId, exact: &str) {
    let node = find_exact_text_node_in_subtree(h, root, exact);
    let r = h.rect_of(node);
    h.click(
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + r.size.height.value() * 0.5,
    );
    h.pump_frames(8, 16.6);
}

fn find_exact_text_node_in_subtree(h: &WidgetHarness, root: NodeId, exact: &str) -> NodeId {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible && is_descendant(h.window(), n.id, root) && n.text.as_deref() == Some(exact)
        })
        .unwrap_or_else(|| panic!("no text node == {exact:?} inside {root:?}"))
        .id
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

fn click_listbox_option(h: &mut WidgetHarness, exact: &str) {
    let lb = open_listbox_popup(h);
    click_exact_text_in_subtree(h, lb, exact);
}

fn find_clear_button(h: &WidgetHarness, trigger_root: NodeId) -> Option<NodeId> {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, trigger_root)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.id != trigger_root
        })
        .map(|n| n.id)
}

fn has_separator_box(h: &WidgetHarness, root: NodeId) -> bool {
    h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, root)
            && n.kind == "Box"
            && n.height <= 1.5
            && n.width > 40.0
    })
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
            Some(12 * 3_600 + 900),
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
    assert!(strip_texts(&h).contains("Next major"));
    assert!(strip_texts(&h).contains("High Later"));
    assert!(strip_texts(&h).contains("00:15:00"));

    let pin_slot = find_slot_for_event(&h, "ev_low_pin");
    let pin_btn = widget_ref(&h)
        .view()
        .row_slot_pin_btn(pin_slot)
        .expect("pin btn");
    click_slot_child_visual(&mut h, pin_slot, pin_btn);
    assert!(strip_texts(&h).contains("Next pinned"));
    assert!(strip_texts(&h).contains("Pinned Low Target"));
    assert!(strip_texts(&h).contains("00:15:00"));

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

    let upcoming_sw = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming switch");
    h.click_node(upcoming_sw);
    h.pump_frames(8, 16.6);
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
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(h.window().open_overlay_count(), 0);

    let ppi_slot = find_slot_for_event(&h, "ev_ppi");
    let ppi_root = widget_ref(&h)
        .view()
        .row_slot_root(ppi_slot)
        .expect("ppi slot");
    click_slot_child_visual(&mut h, ppi_slot, ppi_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
    });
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
    let scope_sel = widget_ref(&h)
        .view()
        .alert_scope_select()
        .expect("alert scope select");
    h.click_node(scope_sel.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Pinned only");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        AlertScope::PinnedOnly
    );
    h.click_node(scope_sel.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "High importance & pinned");
    h.pump_until_idle(40);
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
        crate::fixtures::set_event_actual(ev, Some(metric("220K", Some(220.0), Some("K"))));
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
    let sound_sw = widget_ref(&h)
        .view()
        .alert_switches()
        .expect("alert switches")[0];
    h.click_node(sound_sw);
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
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(widget_ref(&h).selected_event_id(), None);
    h.click_text("Copy summary");
    h.pump_until_idle(40);
    let copied = h.spy.clipboard();
    assert_eq!(copied.len(), 1);
    assert!(copied[0].contains("[US] US CPI Core"));
    assert!(copied[0].contains("3.3%"));
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());

    let us_slot = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, us_slot);
    assert!(!widget_ref(&h).docked_inspector_open());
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
    assert!(!widget_ref(&h).docked_inspector_open());
    h.click_text("Clear all filters");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().countries.is_empty());
    assert_contains_text(h.window(), "EU GDP Flash");

    let us_slot = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, us_slot);
    assert!(!widget_ref(&h).docked_inspector_open());
    h.click_text("View details & chart");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_us"));
}

#[test]
fn right_click_row_only_opens_context_menu_without_opening_inspector() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_us", today, Some(13 * 3_600), "US CPI Core")
            .series(Some("ser_ev_us"))
            .country("US", Some("USD"))
            .category(CalendarCategory::Inflation)
            .actual(Some(metric("3.3%", Some(3.3), Some("%"))))
            .build(),
        EventBuilder::new("ev_eu", today, Some(14 * 3_600), "EU GDP Flash")
            .series(Some("ser_ev_eu"))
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
    seed_detail(
        &hub,
        "ser_ev_eu",
        make_detail("ev_eu", Some("ser_ev_eu"), today, 6),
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
    EconomicCalendarWidget::reset_render_counters();

    let us_slot = find_slot_for_event(&h, "ev_us");
    right_click_slot(&mut h, us_slot);
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert_contains_text(h.window(), "View details & chart");
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(widget_ref(&h).selected_event_id(), None);
    assert_eq!(EconomicCalendarWidget::render_counters().detail_fetches, 0);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_none());

    let us_root = widget_ref(&h)
        .view()
        .row_slot_root(us_slot)
        .expect("slot root");
    let (ux, uy, uw, uh) = visual_rect_in_slot(&h, us_slot, us_root);
    let hold_pos = LogicalPoint::new(px(ux + uw * 0.5), px(uy + uh * 0.5));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: hold_pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: hold_pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_some());
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: hold_pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(widget_ref(&h).selected_event_id(), None);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let us_pin = widget_ref(&h)
        .view()
        .row_slot_pin_btn(us_slot)
        .expect("pin btn");
    let (px_x, px_y, px_w, px_h) = visual_rect_in_slot(&h, us_slot, us_pin);
    let pin_pos = LogicalPoint::new(px(px_x + px_w * 0.5), px(px_y + px_h * 0.5));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pin_pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pin_pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pin_pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert!(
        !widget_ref(&h)
            .config_ref()
            .is_pinned("ev_us", Some("ser_ev_us"))
    );
    assert!(!widget_ref(&h).docked_inspector_open());
    assert_eq!(widget_ref(&h).selected_event_id(), None);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    click_slot_child_visual(&mut h, us_slot, us_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_us"));

    let eu_slot = find_slot_for_event(&h, "ev_eu");
    right_click_slot(&mut h, eu_slot);
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert_contains_text(h.window(), "Only this country/region: EU");
    assert!(widget_ref(&h).docked_inspector_open());
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_us"));

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());

    h.resize(420.0, 680.0);
    h.pump_until_idle(40);

    let eu_narrow_slot = find_slot_for_event(&h, "ev_eu");
    right_click_slot(&mut h, eu_narrow_slot);
    assert!(widget_ref(&h).active_popup_root().is_some());
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert!(!widget_ref(&h).docked_inspector_open());
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_us"));

    h.click_text("View details & chart");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
    });
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_eu"));

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_modal_inspector_open());

    let us_narrow_slot = find_slot_for_event(&h, "ev_us");
    let us_narrow_root = widget_ref(&h)
        .view()
        .row_slot_root(us_narrow_slot)
        .expect("narrow root");
    click_slot_child_visual(&mut h, us_narrow_slot, us_narrow_root);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
    });
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_us"));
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

    crate::fixtures::set_event_actual(&mut events[0], Some(metric("3.5%", Some(3.5), Some("%"))));
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: events.clone(),
            updated_at_ms: ts(now.as_i64() + 1_000),
        },
    );
    crate::fixtures::set_event_actual(&mut events[1], Some(metric("2.8%", Some(2.8), Some("%"))));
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
    crate::fixtures::set_event_actual(
        &mut live_events[0],
        Some(metric("3.9%", Some(3.9), Some("%"))),
    );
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

    crate::fixtures::set_event_actual(&mut events[0], Some(metric("2.9%", Some(2.9), Some("%"))));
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

    crate::fixtures::set_event_actual(&mut events[0], Some(metric("3.5%", Some(3.5), Some("%"))));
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
            .and_then(|e| e.raw.actual())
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
fn filter_popover_setting_row_layout_importance_and_category_all_semantics() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_h", today, Some(13 * 3_600), "High Event")
            .country("US", Some("USD"))
            .category(CalendarCategory::Inflation)
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_m", today, Some(13 * 3_600 + 60), "Med Event")
            .country("JP", Some("JPY"))
            .category(CalendarCategory::Employment)
            .importance(CalendarImportance::Medium)
            .build(),
        EventBuilder::new("ev_l", today, Some(13 * 3_600 + 120), "Low Event")
            .country("EU", Some("EUR"))
            .category(CalendarCategory::Growth)
            .importance(CalendarImportance::Low)
            .build(),
        EventBuilder::new("ev_u", today, Some(13 * 3_600 + 180), "Unspec Event")
            .country("GB", Some("GBP"))
            .category(CalendarCategory::Consumer)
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
    let pop = widget_ref(&h).active_popup_root().expect("filter popover");

    assert!((h.rect_of(pop).size.width.value() - 360.0).abs() <= 0.5);
    assert!(!has_separator_box(&h, pop));

    let hdr_title_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop, "Filters"));
    let reset_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Reset all")
        })
        .expect("reset button")
        .id;
    let reset_r = h.rect_of(reset_btn);
    assert!(
        hdr_title_r.origin.x.value() + hdr_title_r.size.width.value() <= reset_r.origin.x.value()
    );
    assert_eq!(h.window().focus_policy(reset_btn), FocusPolicy::None);
    assert!((h.window().visual_style(reset_btn).unwrap().opacity - 0.50).abs() <= 0.05);

    let imp_select = widget_ref(&h)
        .view()
        .filter_importance_select()
        .expect("imp_select");
    let country_combo = widget_ref(&h)
        .view()
        .filter_country_combo()
        .expect("country_combo");
    let cat_select = widget_ref(&h)
        .view()
        .filter_category_select()
        .expect("cat_select");
    let upcoming_sw = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming_sw");
    let pinned_sw = widget_ref(&h)
        .view()
        .filter_pinned_switch()
        .expect("pinned_sw");

    let has_all_countries_btn = h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, pop)
            && !is_descendant(h.window(), n.id, country_combo.root())
            && n.text
                .as_deref()
                .is_some_and(|t| t == "All Countries/Regions" || t == "全部国家或地区")
    });
    assert!(!has_all_countries_btn);

    let lbl_imp_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop, "Importance"));
    let lbl_country_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop, "Country/Region"));
    let lbl_cat_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop, "Category"));
    let lbl_up_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop, "Upcoming only"));
    let lbl_pin_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop, "Pinned"));
    for pair in [lbl_imp_r, lbl_country_r, lbl_cat_r, lbl_up_r, lbl_pin_r].windows(2) {
        assert!(pair[0].origin.y.value() + pair[0].size.height.value() < pair[1].origin.y.value());
    }

    let preset_rects: Vec<_> = [
        "Major economies",
        "G7",
        "Americas",
        "Europe",
        "Asia-Pacific",
        "US only",
    ]
    .into_iter()
    .map(|lbl| {
        let btn = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(h.window(), n.id, pop)
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some(lbl)
            })
            .unwrap_or_else(|| panic!("missing region preset button {lbl:?}"))
            .id;
        h.rect_of(btn)
    })
    .collect();
    for pr in &preset_rects {
        assert!(
            pr.origin.y.value()
                > lbl_country_r.origin.y.value() + lbl_country_r.size.height.value()
        );
        assert!(pr.origin.y.value() + pr.size.height.value() < lbl_cat_r.origin.y.value());
    }
    let min_preset_row = preset_rects
        .iter()
        .min_by(|a, b| a.origin.y.value().total_cmp(&b.origin.y.value()))
        .expect("min preset row");
    let max_preset_row = preset_rects
        .iter()
        .max_by(|a, b| a.origin.y.value().total_cmp(&b.origin.y.value()))
        .expect("max preset row");
    assert!(
        max_preset_row.origin.y.value()
            >= min_preset_row.origin.y.value() + min_preset_row.size.height.value() + 4.0 - 0.5
    );

    let r_imp = h.rect_of(imp_select.root());
    let r_country = h.rect_of(country_combo.root());
    let r_cat = h.rect_of(cat_select.root());
    for r in [r_imp, r_country, r_cat] {
        assert!((r.size.width.value() - 176.0).abs() <= 0.5);
        assert!((r.size.height.value() - 24.0).abs() <= 0.5);
    }
    let right_imp = r_imp.origin.x.value() + r_imp.size.width.value();
    let right_country = r_country.origin.x.value() + r_country.size.width.value();
    let right_cat = r_cat.origin.x.value() + r_cat.size.width.value();
    assert!((right_imp - right_country).abs() <= 0.5);
    assert!((right_country - right_cat).abs() <= 0.5);

    let r_up_sw = h.rect_of(upcoming_sw);
    let r_pin_sw = h.rect_of(pinned_sw);
    assert!(r_up_sw.origin.x.value() >= lbl_up_r.origin.x.value() + lbl_up_r.size.width.value());
    assert!(r_pin_sw.origin.x.value() >= lbl_pin_r.origin.x.value() + lbl_pin_r.size.width.value());
    assert!((r_up_sw.size.width.value() - 28.0).abs() <= 0.5);
    assert!((r_up_sw.size.height.value() - 16.0).abs() <= 0.5);
    assert!((r_pin_sw.size.width.value() - 28.0).abs() <= 0.5);
    assert!((r_pin_sw.size.height.value() - 16.0).abs() <= 0.5);

    assert!(imp_select.selected().is_empty());
    assert!(country_combo.selected().is_empty());
    assert!(cat_select.selected().is_empty());
    assert_eq!(
        subtree_texts(&h, imp_select.root()),
        vec!["All importances"]
    );
    assert_eq!(
        subtree_texts(&h, country_combo.root()),
        vec!["All Countries/Regions"]
    );
    assert_eq!(subtree_texts(&h, cat_select.root()), vec!["All categories"]);
    assert!(find_clear_button(&h, imp_select.root()).is_none());
    assert!(find_clear_button(&h, country_combo.root()).is_none());
    assert!(find_clear_button(&h, cat_select.root()).is_none());

    h.click_node(imp_select.root());
    h.pump_until_idle(40);
    assert!(imp_select.is_open());
    click_listbox_option(&mut h, "High");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    assert_eq!(imp_select.selected(), vec![0]);
    assert_eq!(subtree_texts(&h, imp_select.root()), vec!["High"]);
    assert!(find_clear_button(&h, imp_select.root()).is_some());
    assert_eq!(h.window().focus_policy(reset_btn), FocusPolicy::TabStop);

    click_listbox_option(&mut h, "Medium");
    h.pump_until_idle(40);
    assert_eq!(imp_select.selected(), vec![0, 1]);
    assert_eq!(subtree_texts(&h, imp_select.root()), vec!["High", "+1"]);

    click_listbox_option(&mut h, "Low");
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "Unspecified");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().importances, ImportanceMask::ALL);
    assert!(imp_select.selected().is_empty());
    assert_eq!(
        subtree_texts(&h, imp_select.root()),
        vec!["All importances"]
    );
    assert!(find_clear_button(&h, imp_select.root()).is_none());
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!imp_select.is_open());
    assert!(widget_ref(&h).view().is_filter_popover_open());

    h.click_node(cat_select.root());
    h.pump_until_idle(40);
    assert!(cat_select.is_open());
    click_listbox_option(&mut h, "Inflation");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    assert_eq!(cat_select.selected().len(), 1);
    assert!(find_clear_button(&h, cat_select.root()).is_some());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!cat_select.is_open());

    let cat_clear = find_clear_button(&h, cat_select.root()).expect("cat clear button");
    h.click_node(cat_clear);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert!(cat_select.selected().is_empty());
    assert_eq!(subtree_texts(&h, cat_select.root()), vec!["All categories"]);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().is_filter_popover_open());

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    h.click_node(widget_ref(&h).view().filter_btn_node());
    h.pump_until_idle(40);
    let pop_zh = widget_ref(&h).active_popup_root().expect("filter pop zh");
    let zh_texts = subtree_texts(&h, pop_zh);
    for expected in [
        "筛选",
        "重置全部",
        "重要性",
        "全部重要度",
        "国家或地区",
        "全部国家或地区",
        "分类",
        "全部分类",
        "仅看待公布",
        "仅看已关注",
    ] {
        assert!(
            zh_texts.iter().any(|t| t == expected),
            "missing zh filter text {expected:?} in {zh_texts:?}"
        );
    }
}

#[test]
fn pane_toolbar_default_controls_order_and_no_mute() {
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

    let theme = current_theme(&mut h);
    let v = widget_ref(&h).view();
    let header_slot = v.header_slot_node();
    let body_root = v.body_root();
    let toolbar_root = v.toolbar_root_node();
    let toolbar_row = v.toolbar_row_node();
    let date_btn = v.date_btn_node();
    let search_root = v.search_input().root();
    let filter_btn = v.filter_btn_node();
    let alert_btn = v.alert_btn_node();

    assert!(h.window().children(header_slot).is_empty());
    assert_eq!(h.window().children(body_root)[0], toolbar_root);
    assert_eq!(
        h.window().children(toolbar_row),
        vec![date_btn, search_root, filter_btn, alert_btn]
    );

    let toolbar_r = h.rect_of(toolbar_root);
    let date_r = h.rect_of(date_btn);
    let search_r = h.rect_of(search_root);
    let filter_r = h.rect_of(filter_btn);
    let alert_r = h.rect_of(alert_btn);
    assert!((toolbar_r.size.height.value() - 33.0).abs() <= 0.5);
    for r in [date_r, search_r, filter_r, alert_r] {
        assert!((r.size.height.value() - 24.0).abs() <= 0.5);
    }
    assert!(
        search_r.size.width.value() > 800.0,
        "search_root width {} should fill space without 240px cap",
        search_r.size.width.value()
    );
    let gap_ds = search_r.origin.x.value() - (date_r.origin.x.value() + date_r.size.width.value());
    let gap_sf =
        filter_r.origin.x.value() - (search_r.origin.x.value() + search_r.size.width.value());
    let gap_fa =
        alert_r.origin.x.value() - (filter_r.origin.x.value() + filter_r.size.width.value());
    assert!((gap_ds - 4.0).abs() <= 0.5, "gap_ds={gap_ds}");
    assert!((gap_sf - 4.0).abs() <= 0.5, "gap_sf={gap_sf}");
    assert!((gap_fa - 4.0).abs() <= 0.5, "gap_fa={gap_fa}");

    assert_eq!(
        first_icon_in_subtree(h.window(), alert_btn),
        Some(IconName::Bell)
    );
    assert_eq!(
        h.window().visual_style(date_btn).unwrap().background,
        theme.palette.control
    );
    assert_eq!(
        h.window().visual_style(filter_btn).unwrap().background,
        theme.palette.control
    );
    assert_eq!(
        h.window().visual_style(alert_btn).unwrap().background,
        theme.palette.control
    );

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
    let sound_sw = widget_ref(&h)
        .view()
        .alert_switches()
        .expect("alert switches")[0];
    h.click_node(sound_sw);
    h.pump_frames(8, 16.6);
    assert!(!widget_ref(&h).config_ref().alerts.sound_enabled);
    assert_eq!(
        h.window()
            .visual_style(widget_ref(&h).view().alert_btn_node())
            .unwrap()
            .background,
        theme.palette.control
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
    let insp_pin_btn = v.dock_inspector().pin_btn_node();

    assert_eq!(
        first_icon_in_subtree(h.window(), row_pin_btn),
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

    h.click_node(insp_pin_btn);
    h.pump_until_idle(40);
    assert_eq!(
        first_icon_in_subtree(h.window(), insp_pin_btn),
        Some(IconName::Star)
    );
    assert_eq!(
        first_icon_in_subtree(h.window(), row_pin_btn),
        Some(IconName::Star)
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
    let (prefix, countdown, name) = v.next_up_child_nodes();
    let strip_r = h.rect_of(strip);
    let div_r = h.rect_of(divider);
    let prefix_r = h.rect_of(prefix);
    let cd_r = h.rect_of(countdown);
    let name_r = h.rect_of(name);

    assert!(strip_r.size.height.value() > 10.0);
    assert!(div_r.size.height.value() >= 0.5);
    assert!(div_r.origin.y.value() >= strip_r.origin.y.value() + strip_r.size.height.value() - 1.0);
    assert!(prefix_r.origin.x.value() < cd_r.origin.x.value());
    assert!(cd_r.origin.x.value() < name_r.origin.x.value());
    assert_eq!(
        h.window().visual_style(strip).unwrap().background,
        Color::TRANSPARENT
    );
    assert_eq!(
        h.window().visual_style(prefix).unwrap().background,
        Color::TRANSPARENT
    );
    assert_eq!(h.window().text(prefix), Some("Next major"));

    crate::fixtures::set_event_actual(&mut events[0], Some(metric("3.4%", Some(3.4), Some("%"))));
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
    let card_r = h.visual_rect_of(hover_root);
    if cursor_x + 12.0 + card_r.size.width.value() <= 1100.0 - 8.0 {
        assert!(
            (card_r.origin.x.value() - (cursor_x + 12.0)).abs() <= 1.0,
            "expected hover card 12px right of cursor ({cursor_x}): card_r={card_r:?}"
        );
    } else {
        assert!(
            (card_r.origin.x.value() + card_r.size.width.value() - (cursor_x - 12.0)).abs() <= 1.0,
            "expected hover card flipped 12px left of cursor ({cursor_x}): card_r={card_r:?}"
        );
    }
    assert!(
        (card_r.origin.y.value() - cursor_y).abs() <= 1.0,
        "expected hover card aligned to cursor_y ({cursor_y}): card_r={card_r:?}"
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
                        expected_date: &str,
                        expected_ph: &str,
                        expected_period: [&str; 3],
                        expected_legend: &str| {
        let v = widget_ref(h).view();
        let date_texts = subtree_texts(h, v.date_btn_node());
        assert!(
            date_texts.iter().any(|t| t == expected_date),
            "missing {expected_date} in {date_texts:?}"
        );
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
        "This week",
        "Search events, countries/regions, currencies...",
        ["1Y", "3Y", "All"],
        "Surprise Δ (Left)",
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    check_locale(
        &h,
        "本周",
        "搜索事件、国家或地区、货币...",
        ["1年", "3年", "全部"],
        "偏差 Δ (左轴)",
    );

    let period_btns = widget_ref(&h).view().dock_inspector().period_buttons();
    let period_root = h.window().parent(period_btns[0]).expect("period_seg root");
    let seg_children = h.window().children(period_root);
    let capsule = seg_children[0];
    let selected_btn = period_btns[0];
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
        "This week",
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
    assert!(!widget_ref(&h).is_modal_inspector_open());

    let slot_700 = find_slot_for_event(&h, "ev_modal_reflow");
    let slot_root_700 = widget_ref(&h).view().row_slot_root(slot_700).expect("slot");
    click_slot_child_visual(&mut h, slot_700, slot_root_700);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
    });
    h.pump_until_idle(60);

    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let (chart_700, plot_700) = find_modal_chart_and_plot(&h, modal_panel);
    let plot_w_700 = h.rect_of(plot_700).size.width.value();
    assert!(plot_w_700 > 320.0);
    let (grid_end_700, last_x_700) = chart_grid_end_and_last_disc_x(h.window(), chart_700);
    assert!((grid_end_700 + PLOT_PAD_RIGHT_PX - plot_w_700).abs() <= 1.0);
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
    assert!((grid_end_580 + PLOT_PAD_RIGHT_PX - plot_w_580).abs() <= 1.0);
    assert!(last_x_580 < last_x_700);

    h.resize(740.0, 760.0);
    h.pump_until_idle(60);
    let modal_panel_740 = widget_ref(&h).modal_root_node().expect("modal panel 740");
    let (chart_740, plot_740) = find_modal_chart_and_plot(&h, modal_panel_740);
    let plot_w_740 = h.rect_of(plot_740).size.width.value();
    assert!(plot_w_740 > plot_w_580);
    let (grid_end_740, _) = chart_grid_end_and_last_disc_x(h.window(), chart_740);
    assert!((grid_end_740 + PLOT_PAD_RIGHT_PX - plot_w_740).abs() <= 1.0);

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

struct ControlledDetailSource {
    hub: Arc<InMemoryKytrixHub>,
    pending_rx: Mutex<Option<oneshot::Receiver<Result<EconomicCalendarDetail, KytrixError>>>>,
}

impl ControlledDetailSource {
    fn new(hub: Arc<InMemoryKytrixHub>) -> Self {
        Self {
            hub,
            pending_rx: Mutex::new(None),
        }
    }

    fn arm_pending_detail(&self) -> oneshot::Sender<Result<EconomicCalendarDetail, KytrixError>> {
        let (tx, rx) = oneshot::channel();
        *self.pending_rx.lock().expect("pending_rx lock") = Some(rx);
        tx
    }
}

impl KytrixDataSource for ControlledDetailSource {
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
        let rx_opt = self.pending_rx.lock().expect("pending_rx lock").take();
        if let Some(rx) = rx_opt {
            Box::pin(async move {
                match rx.await {
                    Ok(res) => res,
                    Err(_) => Err(KytrixError::UpstreamUnavailable),
                }
            })
        } else {
            self.hub
                .fetch_economic_calendar_detail(event_id, series_id, history_limit)
        }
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

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.hub.subscribe_wallet_transfers(chain)
    }

    fn resolve_x_handle(
        &self,
        handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        self.hub.resolve_x_handle(handle_or_url)
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.hub.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.hub.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.hub.subscribe_x()
    }
}

fn make_controlled_calendar_harness(
    source: Arc<ControlledDetailSource>,
    clock: Arc<ManualCalendarClock>,
    audio: Arc<AudioHub>,
    config: EconomicCalendarConfig,
    size: (f32, f32),
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<EconomicCalendarWidget>()
        .expect("register economic_calendar");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(EconomicCalendarWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("CalendarControlled"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_1")));
            services.insert::<dyn KytrixDataSource>(source as Arc<dyn KytrixDataSource>);
            services.insert::<dyn CalendarClock>(Arc::clone(&clock) as Arc<dyn CalendarClock>);
            services.insert(audio);
        },
    )
}

#[test]
fn next_up_chronological_pinned_vs_major_plain_text_and_hides_low_only() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_med_soon", today, Some(12 * 3_600 + 120), "Medium Soon")
            .importance(CalendarImportance::Medium)
            .build(),
        EventBuilder::new("ev_high_mid", today, Some(12 * 3_600 + 300), "High Mid")
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_tie_pin", today, Some(12 * 3_600 + 300), "Tie Pin Low")
            .importance(CalendarImportance::Low)
            .build(),
        EventBuilder::new(
            "ev_later_pin",
            today,
            Some(12 * 3_600 + 900),
            "Later Pin Low",
        )
        .importance(CalendarImportance::Low)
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
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let v = widget_ref(&h).view();
    let (prefix, cd, name) = v.next_up_child_nodes();
    assert_eq!(
        h.window().visual_style(prefix).unwrap().background,
        Color::TRANSPARENT
    );
    assert_eq!(h.window().text(prefix), Some("Next major"));
    assert_eq!(h.window().text(cd), Some("00:05:00"));
    assert!(
        h.window()
            .text(name)
            .is_some_and(|s| s.contains("[US] High Mid"))
    );

    let later_slot = find_slot_for_event(&h, "ev_later_pin");
    let later_pin_btn = widget_ref(&h)
        .view()
        .row_slot_pin_btn(later_slot)
        .expect("later pin btn");
    click_slot_child_visual(&mut h, later_slot, later_pin_btn);
    assert_eq!(h.window().text(prefix), Some("Next major"));
    assert!(
        h.window()
            .text(name)
            .is_some_and(|s| s.contains("[US] High Mid"))
    );

    let tie_slot = find_slot_for_event(&h, "ev_tie_pin");
    let tie_pin_btn = widget_ref(&h)
        .view()
        .row_slot_pin_btn(tie_slot)
        .expect("tie pin btn");
    click_slot_child_visual(&mut h, tie_slot, tie_pin_btn);
    assert_eq!(h.window().text(prefix), Some("Next pinned"));
    assert_eq!(h.window().text(cd), Some("00:05:00"));
    assert!(
        h.window()
            .text(name)
            .is_some_and(|s| s.contains("[US] Tie Pin Low"))
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_eq!(h.window().text(prefix), Some("下一关注事项"));
    click_slot_child_visual(&mut h, tie_slot, tie_pin_btn);
    assert_eq!(h.window().text(prefix), Some("下一重要事项"));

    let low_only_hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_med_only", today, Some(12 * 3_600 + 300), "Med Only")
                .importance(CalendarImportance::Medium)
                .build(),
            EventBuilder::new("ev_low_only", today, Some(12 * 3_600 + 600), "Low Only")
                .importance(CalendarImportance::Low)
                .build(),
        ],
        updated_at_ms: now,
    }));
    let mut h2 = make_calendar_harness(
        low_only_hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h2);
    let v2 = widget_ref(&h2).view();
    let strip2 = v2.next_up_strip_node();
    let div2 = v2.next_up_divider_node();
    assert!(
        !h2.dom_nodes()
            .into_iter()
            .any(|n| (n.id == strip2 || n.id == div2) && n.visible)
    );
}

#[test]
fn event_row_hover_motion_on_events_only_and_clean_recycling() {
    let today = default_today();
    let tomorrow = add_days_clamped(today, 1);
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut events = vec![
        EventBuilder::new("ev_past", today, Some(10 * 3_600), "Past CPI")
            .actual(Some(metric("2.5%", Some(2.5), Some("%"))))
            .build(),
    ];
    for i in 0..8usize {
        events.push(
            EventBuilder::new(
                &format!("ev_t_{i}"),
                today,
                Some(12 * 3_600 + 300 + (i as u32) * 300),
                &format!("Today Event {i}"),
            )
            .build(),
        );
    }
    for i in 0..16usize {
        events.push(
            EventBuilder::new(
                &format!("ev_tmr_{i}"),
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
        (1000.0, 440.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let theme = current_theme(&mut h);
    let p = theme.palette;

    let now_slot = (0..widget_ref(&h).view().row_slot_count())
        .find(|&idx| {
            let root = widget_ref(&h).view().row_slot_root(idx).expect("slot");
            subtree_texts(&h, root).iter().any(|t| t == "NOW")
        })
        .expect("now slot");
    let now_root = widget_ref(&h)
        .view()
        .row_slot_root(now_slot)
        .expect("now root");
    assert!(h.window().is_pointer_transparent(now_root));
    assert_eq!(
        h.window().visual_style(now_root).unwrap(),
        VisualStyle::default()
    );

    let ev_slot = find_slot_for_event(&h, "ev_t_0");
    let ev_root = widget_ref(&h)
        .view()
        .row_slot_root(ev_slot)
        .expect("ev root");
    assert!(!h.window().is_pointer_transparent(ev_root));
    assert_eq!(
        h.window().visual_style(ev_root).unwrap().corner_radius,
        CornerRadii::all(theme.radius.base)
    );
    assert_eq!(
        h.window().visual_style(ev_root).unwrap().background,
        Color::TRANSPARENT
    );

    let (ex, ey, ew, eh) = visual_rect_in_slot(&h, ev_slot, ev_root);
    h.hover(ex + ew * 0.5, ey + eh * 0.5);
    h.pump_until_idle(20);
    assert!(h.window().is_hovered(ev_root));
    assert_eq!(h.window().node_motion(ev_root).fill, Some(p.hover_veil));

    let (nx, ny, nw, nh) = visual_rect_in_slot(&h, now_slot, now_root);
    h.hover(nx + nw * 0.5, ny + nh * 0.5);
    h.pump_until_idle(20);
    assert!(!h.window().is_hovered(now_root));
    assert!(h.window().node_motion(now_root).fill.is_none());

    h.click(ex + ew * 0.5, ey + eh * 0.5);
    h.pump_until_idle(40);
    assert_eq!(
        h.window().visual_style(ev_root).unwrap().background,
        p.accent_soft
    );
    h.hover(ex + ew * 0.5, ey + eh * 0.5);
    h.pump_until_idle(20);
    assert_eq!(
        h.window().node_motion(ev_root).fill,
        Some(p.accent_soft_hover)
    );

    wheel_over_first_event_slot(&mut h, 10, 80.0);
    h.pump_until_idle(80);
    let recycled_non_event = (0..widget_ref(&h).view().row_slot_count())
        .find(|&idx| widget_ref(&h).view().row_slot_event_id(idx).is_none())
        .expect("non event slot after scroll");
    let rec_root = widget_ref(&h)
        .view()
        .row_slot_root(recycled_non_event)
        .expect("rec root");
    assert_eq!(
        h.window().visual_style(rec_root).unwrap(),
        VisualStyle::default()
    );
    assert!(!h.window().has_active_animations_for(rec_root));
    assert!(h.window().node_motion(rec_root).fill.is_none());
}

#[test]
fn row_hover_card_wrap_no_overlap_no_blank_gap_and_unified_meta_row() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_short1", today, Some(12 * 3_600 + 300), "US CPI")
            .country("US", Some("USD"))
            .category(CalendarCategory::Inflation)
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new(
            "ev_long",
            today,
            Some(12 * 3_600 + 600),
            "Eurozone Harmonised Index of Consumer Prices Flash Core Estimate Excluding Food Energy Alcohol and Tobacco YoY",
        )
        .country("EU", Some("EUR"))
        .category(CalendarCategory::Unspecified)
        .importance(CalendarImportance::Medium)
        .build(),
        EventBuilder::new("ev_short2", today, Some(12 * 3_600 + 900), "UK GDP")
            .country("GB", Some("GBP"))
            .category(CalendarCategory::Growth)
            .importance(CalendarImportance::Low)
            .build(),
        EventBuilder::new("ev_bottom", today, Some(12 * 3_600 + 1200), "JP Tankan")
            .country("JP", Some("JPY"))
            .category(CalendarCategory::Manufacturing)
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
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1000.0, 320.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let hover_slot = |harness: &mut WidgetHarness, eid: &str| {
        let slot = find_slot_for_event(harness, eid);
        let sr = widget_ref(harness).view().row_slot_root(slot).expect("sr");
        let (x, y, w, height) = visual_rect_in_slot(harness, slot, sr);
        harness.hover(x + w * 0.5, y + height * 0.5);
        harness.pump_until_idle(20);
    };

    hover_slot(&mut h, "ev_short1");
    assert!(widget_ref(&h).view().row_hover_card_root().is_some());
    assert_no_visible_text_overlap(h.window());

    let (card_root, title_node, meta_row, imp_wrap, meta_text, cat_badge, time_local, _) =
        widget_ref(&h).view().row_hover_card_nodes();
    let card_r1 = h.rect_of(card_root);
    let title_r1 = h.rect_of(title_node);
    let meta_r1 = h.rect_of(meta_row);
    let imp_r1 = h.rect_of(imp_wrap);
    let mt_r1 = h.rect_of(meta_text);
    let cat_r1 = h.rect_of(cat_badge);
    let tl_r1 = h.rect_of(time_local);
    assert!(imp_r1.origin.x.value() < mt_r1.origin.x.value());
    assert!(mt_r1.origin.x.value() + mt_r1.size.width.value() <= cat_r1.origin.x.value() + 1.0);
    assert!((mt_r1.origin.y.value() - cat_r1.origin.y.value()).abs() <= 4.0);
    assert!(cat_r1.size.width.value() > 20.0);
    assert!(
        meta_r1.origin.y.value() >= title_r1.origin.y.value() + title_r1.size.height.value() - 1.0
    );
    assert!(tl_r1.origin.y.value() >= meta_r1.origin.y.value() + meta_r1.size.height.value() - 1.0);

    hover_slot(&mut h, "ev_long");
    assert_no_visible_text_overlap(h.window());
    let card_r2 = h.rect_of(card_root);
    let title_r2 = h.rect_of(title_node);
    let meta_r2 = h.rect_of(meta_row);
    let cat_r2 = h.rect_of(cat_badge);
    assert!(title_r2.size.height.value() > title_r1.size.height.value() * 1.5);
    assert!(card_r2.size.height.value() > card_r1.size.height.value() + 12.0);
    assert_eq!(cat_r2.size.width.value(), 0.0);
    let gap_long =
        meta_r2.origin.y.value() - (title_r2.origin.y.value() + title_r2.size.height.value());
    assert!((-1.0..=12.0).contains(&gap_long));

    hover_slot(&mut h, "ev_short2");
    assert_no_visible_text_overlap(h.window());
    let card_r3 = h.rect_of(card_root);
    let title_r3 = h.rect_of(title_node);
    let meta_r3 = h.rect_of(meta_row);
    let cat_r3 = h.rect_of(cat_badge);
    assert!((title_r3.size.height.value() - title_r1.size.height.value()).abs() <= 2.0);
    assert!((card_r3.size.height.value() - card_r1.size.height.value()).abs() <= 4.0);
    assert!(cat_r3.size.width.value() > 20.0);
    let gap_short =
        meta_r3.origin.y.value() - (title_r3.origin.y.value() + title_r3.size.height.value());
    assert!((-1.0..=12.0).contains(&gap_short));

    hover_slot(&mut h, "ev_bottom");
    let card_bot = h.visual_rect_of(card_root);
    assert!(card_bot.origin.y.value() + card_bot.size.height.value() <= 320.0 - 8.0 + 0.5);
}

#[test]
fn hover_card_and_inspector_unified_local_and_utc_ymd_hm() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let events = vec![
        EventBuilder::new("ev_timed", today, Some(22 * 3_600 + 1_800), "US Late Timed")
            .series(Some("ser_timed"))
            .build(),
        EventBuilder::new("ev_allday", today, None, "US Holiday All Day")
            .series(Some("ser_allday"))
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
        (1100.0, 760.0),
        Some("acct_1"),
    );
    h.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    wait_until_loaded(&mut h);

    let timed_slot = find_slot_for_event(&h, "ev_timed");
    let timed_root = widget_ref(&h)
        .view()
        .row_slot_root(timed_slot)
        .expect("slot");
    let (tx, ty, tw, th) = visual_rect_in_slot(&h, timed_slot, timed_root);
    h.hover(tx + tw * 0.5, ty + th * 0.5);
    h.pump_until_idle(20);
    let (_, _, _, _, _, _, hc_local, hc_utc) = widget_ref(&h).view().row_hover_card_nodes();
    assert_eq!(
        h.window().text(hc_local),
        Some("Local 2026-05-14 06:30 UTC+8")
    );
    assert_eq!(h.window().text(hc_utc), Some("UTC 2026-05-13 22:30"));

    h.click(tx + tw * 0.5, ty + th * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Local 2026-05-14 06:30 UTC+8");
    assert_contains_text(h.window(), "UTC 2026-05-13 22:30");

    let all_slot = find_slot_for_event(&h, "ev_allday");
    let all_root = widget_ref(&h).view().row_slot_root(all_slot).expect("slot");
    let (ax, ay, aw, ah) = visual_rect_in_slot(&h, all_slot, all_root);
    h.hover(ax + aw * 0.5, ay + ah * 0.5);
    h.pump_until_idle(20);
    assert_eq!(h.window().text(hc_local), Some("Local 2026-05-13 All day"));
    assert_eq!(h.window().text(hc_utc), Some("UTC 2026-05-13 All day"));

    h.click(ax + aw * 0.5, ay + ah * 0.5);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Local 2026-05-13 All day");
    assert_contains_text(h.window(), "UTC 2026-05-13 All day");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "本地 2026-05-13 全天");
    assert_contains_text(h.window(), "UTC 2026-05-13 全天");
}

#[test]
fn docked_inspector_shrinks_and_closes_never_auto_modal_while_narrow_click_opens_modal() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_dock", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_dock"))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_dock",
        make_detail("ev_dock", Some("ser_dock"), today, 12),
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

    let slot = find_slot_for_event(&h, "ev_dock");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, sr);
    assert!(widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());

    h.resize(790.0, 760.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert_eq!(h.window().open_overlay_count(), 0);

    h.resize(1000.0, 760.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());

    h.resize(760.0, 760.0);
    h.pump_until_idle(40);
    let narrow_slot = find_slot_for_event(&h, "ev_dock");
    let narrow_sr = widget_ref(&h)
        .view()
        .row_slot_root(narrow_slot)
        .expect("narrow slot");
    click_slot_child_visual(&mut h, narrow_slot, narrow_sr);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(widget_ref(&h).is_modal_inspector_open());

    h.resize(1000.0, 760.0);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());
}

#[test]
fn pane_toolbar_default_controls_full_fill_and_two_tier_collapse() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let custom_from = add_days_clamped(today, -30);
    let custom_to = add_days_clamped(today, -24);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev1", today, Some(13 * 3_600), "US CPI").build(),
            EventBuilder::new("ev2", today, Some(14 * 3_600), "EU GDP").build(),
        ],
        updated_at_ms: now,
    }));
    seed_range(
        &hub,
        custom_from,
        custom_to,
        vec![EventBuilder::new("ev_hist", custom_from, Some(13 * 3_600), "April CPI").build()],
        now,
    );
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

    let theme = current_theme(&mut h);
    let v = widget_ref(&h).view();
    assert_eq!(v.toolbar_tier(), ToolbarLayoutTier::FullDate);
    assert!(h.window().children(v.header_slot_node()).is_empty());
    let toolbar_root = v.toolbar_root_node();
    let date_btn = v.date_btn_node();
    let search_root = v.search_input().root();
    let search_txt = v.search_input().text_node();
    let filter_btn = v.filter_btn_node();
    let alert_btn = v.alert_btn_node();

    for btn in [date_btn, filter_btn, alert_btn] {
        assert_eq!(
            h.window().visual_style(btn).unwrap().background,
            theme.palette.control
        );
    }
    assert!(h.rect_of(date_btn).size.width.value() > 40.0);
    assert!(h.rect_of(search_root).size.width.value() > 800.0);
    assert_no_visible_text_overlap(h.window());

    h.click_node(search_txt);
    h.pump_frames(4, 16.6);
    h.type_text("cpi");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );

    let assert_four_visible_non_overlapping = |harness: &WidgetHarness| {
        let tr = harness.rect_of(toolbar_root);
        let dr = harness.rect_of(date_btn);
        let sr = harness.rect_of(search_root);
        let fr = harness.rect_of(filter_btn);
        let ar = harness.rect_of(alert_btn);
        for r in [dr, sr, fr, ar] {
            assert!(r.size.width.value() > 10.0 && r.size.height.value() >= 23.0);
        }
        assert!(dr.origin.x.value() + dr.size.width.value() <= sr.origin.x.value() + 0.5);
        assert!(sr.origin.x.value() + sr.size.width.value() <= fr.origin.x.value() + 0.5);
        assert!(fr.origin.x.value() + fr.size.width.value() <= ar.origin.x.value() + 0.5);
        assert!(
            ar.origin.x.value() + ar.size.width.value()
                <= tr.origin.x.value() + tr.size.width.value() + 1.5
        );
    };

    h.resize(320.0, 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::FullDate
    );
    assert!(h.rect_of(date_btn).size.width.value() > 40.0);
    assert!(h.rect_of(search_root).size.width.value() > 80.0);
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );
    assert_four_visible_non_overlapping(&h);
    assert_no_visible_text_overlap(h.window());

    h.resize(240.0, 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::IconDate
    );
    assert!((h.rect_of(date_btn).size.width.value() - 24.0).abs() <= 0.5);
    assert!((h.rect_of(date_btn).size.height.value() - 24.0).abs() <= 0.5);
    assert_eq!(h.window().tooltip(date_btn), Some("This week"));
    assert_eq!(h.window().a11y_label(date_btn), Some("This week"));
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );
    assert_four_visible_non_overlapping(&h);
    assert_no_visible_text_overlap(h.window());

    h.resize(170.0, 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::IconDate
    );
    assert!((h.rect_of(date_btn).size.width.value() - 24.0).abs() <= 0.5);
    assert!((h.rect_of(filter_btn).size.width.value() - 24.0).abs() <= 0.5);
    assert!((h.rect_of(alert_btn).size.width.value() - 24.0).abs() <= 0.5);
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );
    assert_four_visible_non_overlapping(&h);
    assert_no_visible_text_overlap(h.window());

    h.resize(1080.0, 720.0);
    h.pump_until_idle(40);
    h.click_node(date_btn);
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
    });
    h.pump_until_idle(40);

    h.click_node(search_txt);
    h.pump_frames(4, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::FullDate
    );

    h.resize(320.0, 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::IconDate
    );
    assert!((h.rect_of(date_btn).size.width.value() - 24.0).abs() <= 0.5);
    assert!((h.rect_of(date_btn).size.height.value() - 24.0).abs() <= 0.5);
    assert_eq!(
        h.window().tooltip(date_btn),
        Some("2026-04-13 To 2026-04-19")
    );
    assert_eq!(
        h.window().a11y_label(date_btn),
        Some("2026-04-13 To 2026-04-19")
    );
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );
    assert_four_visible_non_overlapping(&h);
    assert_no_visible_text_overlap(h.window());
}

#[test]
fn toolbar_full_width_above_next_up_and_docked_inspector_with_splitter_alignment() {
    struct SplitCalendarSource {
        hub: Arc<InMemoryKytrixHub>,
        snapshots: Mutex<std::collections::VecDeque<EconomicCalendarSnapshot>>,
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

    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events_with_up = vec![
        EventBuilder::new("ev_up", today, Some(12 * 3_600 + 600), "US Core CPI")
            .importance(CalendarImportance::High)
            .series(Some("ser_up"))
            .build(),
        EventBuilder::new("ev_low", today, Some(12 * 3_600 + 900), "Minor Speech")
            .importance(CalendarImportance::Low)
            .series(Some("ser_low"))
            .build(),
    ];
    let events_without_up = vec![
        EventBuilder::new("ev_up", today, Some(12 * 3_600 + 600), "US Core CPI")
            .importance(CalendarImportance::High)
            .series(Some("ser_up"))
            .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
            .build(),
        EventBuilder::new("ev_low", today, Some(12 * 3_600 + 900), "Minor Speech")
            .importance(CalendarImportance::Low)
            .series(Some("ser_low"))
            .build(),
    ];
    let snap_with_up = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events_with_up,
        updated_at_ms: now,
    };
    let snap_without_up = EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: events_without_up,
        updated_at_ms: ts(now.as_i64() + 1_000),
    };
    let hub = setup_hub(Some(snap_with_up.clone()));
    seed_detail(
        &hub,
        "ser_up",
        make_detail("ev_up", Some("ser_up"), today, 10),
    );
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

    let v = widget_ref(&h).view();
    let body_root = v.body_root();
    let toolbar_root = v.toolbar_root_node();
    let next_up = v.next_up_strip_node();
    let body_r = h.rect_of(body_root);
    let tb_r = h.rect_of(toolbar_root);
    let nu_r = h.rect_of(next_up);
    assert!((tb_r.origin.y.value() - body_r.origin.y.value()).abs() <= 0.5);
    assert!((tb_r.size.height.value() - 33.0).abs() <= 0.5);
    assert!((nu_r.size.height.value() - 24.0).abs() <= 0.5);
    assert!((nu_r.origin.y.value() - (tb_r.origin.y.value() + 33.0)).abs() <= 0.5);

    let slot = find_slot_for_event(&h, "ev_up");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
    h.pump_until_idle(40);
    let body_dock_r = h.rect_of(body_root);
    let tb_dock_r = h.rect_of(toolbar_root);
    assert!((tb_dock_r.size.width.value() - body_dock_r.size.width.value()).abs() <= 0.5);
    assert!((tb_dock_r.origin.y.value() - body_dock_r.origin.y.value()).abs() <= 0.5);

    push_live_snapshot(&hub, snap_without_up.clone());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .rect_of(widget_ref(harness).view().next_up_strip_node())
            .size
            .height
            .value()
            == 0.0
    });
    h.pump_until_idle(160);

    let nu_hidden_r = h.rect_of(next_up);
    let body_no_nu_r = h.rect_of(body_root);
    let tb_no_nu_r = h.rect_of(toolbar_root);
    assert_eq!(nu_hidden_r.size.height.value(), 0.0);
    assert!((tb_no_nu_r.origin.y.value() - body_no_nu_r.origin.y.value()).abs() <= 0.5);
    assert!((tb_no_nu_r.size.height.value() - 33.0).abs() <= 0.5);
    assert!((tb_no_nu_r.size.width.value() - body_no_nu_r.size.width.value()).abs() <= 0.5);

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
            name: SmolStr::new_static("SplitToolbarParity"),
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
    let split_hub = setup_hub(Some(snap_with_up.clone()));
    let split_src = Arc::new(SplitCalendarSource {
        hub: split_hub,
        snapshots: Mutex::new(std::collections::VecDeque::from([
            snap_with_up,
            snap_without_up,
        ])),
    });
    let clock_split = Arc::clone(&clock);
    let sound_split = Arc::clone(&sound);
    let mut hs = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1080.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_1")));
            services.insert::<dyn KytrixDataSource>(split_src as Arc<dyn KytrixDataSource>);
            services.insert::<dyn CalendarClock>(clock_split as Arc<dyn CalendarClock>);
            services.insert(sound_split);
        },
    );
    hs.pump_until(Duration::from_secs(3), |harness| {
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
    hs.pump_until_idle(60);

    let left_w = hs
        .manager
        .stage()
        .pane_widget_ref::<EconomicCalendarWidget>(&left_id)
        .expect("left");
    let right_w = hs
        .manager
        .stage()
        .pane_widget_ref::<EconomicCalendarWidget>(&right_id)
        .expect("right");
    assert!(
        hs.rect_of(left_w.view().next_up_strip_node())
            .size
            .height
            .value()
            > 20.0
    );
    assert_eq!(
        hs.rect_of(right_w.view().next_up_strip_node())
            .size
            .height
            .value(),
        0.0
    );
    assert!(
        hs.window()
            .children(left_w.view().header_slot_node())
            .is_empty()
    );
    assert!(
        hs.window()
            .children(right_w.view().header_slot_node())
            .is_empty()
    );

    let left_chrome = hs
        .manager
        .stage()
        .pane_chrome_nodes(&left_id)
        .expect("left chrome");
    let right_chrome = hs
        .manager
        .stage()
        .pane_chrome_nodes(&right_id)
        .expect("right chrome");
    let l_hdr_r = hs.rect_of(left_chrome.header_row);
    let r_hdr_r = hs.rect_of(right_chrome.header_row);
    assert!((l_hdr_r.origin.y.value() - r_hdr_r.origin.y.value()).abs() <= 0.5);
    assert!((l_hdr_r.size.height.value() - 33.0).abs() <= 0.5);
    assert!((r_hdr_r.size.height.value() - 33.0).abs() <= 0.5);

    let l_tb_r = hs.rect_of(left_w.view().toolbar_root_node());
    let r_tb_r = hs.rect_of(right_w.view().toolbar_root_node());
    assert!((l_tb_r.origin.y.value() - r_tb_r.origin.y.value()).abs() <= 0.5);
    assert!((l_tb_r.size.height.value() - 33.0).abs() <= 0.5);
    assert!((r_tb_r.size.height.value() - 33.0).abs() <= 0.5);
}

#[test]
fn toolbar_keyboard_isolation_and_popover_anchoring() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let custom_from = add_days_clamped(today, -30);
    let custom_to = add_days_clamped(today, -24);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev1", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser1"))
                .build(),
            EventBuilder::new("ev2", today, Some(14 * 3_600), "US NFP")
                .series(Some("ser2"))
                .build(),
            EventBuilder::new("ev3", today, Some(15 * 3_600), "EU GDP")
                .series(Some("ser3"))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(&hub, "ser1", make_detail("ev1", Some("ser1"), today, 8));
    seed_range(
        &hub,
        custom_from,
        custom_to,
        vec![EventBuilder::new("ev_hist", custom_from, Some(13 * 3_600), "April CPI").build()],
        now,
    );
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

    let slot1 = find_slot_for_event(&h, "ev1");
    let sr1 = widget_ref(&h).view().row_slot_root(slot1).expect("slot1");
    click_slot_child_visual(&mut h, slot1, sr1);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev1"));

    let search_txt = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_txt);
    h.pump_frames(4, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));

    for key in [
        KeyCode::ArrowDown,
        KeyCode::ArrowUp,
        KeyCode::Enter,
        KeyCode::Escape,
    ] {
        h.key_tap(key, Modifiers::empty());
        h.pump_frames(4, 16.6);
        assert_eq!(widget_ref(&h).selected_event_id(), Some("ev1"));
        assert!(widget_ref(&h).docked_inspector_open());
    }

    h.type_text("cpi");
    h.pump_frames(6, 16.6);
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );
    assert_eq!(widget_ref(&h).engine().matched_events, 1);
    for _ in 0..3 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).view().search_input().value(h.window()), "");

    let date_btn = widget_ref(&h).view().date_btn_node();
    h.click_node(date_btn);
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
    });
    h.pump_until_idle(40);

    h.click_node(date_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().is_date_popover_open());
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::FullDate
    );

    h.resize(320.0, 720.0);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).view().date_btn_node(), date_btn);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::IconDate
    );
    assert!(widget_ref(&h).view().is_date_popover_open());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().is_date_popover_open());
    assert!(widget_ref(&h).active_popup_root().is_none());

    for width in [1080.0_f32, 320.0] {
        h.resize(width, 720.0);
        h.pump_until_idle(40);

        let filter_btn = widget_ref(&h).view().filter_btn_node();
        h.click_node(filter_btn);
        h.pump_until_idle(40);
        let f_pop = widget_ref(&h).active_popup_root().expect("filter pop");
        let f_trig_r = h.rect_of(filter_btn);
        let f_pop_r = h.rect_of(f_pop);
        assert!(
            f_pop_r.origin.y.value() >= f_trig_r.origin.y.value() + f_trig_r.size.height.value()
        );
        assert!(f_pop_r.origin.x.value() >= 0.0);
        assert!(f_pop_r.origin.y.value() + f_pop_r.size.height.value() <= 720.0);
        if width >= 400.0 {
            assert!(f_pop_r.origin.x.value() + f_pop_r.size.width.value() <= width);
        }
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);

        let alert_btn = widget_ref(&h).view().alert_btn_node();
        h.click_node(alert_btn);
        h.pump_until_idle(40);
        let a_pop = widget_ref(&h).active_popup_root().expect("alert pop");
        let a_trig_r = h.rect_of(alert_btn);
        let a_pop_r = h.rect_of(a_pop);
        assert!(
            a_pop_r.origin.y.value() >= a_trig_r.origin.y.value() + a_trig_r.size.height.value()
        );
        assert!(a_pop_r.origin.x.value() >= 0.0);
        if width >= 400.0 {
            assert!(a_pop_r.origin.x.value() + a_pop_r.size.width.value() <= width);
        }
        assert!(a_pop_r.origin.y.value() + a_pop_r.size.height.value() <= 720.0);
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
    }
}

#[test]
fn date_popover_next_month_and_localized_to_range_label() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let next_m_from = add_days_clamped(today, 19);
    let next_m_to = add_days_clamped(today, 48);
    let custom_from = add_days_clamped(today, -30);
    let custom_to = add_days_clamped(today, -24);

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![EventBuilder::new("ev1", today, Some(13 * 3_600), "US CPI").build()],
        updated_at_ms: now,
    }));
    seed_range(
        &hub,
        next_m_from,
        next_m_to,
        vec![EventBuilder::new("ev_nm", next_m_from, Some(13 * 3_600), "June CPI").build()],
        now,
    );
    seed_range(
        &hub,
        custom_from,
        custom_to,
        vec![EventBuilder::new("ev_hist", custom_from, Some(13 * 3_600), "April CPI").build()],
        now,
    );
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

    h.click_node(widget_ref(&h).view().date_btn_node());
    h.pump_until_idle(40);
    let pop = widget_ref(&h).active_popup_root().expect("date pop");
    let texts = subtree_texts(&h, pop);
    for expected in [
        "Yesterday",
        "Today",
        "Tomorrow",
        "This week",
        "Next week",
        "Next month",
    ] {
        assert!(texts.iter().any(|t| t == expected), "missing {expected}");
    }
    assert!(!texts.iter().any(|t| t == "<" || t == ">"));

    click_text_in_subtree(&mut h, pop, "Next month");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).config_ref().date_preset == DateRangePreset::NextMonth
    });
    assert_eq!(widget_ref(&h).active_from(), next_m_from);
    assert_eq!(widget_ref(&h).active_to(), next_m_to);
    assert_eq!(
        subtree_texts(&h, widget_ref(&h).view().date_btn_node()),
        vec!["Next month".to_string()]
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_eq!(
        subtree_texts(&h, widget_ref(&h).view().date_btn_node()),
        vec!["下月".to_string()]
    );
    h.set_language(Locale::En);
    h.pump_until_idle(40);

    h.click_node(widget_ref(&h).view().date_btn_node());
    h.pump_until_idle(40);
    let pop2 = widget_ref(&h).active_popup_root().expect("date pop2");
    let inputs: Vec<NodeId> = h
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
        win.set_editor_text_undoable(inputs[0], "2026-04-13", true);
        win.set_editor_text_undoable(inputs[1], "2026-04-19", true);
    }
    h.pump_until_idle(20);
    click_text_in_subtree(&mut h, pop2, "Apply");
    h.pump_until_idle(40);

    let en_lbl = subtree_texts(&h, widget_ref(&h).view().date_btn_node()).join(" ");
    assert_eq!(en_lbl, "2026-04-13 To 2026-04-19");
    assert!(!en_lbl.contains(".."));

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    let zh_lbl = subtree_texts(&h, widget_ref(&h).view().date_btn_node()).join(" ");
    assert_eq!(zh_lbl, "2026-04-13 至 2026-04-19");
}

#[test]
fn chart_hover_glow_zero_clipping_at_top_and_side_extrema() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_glow", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_glow"))
                .actual(Some(metric("5.0%", Some(5.0), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    let mut detail = make_detail("ev_glow", Some("ser_glow"), today, 10);
    detail.history[0].actual = Some(metric("9.90%", Some(9.9), Some("%")));
    detail.history[9].actual = Some(metric("9.90%", Some(9.9), Some("%")));
    seed_detail(&hub, "ser_glow", detail);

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

    let slot = find_slot_for_event(&h, "ev_glow");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(40);

    let (plot_box_node, base_chart_node, crosshair_chart_node, points_len, last_pt_x) = {
        let insp = widget_ref(&h).view().dock_inspector();
        let len = insp.chart_points_len();
        (
            insp.plot_box_node(),
            insp.base_chart_node(),
            insp.crosshair_chart_node(),
            len,
            insp.chart_point_x(len - 1).expect("last pt x"),
        )
    };
    let plot_r = h.rect_of(plot_box_node);
    let plot_w = plot_r.size.width.value();
    let (grid_end_x, last_disc_x) = chart_grid_end_and_last_disc_x(h.window(), base_chart_node);
    assert!((grid_end_x - (plot_w - PLOT_PAD_RIGHT_PX)).abs() <= 1.0);
    assert!((last_disc_x - last_pt_x).abs() <= 1.0);
    assert!(points_len == 10);

    for target_x in [
        plot_r.origin.x.value() + PLOT_PAD_LEFT_PX + 1.0,
        plot_r.origin.x.value() + last_pt_x,
    ] {
        h.hover(target_x, plot_r.origin.y.value() + PLOT_PAD_TOP_PX);
        h.pump_until_idle(20);
        let content = h
            .window()
            .chart_content(crosshair_chart_node)
            .expect("crosshair content");
        let glow = content
            .layers
            .iter()
            .find_map(|l| match l {
                ChartLayer::ActiveGlow(g) => Some(g),
                _ => None,
            })
            .expect("active glow layer");
        assert_eq!(glow.inner_sigma, HOVER_GLOW_INNER_SIGMA);
        assert_eq!(glow.outer_sigma, HOVER_GLOW_OUTER_SIGMA);
        let ActiveBarGlowShape::SegmentTip {
            tip, tip_radius, ..
        } = glow.shape
        else {
            panic!("expected SegmentTip glow shape");
        };
        assert_eq!(tip_radius, HOVER_TIP_RADIUS_PX);
        assert!(tip.x.0 >= PLOT_PAD_LEFT_PX - 0.5);
        assert!(tip.x.0 <= plot_w - PLOT_PAD_RIGHT_PX + 0.5);
        assert!(tip.y.0 >= PLOT_PAD_TOP_PX - 0.5);
    }
}

#[test]
fn alert_popover_setting_row_layout_select_alignment_and_locale() {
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
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&sound),
        EconomicCalendarConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    h.click_node(widget_ref(&h).view().alert_btn_node());
    h.pump_until_idle(40);
    let pop_en = widget_ref(&h).active_popup_root().expect("alert pop en");
    assert!((h.rect_of(pop_en).size.width.value() - 360.0).abs() <= 0.5);
    assert!(!has_separator_box(&h, pop_en));

    let en_texts = subtree_texts(&h, pop_en);
    assert_eq!(en_texts[0], "Alerts");
    assert!(!en_texts.iter().any(|t| t == "Methods"));
    assert!(!h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, pop_en)
            && matches!(
                n.a11y_role,
                Some(accesskit::Role::RadioGroup | accesskit::Role::RadioButton)
            )
    }));

    let lbl_sound_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop_en, "Sound alerts"));
    let lbl_toast_r = h.rect_of(find_exact_text_node_in_subtree(
        &h,
        pop_en,
        "Toast notifications",
    ));
    let lbl_rel_r = h.rect_of(find_exact_text_node_in_subtree(
        &h,
        pop_en,
        "Alert on release",
    ));
    let lbl_scope_r = h.rect_of(find_exact_text_node_in_subtree(&h, pop_en, "Alert scope"));
    let lbl_lead_r = h.rect_of(find_exact_text_node_in_subtree(
        &h,
        pop_en,
        "Pre-release lead time",
    ));
    for pair in [lbl_sound_r, lbl_toast_r, lbl_rel_r, lbl_scope_r, lbl_lead_r].windows(2) {
        assert!(pair[0].origin.y.value() + pair[0].size.height.value() < pair[1].origin.y.value());
    }

    let switches = widget_ref(&h)
        .view()
        .alert_switches()
        .expect("alert switches");
    for (sw, lbl_r) in switches
        .into_iter()
        .zip([lbl_sound_r, lbl_toast_r, lbl_rel_r])
    {
        let sr = h.rect_of(sw);
        assert!(sr.origin.x.value() >= lbl_r.origin.x.value() + lbl_r.size.width.value());
        assert!((sr.size.width.value() - 28.0).abs() <= 0.5);
        assert!((sr.size.height.value() - 16.0).abs() <= 0.5);
    }

    let scope_sel = widget_ref(&h)
        .view()
        .alert_scope_select()
        .expect("alert scope select");
    let lead_sel = widget_ref(&h)
        .view()
        .alert_lead_select()
        .expect("alert lead select");
    let r_scope = h.rect_of(scope_sel.root());
    let r_lead = h.rect_of(lead_sel.root());
    for r in [r_scope, r_lead] {
        assert!((r.size.width.value() - 176.0).abs() <= 0.5);
        assert!((r.size.height.value() - 24.0).abs() <= 0.5);
    }
    assert!(
        ((r_scope.origin.x.value() + r_scope.size.width.value())
            - (r_lead.origin.x.value() + r_lead.size.width.value()))
        .abs()
            <= 0.5
    );

    h.click_node(scope_sel.root());
    h.pump_until_idle(40);
    let scope_lb = open_listbox_popup(&h);
    assert!(h.rect_of(scope_lb).size.width.value() >= 216.0 - 0.5);
    click_exact_text_in_subtree(&mut h, scope_lb, "Pinned only");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        AlertScope::PinnedOnly
    );

    h.click_node(scope_sel.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "All matching filters");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        AlertScope::AllMatched
    );

    h.click_node(scope_sel.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "High importance & pinned");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        AlertScope::HighAndPinned
    );

    h.click_node(lead_sel.root());
    h.pump_until_idle(40);
    click_listbox_option(&mut h, "15 min");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().alerts.lead_time,
        PreReleaseLeadTime::Min15
    );

    let saved_cfg = widget_ref(&h).config_ref().clone();
    let encoded = VersionedWidgetConfig::encode(&saved_cfg).expect("encode");
    let decoded: EconomicCalendarConfig = encoded.decode().expect("decode");
    assert_eq!(decoded.alerts.scope, AlertScope::HighAndPinned);
    assert_eq!(decoded.alerts.lead_time, PreReleaseLeadTime::Min15);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);

    h.click_node(widget_ref(&h).view().alert_btn_node());
    h.pump_until_idle(40);
    let pop_zh = widget_ref(&h).active_popup_root().expect("alert pop zh");
    let zh_texts = subtree_texts(&h, pop_zh);
    assert_eq!(zh_texts[0], "提醒");
    assert!(
        !zh_texts
            .iter()
            .any(|t| t == "方式" || t.contains("提醒设置"))
    );
    for expected in [
        "提醒",
        "声音提醒",
        "弹窗通知",
        "公布瞬间提醒",
        "提醒范围",
        "提前预警",
        "高重要度与已关注",
    ] {
        assert!(
            zh_texts.iter().any(|t| t == expected),
            "missing zh alert text {expected:?} in {zh_texts:?}"
        );
    }

    let mut h2 = make_calendar_harness(hub, clock, sound, decoded, (1080.0, 720.0), Some("acct_1"));
    wait_until_loaded(&mut h2);
    assert_eq!(
        widget_ref(&h2).config_ref().alerts.lead_time,
        PreReleaseLeadTime::Min15
    );
    assert_eq!(
        widget_ref(&h2).config_ref().alerts.scope,
        AlertScope::HighAndPinned
    );
}

#[test]
fn inspector_hides_chart_and_table_on_empty_history_with_lightweight_loading_error_status() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_load", today, Some(13 * 3_600), "US Loading Event")
                .series(Some("ser_load"))
                .build(),
            EventBuilder::new("ev_err", today, Some(13 * 3_600 + 60), "US Error Event")
                .series(Some("ser_err"))
                .build(),
            EventBuilder::new("ev_empty", today, Some(13 * 3_600 + 120), "US Empty Event")
                .series(Some("ser_empty"))
                .build(),
            EventBuilder::new("ev_full", today, Some(13 * 3_600 + 180), "US Full Event")
                .series(Some("ser_full"))
                .build(),
        ],
        updated_at_ms: now,
    }));
    hub.state.write().calendar_details.insert(
        SmolStr::new_static("ser_err"),
        Err(KytrixError::UpstreamUnavailable),
    );
    seed_detail(
        &hub,
        "ser_empty",
        make_detail("ev_empty", Some("ser_empty"), today, 0),
    );
    seed_detail(
        &hub,
        "ser_full",
        make_detail("ev_full", Some("ser_full"), today, 12),
    );

    let controlled = Arc::new(ControlledDetailSource::new(Arc::clone(&hub)));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_controlled_calendar_harness(
        Arc::clone(&controlled),
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 820.0),
    );
    wait_until_loaded(&mut h);

    let check_mode =
        |harness: &WidgetHarness, chart_vis: bool, past_vis: bool, status_text: Option<&str>| {
            let insp = if widget_ref(harness).is_modal_inspector_open() {
                panic!("expected docked inspector in docked mode");
            } else {
                widget_ref(harness).view().dock_inspector()
            };
            let chart_r = harness.rect_of(insp.chart_card_node());
            let past_r = harness.rect_of(insp.past_card_node());
            let status_r = harness.rect_of(insp.detail_status_node());
            assert_eq!(chart_r.size.height.value() > 1.0, chart_vis);
            assert_eq!(past_r.size.height.value() > 1.0, past_vis);
            match status_text {
                Some(expected) => {
                    assert!(status_r.size.height.value() > 1.0);
                    assert_eq!(
                        harness.window().text(insp.detail_status_node()),
                        Some(expected)
                    );
                }
                None => {
                    assert_eq!(status_r.size.height.value(), 0.0);
                }
            }
        };

    let tx_load = controlled.arm_pending_detail();
    let load_slot = find_slot_for_event(&h, "ev_load");
    let load_sr = widget_ref(&h).view().row_slot_root(load_slot).expect("sr");
    click_slot_child_visual(&mut h, load_slot, load_sr);
    check_mode(&h, false, false, Some("Loading details..."));

    let _ = tx_load.send(Ok(make_detail("ev_load", Some("ser_load"), today, 0)));
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).detail_cache_len() == 1
    });
    h.pump_until_idle(20);
    check_mode(&h, false, false, None);

    let err_slot = find_slot_for_event(&h, "ev_err");
    let err_sr = widget_ref(&h).view().row_slot_root(err_slot).expect("sr");
    click_slot_child_visual(&mut h, err_slot, err_sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t == "Event details temporarily unavailable")
    });
    check_mode(
        &h,
        false,
        false,
        Some("Event details temporarily unavailable"),
    );

    let empty_slot = find_slot_for_event(&h, "ev_empty");
    let empty_sr = widget_ref(&h).view().row_slot_root(empty_slot).expect("sr");
    click_slot_child_visual(&mut h, empty_slot, empty_sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).detail_cache_len() == 2
    });
    h.pump_until_idle(20);
    check_mode(&h, false, false, None);

    let full_slot = find_slot_for_event(&h, "ev_full");
    let full_sr = widget_ref(&h).view().row_slot_root(full_slot).expect("sr");
    click_slot_child_visual(&mut h, full_slot, full_sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .view()
            .dock_inspector()
            .chart_points_len()
            > 0
    });
    check_mode(&h, true, true, None);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.resize(680.0, 820.0);
    h.pump_until_idle(40);

    let modal_slot = find_slot_for_event(&h, "ev_empty");
    let modal_sr = widget_ref(&h).view().row_slot_root(modal_slot).expect("sr");
    click_slot_child_visual(&mut h, modal_slot, modal_sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
    });
    h.pump_until_idle(20);
    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let modal_has_chart = h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, modal_panel)
            && (n.kind == "Chart"
                || n.text
                    .as_deref()
                    .is_some_and(|t| t == "Past releases" || t == "Loading details..."))
    });
    assert!(!modal_has_chart);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let modal_err_slot = find_slot_for_event(&h, "ev_err");
    let modal_err_sr = widget_ref(&h)
        .view()
        .row_slot_root(modal_err_slot)
        .expect("sr");
    click_slot_child_visual(&mut h, modal_err_slot, modal_err_sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
            && harness
                .visible_texts()
                .iter()
                .any(|t| t == "Event details temporarily unavailable")
    });
    let modal_err_panel = widget_ref(&h).modal_root_node().expect("modal err panel");
    assert!(!h.dom_nodes().into_iter().any(|n| {
        n.visible && is_descendant(h.window(), n.id, modal_err_panel) && n.kind == "Chart"
    }));
}

#[test]
fn inspector_chart_hover_card_follows_cursor_xy_right_flip_modal_and_scroll_clears() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_follow", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_follow"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_follow",
        make_detail("ev_follow", Some("ser_follow"), today, 24),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 620.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_follow");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    click_slot_child_visual(&mut h, slot, sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(60);

    let (plot_box, crosshair_node, pt0_x, pt_last_x) = {
        let insp = widget_ref(&h).view().dock_inspector();
        let len = insp.chart_points_len();
        (
            insp.plot_box_node(),
            insp.crosshair_chart_node(),
            insp.chart_point_x(0).expect("pt0"),
            insp.chart_point_x(len - 1).expect("pt_last"),
        )
    };
    let plot_r = h.rect_of(plot_box);
    let x1 = plot_r.origin.x.value() + pt0_x;
    let y1 = plot_r.origin.y.value() + 36.0;
    h.hover(x1, y1);
    h.pump_until_idle(20);

    let card_root = widget_ref(&h)
        .view()
        .dock_inspector()
        .chart_hover_card_root()
        .expect("chart hover card visible");
    let r1 = h.visual_rect_of(card_root);
    assert!((r1.origin.y.value() - y1).abs() <= 1.0);
    if x1 + 12.0 + r1.size.width.value() <= 1100.0 - 8.0 {
        assert!((r1.origin.x.value() - (x1 + 12.0)).abs() <= 1.0);
    } else {
        assert!((r1.origin.x.value() + r1.size.width.value() - (x1 - 12.0)).abs() <= 1.0);
    }

    let crosshair_1 = h
        .window()
        .chart_content(crosshair_node)
        .expect("crosshair 1");
    assert!(
        crosshair_1
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::ActiveGlow(_)))
    );

    let x2 = x1 + 1.5;
    let y2 = y1 + 42.0;
    h.hover(x2, y2);
    h.pump_until_idle(20);
    let r2 = h.visual_rect_of(card_root);
    assert!(
        (r2.origin.y.value() - y2).abs() <= 1.0,
        "expected card Y to follow cursor ({y2}), got {:?}",
        r2
    );
    assert!(
        (r2.origin.x.value() - r1.origin.x.value() - 1.5).abs() <= 1.0,
        "expected card X to follow cursor delta +1.5: r1={r1:?} r2={r2:?}"
    );

    h.hover(x2 + 0.3, y2 + 0.3);
    let dead_out = h.pump_frame(16.6);
    assert!(dead_out.idle && !dead_out.did_layout && !dead_out.did_paint);
    let r_dead = h.visual_rect_of(card_root);
    assert_eq!(r_dead, r2);

    h.hover(plot_r.origin.x.value() + pt_last_x, y2);
    h.pump_until_idle(20);
    let r_right = h.visual_rect_of(card_root);
    assert!(
        r_right.origin.x.value() + r_right.size.width.value()
            <= (plot_r.origin.x.value() + pt_last_x - 12.0) + 1.0
    );
    assert!(r_right.origin.x.value() + r_right.size.width.value() <= 1100.0 - 8.0 + 0.5);

    h.wheel_px(x2, y2, 0.0, 80.0, Modifiers::empty());
    let _ = h.pump_frame(16.6);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_none(),
        "D4: scroll must hide chart hover card in the same frame"
    );
    h.pump_until_idle(80);
    let cleared_crosshair = h
        .window()
        .chart_content(crosshair_node)
        .expect("cleared crosshair");
    assert!(cleared_crosshair.layers.is_empty());

    let scrolled_plot_r = h.window().node_screen_rect(plot_box);
    h.hover(
        scrolled_plot_r.origin.x.value() + pt0_x,
        scrolled_plot_r.origin.y.value() + 36.0,
    );
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_none()
    );
    assert_eq!(
        h.window().node_motion(card_root).opacity.unwrap_or(1.0),
        0.0
    );

    let slot2 = find_slot_for_event(&h, "ev_follow");
    let sr2 = widget_ref(&h).view().row_slot_root(slot2).expect("slot2");
    click_slot_child_visual(&mut h, slot2, sr2);
    h.pump_until_idle(40);
    let plot_r2 = h.rect_of(plot_box);
    h.hover(
        plot_r2.origin.x.value() + pt0_x,
        plot_r2.origin.y.value() + 36.0,
    );
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );
    h.resize(780.0, 620.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_none()
    );

    h.resize(640.0, 560.0);
    h.pump_until_idle(40);
    let modal_slot = find_slot_for_event(&h, "ev_follow");
    let modal_sr = widget_ref(&h)
        .view()
        .row_slot_root(modal_slot)
        .expect("modal slot");
    click_slot_child_visual(&mut h, modal_slot, modal_sr);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
    });
    h.pump_until_idle(40);

    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let modal_plot = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.kind == "Chart" && is_descendant(h.window(), n.id, modal_panel))
        .and_then(|n| h.window().parent(n.id))
        .expect("modal plot_box");
    let modal_crosshair = h.window().children(modal_plot)[1];
    let mpr = h.window().node_screen_rect(modal_plot);
    let mx1 = mpr.origin.x.value() + widget_economic_calendar::chart::PLOT_PAD_LEFT_PX + 2.0;
    let my1 = mpr.origin.y.value() + 30.0;
    h.hover(mx1, my1);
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
    let mr1 = h.visual_rect_of(modal_card);
    assert!((mr1.origin.x.value() - (mx1 + 12.0)).abs() <= 1.0);
    assert!((mr1.origin.y.value() - my1).abs() <= 1.0);

    let my2 = my1 + 36.0;
    h.hover(mx1 + 2.0, my2);
    h.pump_until_idle(20);
    let mr2 = h.visual_rect_of(modal_card);
    assert!((mr2.origin.x.value() - (mx1 + 14.0)).abs() <= 1.0);
    assert!((mr2.origin.y.value() - my2).abs() <= 1.0);

    let mx_right = mpr.origin.x.value() + mpr.size.width.value()
        - widget_economic_calendar::chart::PLOT_PAD_RIGHT_PX
        - 2.0;
    h.hover(mx_right, my2);
    h.pump_until_idle(20);
    let mr_flip = h.visual_rect_of(modal_card);
    assert!(mr_flip.origin.x.value() + mr_flip.size.width.value() <= mx_right - 12.0 + 1.0);
    assert!(mr_flip.origin.x.value() + mr_flip.size.width.value() <= 640.0 - 8.0 + 0.5);

    h.wheel_px(mx1, my2, 0.0, 60.0, Modifiers::empty());
    let _ = h.pump_frame(16.6);
    assert_eq!(
        h.window().node_motion(modal_card).opacity.unwrap_or(1.0),
        0.0
    );
    assert!(
        h.window()
            .chart_content(modal_crosshair)
            .expect("modal crosshair")
            .layers
            .is_empty()
    );
    h.pump_until_idle(80);
}

#[test]
fn row_hover_card_follows_cursor_xy_within_same_row_with_12px_offset() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_row_follow", today, Some(13 * 3_600), "US Core CPI")
                .country("US", Some("USD"))
                .category(CalendarCategory::Inflation)
                .importance(CalendarImportance::High)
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
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_row_follow");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    let (rx, ry, rw, rh) = visual_rect_in_slot(&h, slot, sr);
    let x1 = rx + rw * 0.25;
    let y1 = ry + rh * 0.35;
    h.hover(x1, y1);
    h.pump_until_idle(20);

    let card_root = widget_ref(&h)
        .view()
        .row_hover_card_root()
        .expect("row hover card visible");
    let r1 = h.visual_rect_of(card_root);
    assert!((r1.origin.x.value() - (x1 + 12.0)).abs() <= 1.0);
    assert!((r1.origin.y.value() - y1).abs() <= 1.0);

    let x2 = x1 + 48.0;
    let y2 = y1 + 5.0;
    h.hover(x2, y2);
    h.pump_until_idle(20);
    let r2 = h.visual_rect_of(card_root);
    assert!((r2.origin.x.value() - (x2 + 12.0)).abs() <= 1.0);
    assert!((r2.origin.y.value() - y2).abs() <= 1.0);

    h.hover(x2 + 0.3, y2 + 0.3);
    let dead_out = h.pump_frame(16.6);
    assert!(dead_out.idle && !dead_out.did_layout && !dead_out.did_paint);
    assert_eq!(h.visual_rect_of(card_root), r2);
}
