use std::{sync::Arc, time::Duration};

use i18n::locale::Locale;
use kytrix_model::domains::{
    CalendarDate, CalendarHistoryPoint, CalendarImportance, CalendarMetricValue, CalendarPolarity,
    EconomicCalendarSnapshot,
};
use smol_str::SmolStr;
use ui::{
    controls::overlay::{ModalPreset, ModalShell},
    event::{InputKind, Modifiers},
    kit::context::UiContext,
    math::{LogicalPoint, px},
    theme::Theme,
    tree::NodeId,
};
use widget::headless::harness::WidgetHarness;
use widget_economic_calendar::{
    chart::CachedChartGeometry,
    clock::{ManualCalendarClock, add_days_clamped},
    config::{EconomicCalendarConfig, HistoryPeriod},
};

use crate::fixtures::{
    EventBuilder, default_now_ms, default_today, make_4k_events, make_calendar_harness,
    make_detail, make_test_audio_hub, metric, seed_detail, setup_hub, wait_until_loaded,
    week_bounds, widget_ref,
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

fn find_slot_for_event(h: &WidgetHarness, event_id: &str) -> usize {
    let w = widget_ref(h);
    (0..w.view().row_slot_count())
        .find(|&idx| w.view().row_slot_event_id(idx) == Some(event_id))
        .unwrap_or_else(|| panic!("event {event_id} not bound to slot"))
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

#[test]
fn probe_chart_extreme_numeric_and_tiny_dims() {
    let theme = Theme::dark();
    let mk_pt = |y: i16, m: u8, d: u8, a: Option<f64>, f: Option<f64>| CalendarHistoryPoint {
        date: CalendarDate {
            year: y,
            month: m,
            day: d,
        },
        reference: None,
        actual: a.map(|v| CalendarMetricValue {
            display: SmolStr::new(format!("{v}")),
            numeric: Some(v),
            unit: None,
        }),
        forecast: f.map(|v| CalendarMetricValue {
            display: SmolStr::new(format!("{v}")),
            numeric: Some(v),
            unit: None,
        }),
        previous: None,
    };

    let extreme = vec![
        mk_pt(2020, 1, 1, Some(1e308), Some(-1e308)),
        mk_pt(2022, 6, 1, Some(-1e308), Some(1e308)),
        mk_pt(2024, 1, 1, Some(f64::NAN), Some(0.0)),
        mk_pt(2025, 1, 1, Some(f64::INFINITY), Some(f64::NEG_INFINITY)),
        mk_pt(2026, 1, 1, Some(1e-308), Some(1e-308)),
    ];
    let all_none = vec![mk_pt(2025, 1, 1, None, None), mk_pt(2026, 1, 1, None, None)];
    let single_equal = vec![mk_pt(2026, 1, 1, Some(3.25), Some(3.25))];

    for dataset in [&extreme, &all_none, &single_equal] {
        let mut g = CachedChartGeometry::new();
        for &(w, h) in &[
            (0.0, 0.0),
            (-10.0, -5.0),
            (12.0, 12.0),
            (23.9, 23.9),
            (f32::NAN, f32::INFINITY),
            (460.0, 184.0),
        ] {
            for period in [
                HistoryPeriod::OneYear,
                HistoryPeriod::ThreeYears,
                HistoryPeriod::All,
            ] {
                g.rebuild_if_needed(
                    dataset,
                    period,
                    CalendarPolarity::HigherIsStronger,
                    w,
                    h,
                    &theme,
                );
                assert!(g.width.is_finite());
                assert!(g.height.is_finite());
                assert!(g.surprise_zero_y.is_finite());
                assert!(g.left_y_ticks.len() <= 3);
                assert!(g.right_y_ticks.len() <= 3);
                for &(ty, _) in g.left_y_ticks.iter().chain(&g.right_y_ticks) {
                    assert!(ty.is_finite());
                }
                for &(tx, _) in &g.x_ticks {
                    assert!(tx.is_finite());
                }
                for pt in &g.points {
                    assert!(pt.x.is_finite());
                    if let Some(ay) = pt.actual_y {
                        assert!(ay.is_finite());
                    }
                    if let Some(fy) = pt.forecast_y {
                        assert!(fy.is_finite());
                    }
                    if let Some(sy) = pt.surprise_y {
                        assert!(sy.is_finite());
                    }
                }
                if !g.points.is_empty() {
                    let _ = g.build_crosshair_overlay(0, &theme);
                }
            }
        }
    }
}

#[test]
fn probe_modal_hover_card_scrolling_edge_clamp_and_nested_modal_z_demotion() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_m", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_m"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(&hub, "ser_m", make_detail("ev_m", Some("ser_m"), today, 48));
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

    let slot = find_slot_for_event(&h, "ev_m");
    let slot_root = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    let (sx, sy, sw, sh) = visual_rect_in_slot(&h, slot, slot_root);
    h.hover(sx + sw * 0.5, sy + sh * 0.5);
    h.pump_until_idle(40);
    let pre_row_hover = widget_ref(&h)
        .view()
        .row_hover_card_root()
        .expect("row hover visible before modal");
    let pre_z = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == pre_row_hover)
        .expect("pre row hover dom")
        .z_index;
    assert!(pre_z < 2_000_000);

    h.click(sx + sw * 0.5, sy + sh * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(40);

    for &(w_px, h_px) in &[
        (580.0, 760.0),
        (520.0, 760.0),
        (480.0, 760.0),
        (740.0, 760.0),
    ] {
        h.resize(w_px, h_px);
        h.pump_until_idle(60);
        assert!(widget_ref(&h).is_modal_inspector_open());
        let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
        let (_, plot_box) = find_modal_chart_and_plot(&h, modal_panel);
        let pr = h.window().node_screen_rect(plot_box);
        assert!(pr.size.width.value() > 200.0);

        let right_edge_x = pr.origin.x.value() + pr.size.width.value() - 10.0;
        let mid_y = pr.origin.y.value() + pr.size.height.value() * 0.5;
        h.hover(right_edge_x, mid_y);
        h.pump_until_idle(40);
        let card_id = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && n.parent == Some(h.window().portal_root())
                    && h.window().node_motion(n.id).opacity.unwrap_or(1.0) > 0.01
                    && n.id != h.window().parent(modal_panel).unwrap()
            })
            .unwrap_or_else(|| panic!("no modal chart hover card at w={w_px} pr={pr:?} hover=({right_edge_x},{mid_y}) modal_r={:?}", h.rect_of(modal_panel)))
            .id;
        let card_r = h.rect_of(card_id);
        assert!(
            card_r.origin.x.value() + card_r.size.width.value() <= w_px + 0.5,
            "chart hover card overflowed viewport width {w_px}: {card_r:?}"
        );
        assert!(card_r.origin.x.value() >= 0.0);

        h.wheel_px(
            pr.origin.x.value() + 20.0,
            pr.origin.y.value() - 20.0,
            0.0,
            60.0,
            Modifiers::empty(),
        );
        h.pump_until_idle(80);
        let scrolled_pr = h.window().node_screen_rect(plot_box);
        h.hover(
            scrolled_pr.origin.x.value() + scrolled_pr.size.width.value() * 0.5,
            scrolled_pr.origin.y.value() + 20.0,
        );
        h.pump_until_idle(40);
    }

    let nested_id = {
        let theme = {
            let (_, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
            h.host.current_theme(reactive)
        };
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let mut ctx = UiContext::new(win, theme);
        ModalShell::new("Nested")
            .preset(ModalPreset::Confirm)
            .animate_enter(false)
            .mount(&mut ctx, None)
    };
    h.pump_until_idle(40);
    assert!(h.window().has_open_modal());
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.close_overlay_immediately(nested_id.id()));
    }
    h.pump_until_idle(40);

    h.resize(1100.0, 760.0);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());
    assert!(!h.window().has_open_modal());

    let slot_after = find_slot_for_event(&h, "ev_m");
    let sr_after = widget_ref(&h)
        .view()
        .row_slot_root(slot_after)
        .expect("slot");
    let (ax, ay, aw, ah) = visual_rect_in_slot(&h, slot_after, sr_after);
    h.hover(ax + aw * 0.5, ay + ah * 0.5);
    h.pump_until_idle(40);
    let hover_after = widget_ref(&h)
        .view()
        .row_hover_card_root()
        .expect("row hover after modal close");
    let z_after = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == hover_after)
        .expect("hover after dom")
        .z_index;
    assert!(
        (1_000_000..2_000_000).contains(&z_after),
        "expected row_hover z_index in HoverCard bucket after modal close, got {z_after}"
    );
}

#[test]
fn probe_sticky_boundaries_zero_push_mid_and_full_pushup() {
    let today = default_today();
    let tomorrow = add_days_clamped(today, 1);
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);

    let mut events = Vec::new();
    for i in 0..8usize {
        events.push(
            EventBuilder::new(
                &format!("td_{i}"),
                today,
                Some(12 * 3_600 + 600 + (i as u32) * 300),
                &format!("Today {i}"),
            )
            .build(),
        );
    }
    for i in 0..24usize {
        events.push(
            EventBuilder::new(
                &format!("tmr_{i}"),
                tomorrow,
                Some(9 * 3_600 + (i as u32) * 300),
                &format!("Tomorrow {i}"),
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

    let list_r = h.rect_of(widget_ref(&h).view().list_stage_node());
    let sx = list_r.origin.x.value() + list_r.size.width.value() * 0.5;
    let sy = list_r.origin.y.value() + 100.0;

    h.wheel_px(sx, sy, 0.0, -500.0, Modifiers::empty());
    h.pump_until_idle(80);
    assert!((widget_ref(&h).scroll_y()).abs() <= 0.05);

    let (sticky_root, _) = widget_ref(&h).view().sticky_header_nodes();
    let clip_host = widget_ref(&h).view().rows_clip_host_node();
    assert!((h.window().node_motion(sticky_root).translate.y).abs() <= 0.05);
    assert!((h.window().node_motion(clip_host).translate.y - 28.0).abs() <= 0.05);

    let next_hdr_y = widget_ref(&h)
        .engine()
        .day_headers
        .get(1)
        .map(|dh| widget_ref(&h).engine().row_offsets[dh.row_index])
        .expect("tomorrow header");

    let pre_push = next_hdr_y - 20.0;
    let cur = widget_ref(&h).scroll_y();
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(pre_push - cur))),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(80);
    let cur = widget_ref(&h).scroll_y();
    let target_minus_14 = next_hdr_y - 14.0;
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(
                px(0.0),
                px(target_minus_14 - cur),
            )),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out_14 = h.pump_frame(16.6);
    assert!(!out_14.did_layout && !out_14.did_paint && out_14.motion_only_update);
    assert!((h.window().node_motion(sticky_root).translate.y + 14.0).abs() <= 0.15);
    assert!((h.window().node_motion(clip_host).translate.y - 14.0).abs() <= 0.15);

    let cur2 = widget_ref(&h).scroll_y();
    let target_just_before_28 = next_hdr_y - 0.1;
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(
                px(0.0),
                px(target_just_before_28 - cur2),
            )),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = h.pump_frame(16.6);
    assert!((h.window().node_motion(sticky_root).translate.y + 27.9).abs() <= 0.25);
    assert!((h.window().node_motion(clip_host).translate.y - 0.1).abs() <= 0.25);

    let cur3 = widget_ref(&h).scroll_y();
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(
                px(0.0),
                px(next_hdr_y + 1.0 - cur3),
            )),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(60);
    assert!((h.window().node_motion(sticky_root).translate.y).abs() <= 0.1);
    assert!((h.window().node_motion(clip_host).translate.y - 28.0).abs() <= 0.1);
}

#[test]
fn probe_filter_popover_last_importance_variants_and_high_btn_sync() {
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
        .expect("checks");

    for &idx in &[0usize, 1, 3] {
        h.click_node(checks[idx].1);
        h.pump_until_idle(60);
    }
    assert!(
        widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::Low)
    );
    assert!(
        !widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::High)
    );

    h.click_node(checks[2].1);
    h.pump_until_idle(60);
    assert!(
        widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::Low)
    );
    assert_eq!(
        h.dom_nodes()
            .into_iter()
            .find(|n| n.id == checks[2].1)
            .and_then(|n| n.a11y_toggled),
        Some(accesskit::Toggled::True)
    );

    h.click_node(widget_ref(&h).view().high_btn_node());
    h.pump_until_idle(60);
    assert!(widget_ref(&h).active_popup_root().is_none());
    h.click_node(widget_ref(&h).view().high_btn_node());
    h.pump_until_idle(60);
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
            .contains(CalendarImportance::Low)
    );
}

#[test]
fn probe_rapid_locale_switching_keeps_segmented_capsules_aligned() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_loc_r", today, Some(13 * 3_600), "US CPI")
                .series(Some("ser_loc_r"))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_loc_r",
        make_detail("ev_loc_r", Some("ser_loc_r"), today, 12),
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

    let slot = find_slot_for_event(&h, "ev_loc_r");
    let slot_root = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    let (sx, sy, sw, sh) = visual_rect_in_slot(&h, slot, slot_root);
    h.click(sx + sw * 0.5, sy + sh * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
    });
    h.pump_until_idle(40);

    for loc in [
        Locale::ZhCn,
        Locale::En,
        Locale::ZhCn,
        Locale::En,
        Locale::ZhCn,
    ] {
        h.set_language(loc);
        h.pump_until_idle(40);
    }

    let date_seg_root = widget_ref(&h).view().date_seg_node();
    let children = h.window().children(date_seg_root);
    let capsule = children[0];
    let selected_btn = children[3];
    let btn_r = h.window().node_screen_rect(selected_btn);
    let cap_override = h
        .window()
        .node_motion(capsule)
        .rect_override()
        .expect("date_seg capsule rect_override");
    assert!((cap_override[0] - btn_r.origin.x.0).abs() <= 1.0);
    assert!((cap_override[2] - btn_r.size.width.0).abs() <= 1.0);

    let period_btns = widget_ref(&h).view().dock_inspector().period_buttons();
    let period_root = h.window().parent(period_btns[0]).expect("period_seg root");
    let p_children = h.window().children(period_root);
    let p_cap = p_children[0];
    let p_btn_r = h.window().node_screen_rect(period_btns[0]);
    let p_cap_override = h
        .window()
        .node_motion(p_cap)
        .rect_override()
        .expect("period_seg capsule rect_override");
    assert!((p_cap_override[0] - p_btn_r.origin.x.0).abs() <= 1.0);
    assert!((p_cap_override[2] - p_btn_r.size.width.0).abs() <= 1.0);
}

#[test]
fn probe_jump_pill_label_has_nonzero_layout_width_and_updates_on_locale_switch() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let mut events = Vec::new();
    for i in 0..20usize {
        events.push(
            EventBuilder::new(
                &format!("p_{i}"),
                today,
                Some(6 * 3_600 + (i as u32) * 300),
                &format!("Past {i}"),
            )
            .actual(Some(metric("1.0%", Some(1.0), Some("%"))))
            .build(),
        );
    }
    for i in 0..32usize {
        events.push(
            EventBuilder::new(
                &format!("f_{i}"),
                today,
                Some(12 * 3_600 + 600 + (i as u32) * 300),
                &format!("Future {i}"),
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
    h.set_language(Locale::ZhCn);
    wait_until_loaded(&mut h);

    let list_r = h.rect_of(widget_ref(&h).view().list_stage_node());
    h.wheel_px(
        list_r.origin.x.value() + 100.0,
        list_r.origin.y.value() + 80.0,
        0.0,
        600.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(80);

    let pill_node = widget_ref(&h).view().jump_pill_node();
    let pill_children = h.window().children(pill_node);
    let label_node = pill_children[1];
    let zh_pill_w = h.rect_of(pill_node).size.width.value();
    let zh_label_w = h.rect_of(label_node).size.width.value();
    assert!(
        zh_label_w > 20.0 && zh_pill_w > 50.0,
        "jump_pill label collapsed to zero width in ZhCn: pill_w={zh_pill_w}, label_w={zh_label_w}"
    );

    h.set_language(Locale::En);
    h.pump_until_idle(60);
    let en_pill_w = h.rect_of(pill_node).size.width.value();
    let en_label_w = h.rect_of(label_node).size.width.value();
    assert!(
        en_label_w > zh_label_w + 5.0 && en_pill_w > zh_pill_w + 5.0,
        "jump_pill label did not re-layout on ZhCn -> En switch: zh=({zh_pill_w}, {zh_label_w}) en=({en_pill_w}, {en_label_w})"
    );
}
