use std::{sync::Arc, time::Duration};

use i18n::locale::Locale;
use kytrix_model::domains::{
    CalendarCategory, CalendarDate, CalendarHistoryPoint, CalendarImportance, CalendarMetricValue,
    CalendarPolarity, EconomicCalendarSnapshot,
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

    h.resize(580.0, 760.0);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());

    let narrow_slot = find_slot_for_event(&h, "ev_m");
    let narrow_sr = widget_ref(&h)
        .view()
        .row_slot_root(narrow_slot)
        .expect("slot");
    let (nsx, nsy, nsw, nsh) = visual_rect_in_slot(&h, narrow_slot, narrow_sr);
    h.click(nsx + nsw * 0.5, nsy + nsh * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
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

        let right_edge_x = pr.origin.x.value() + pr.size.width.value()
            - widget_economic_calendar::chart::PLOT_PAD_RIGHT_PX
            - 2.0;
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
        (1000.0, 528.0),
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

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let switches = widget_ref(&h)
        .view()
        .filter_importance_switches()
        .expect("switches");

    for &idx in &[0usize, 1, 3] {
        h.click_node(switches[idx].1);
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
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    assert_eq!(
        h.window()
            .children(filter_btn)
            .into_iter()
            .filter_map(|c| h.window().text(c).map(|s| s.to_string()))
            .collect::<Vec<_>>(),
        vec!["1".to_string()]
    );

    h.click_node(switches[2].1);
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
            .find(|n| n.id == switches[2].1)
            .and_then(|n| n.a11y_toggled),
        Some(accesskit::Toggled::True)
    );

    h.click_node(switches[0].1);
    h.pump_until_idle(60);
    h.click_node(switches[2].1);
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
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);

    h.click_text("Reset all");
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    assert_eq!(
        h.window().visual_style(filter_btn).unwrap().background,
        ui::color::Color::TRANSPARENT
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

    let date_btn = widget_ref(&h).view().date_btn_node();
    assert!(h.dom_nodes().into_iter().any(|n| n.visible
        && is_descendant(h.window(), n.id, date_btn)
        && n.text.as_deref() == Some("本周")));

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
        (1000.0, 528.0),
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

#[test]
fn probe_header_hysteresis_focus_blur_query_preservation_and_geometry_budgets() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_cpi", today, Some(13 * 3_600), "US Core CPI").build(),
            EventBuilder::new("ev_gdp", today, Some(14 * 3_600), "EU GDP").build(),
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

    let search_txt = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_txt);
    h.pump_frames(4, 16.6);
    h.type_text("cpi");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(widget_ref(&h).engine().matched_events, 1);

    let header_slot = widget_ref(&h).view().header_slot_node();
    let panel_w = widget_ref(&h).view().measure_panel_width(h.window());
    let header_w = h.rect_of(header_slot).size.width.value();
    let header_overhead = (panel_w - header_w).max(0.0);

    let target_panel_for_hdr = |hw: f32| hw + header_overhead;

    h.resize(target_panel_for_hdr(252.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::FullDateAndSearch
    );

    h.resize(target_panel_for_hdr(244.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateAndSearch
    );

    h.resize(target_panel_for_hdr(252.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateAndSearch
    );

    h.resize(target_panel_for_hdr(257.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::FullDateAndSearch
    );

    h.resize(target_panel_for_hdr(156.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(h.window().focused_node(), Some(search_txt));

    h.resize(target_panel_for_hdr(148.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateOnly
    );
    assert_ne!(h.window().focused_node(), Some(search_txt));
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );
    assert_eq!(widget_ref(&h).engine().matched_events, 1);

    h.resize(target_panel_for_hdr(156.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateOnly
    );

    h.resize(target_panel_for_hdr(161.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(
        widget_ref(&h).view().search_input().value(h.window()),
        "cpi"
    );
    assert_eq!(widget_ref(&h).engine().matched_events, 1);

    h.resize(target_panel_for_hdr(88.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateOnly
    );

    h.resize(target_panel_for_hdr(80.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::RightClusterOnly
    );

    h.resize(target_panel_for_hdr(88.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::RightClusterOnly
    );

    h.resize(target_panel_for_hdr(93.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateOnly
    );

    h.resize(1080.0, 720.0);
    h.pump_until_idle(40);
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
    let apply_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible && is_descendant(h.window(), n.id, pop) && n.text.as_deref() == Some("Apply")
        })
        .expect("apply")
        .id;
    h.click_node(apply_btn);
    h.pump_until_idle(40);

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let switches = widget_ref(&h)
        .view()
        .filter_importance_switches()
        .expect("switches");
    h.click_node(switches[0].1);
    h.pump_until_idle(80);
    h.click_node(filter_btn);
    h.pump_until_idle(80);

    h.resize(target_panel_for_hdr(352.0), 720.0);
    h.pump_until_idle(40);
    let hr = h.rect_of(header_slot);
    let dr = h.rect_of(date_btn);
    let sr = h.rect_of(widget_ref(&h).view().search_slot_node());
    let fr = h.rect_of(filter_btn);
    let ar = h.rect_of(widget_ref(&h).view().alert_btn_node());
    h.resize(target_panel_for_hdr(168.0), 720.0);
    h.pump_until_idle(40);
    let hr2 = h.rect_of(header_slot);
    let dr2 = h.rect_of(date_btn);
    let sr2 = h.rect_of(widget_ref(&h).view().search_slot_node());
    let fr2 = h.rect_of(filter_btn);
    let ar2 = h.rect_of(widget_ref(&h).view().alert_btn_node());
    assert_eq!(
        widget_ref(&h).view().header_tier(),
        widget_economic_calendar::view::HeaderLayoutTier::IconDateAndSearch
    );
    assert!(
        dr.origin.x.value() + dr.size.width.value() <= sr.origin.x.value() + 0.5,
        "date_btn overlapped search_slot at t_full=352: dr={dr:?} sr={sr:?}"
    );
    assert!(
        sr.origin.x.value() + sr.size.width.value() <= fr.origin.x.value() + 0.5,
        "search_slot overlapped filter_btn at t_full=352: sr={sr:?} fr={fr:?}"
    );
    assert!(
        fr.origin.x.value() + fr.size.width.value() <= ar.origin.x.value() + 0.5,
        "filter_btn overlapped alert_btn at t_full=352: fr={fr:?} ar={ar:?}"
    );
    assert!(
        ar.origin.x.value() + ar.size.width.value()
            <= hr.origin.x.value() + hr.size.width.value() + 1.5,
        "alert_btn overflowed header_slot at t_full=352: ar={ar:?} hr={hr:?}"
    );
    assert!(
        dr2.origin.x.value() + dr2.size.width.value() <= sr2.origin.x.value() + 0.5,
        "date_btn overlapped search_slot at t_search=168: dr={dr2:?} sr={sr2:?}"
    );
    assert!(
        sr2.origin.x.value() + sr2.size.width.value() <= fr2.origin.x.value() + 0.5,
        "search_slot overlapped filter_btn at t_search=168: sr={sr2:?} fr={fr2:?}"
    );
    assert!(
        fr2.origin.x.value() + fr2.size.width.value() <= ar2.origin.x.value() + 0.5,
        "filter_btn overlapped alert_btn at t_search=168: fr={fr2:?} ar={ar2:?}"
    );
    assert!(
        ar2.origin.x.value() + ar2.size.width.value()
            <= hr2.origin.x.value() + hr2.size.width.value() + 1.5,
        "alert_btn overflowed header_slot at t_search=168: ar={ar2:?} hr={hr2:?}"
    );
}

#[test]
fn probe_docked_inflight_rpc_cancel_on_shrink_and_exact_800px_boundary() {
    use std::sync::Mutex;

    use kytrix_model::{
        domains::{
            CryptoEtfSnapshot, EconomicCalendarDetail, EconomicCalendarRange, FearAndGreedSnapshot,
            MarketIndexEvent, MarketIndicesCatalog, NewsEvent, PentagonPizzaIndexSnapshot,
            ShippingArea, ShippingUpdate, WalletChain, WalletSelection, WalletTransfer, XFeedEvent,
            XPostsBatch, XSelection, XUserProfile,
        },
        error::{KytrixError, MutationOutcome},
        ports::KytrixDataSource,
        session::SessionEntitlements,
    };
    use tokio::sync::{oneshot, watch};
    use widget::{
        contract::Widget,
        headless::harness::WidgetHarness,
        persistence::{
            PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
            WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
        },
        registry::WidgetRegistry,
    };
    use widget_economic_calendar::{
        clock::CalendarClock, config::DateRangePreset, widget::EconomicCalendarWidget,
    };

    struct PendingSource {
        hub: Arc<kytrix_model::memory::InMemoryKytrixHub>,
        pending_rx: Mutex<Option<oneshot::Receiver<Result<EconomicCalendarDetail, KytrixError>>>>,
    }
    impl KytrixDataSource for PendingSource {
        fn account_portal_url(&self) -> &str {
            self.hub.account_portal_url()
        }
        fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
            self.hub.subscribe_entitlements()
        }
        fn subscribe_crypto_etf(
            &self,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<CryptoEtfSnapshot>, KytrixError>,
        > {
            self.hub.subscribe_crypto_etf()
        }
        fn subscribe_market_indices_catalog(
            &self,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<MarketIndicesCatalog>, KytrixError>,
        > {
            self.hub.subscribe_market_indices_catalog()
        }
        fn subscribe_economic_calendar(
            &self,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<EconomicCalendarSnapshot>, KytrixError>,
        > {
            self.hub.subscribe_economic_calendar()
        }
        fn fetch_economic_calendar_range(
            &self,
            from: CalendarDate,
            to: CalendarDate,
        ) -> data_core::download::BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>>
        {
            self.hub.fetch_economic_calendar_range(from, to)
        }
        fn fetch_economic_calendar_detail(
            &self,
            event_id: SmolStr,
            series_id: Option<SmolStr>,
            history_limit: Option<u16>,
        ) -> data_core::download::BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>>
        {
            let rx_opt = self.pending_rx.lock().expect("lock").take();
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
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<FearAndGreedSnapshot>, KytrixError>,
        > {
            self.hub.subscribe_fear_and_greed()
        }
        fn subscribe_pentagon_pizza_index(
            &self,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<PentagonPizzaIndexSnapshot>, KytrixError>,
        > {
            self.hub.subscribe_pentagon_pizza_index()
        }
        fn subscribe_news(
            &self,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<NewsEvent>, KytrixError>,
        > {
            self.hub.subscribe_news()
        }
        fn subscribe_shipping_chokepoint(
            &self,
            area: ShippingArea,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<ShippingUpdate>, KytrixError>,
        > {
            self.hub.subscribe_shipping_chokepoint(area)
        }
        fn subscribe_market_indices(
            &self,
            codes: Vec<SmolStr>,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<MarketIndexEvent>, KytrixError>,
        > {
            self.hub.subscribe_market_indices(codes)
        }
        fn subscribe_wallet_transfers(
            &self,
            chain: WalletChain,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<WalletTransfer>, KytrixError>,
        > {
            self.hub.subscribe_wallet_transfers(chain)
        }
        fn wallet_selections(
            &self,
            chain: WalletChain,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
            self.hub.wallet_selections(chain)
        }
        fn add_wallet_selection(
            &self,
            chain: WalletChain,
            address: SmolStr,
        ) -> data_core::download::BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
            self.hub.add_wallet_selection(chain, address)
        }
        fn remove_wallet_selection(
            &self,
            _: WalletChain,
            _: SmolStr,
        ) -> data_core::download::BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
            self.hub
                .remove_wallet_selection(WalletChain::Ethereum, SmolStr::default())
        }
        fn search_x_users(
            &self,
            _: SmolStr,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
            self.hub.search_x_users(SmolStr::default())
        }
        fn x_selections(
            &self,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
            self.hub.x_selections()
        }
        fn add_x_selection(
            &self,
            _: u64,
        ) -> data_core::download::BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
            self.hub.add_x_selection(0)
        }
        fn remove_x_selection(
            &self,
            _: u64,
        ) -> data_core::download::BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
            self.hub.remove_x_selection(0)
        }
        fn fetch_x_posts(
            &self,
            _: Option<u64>,
            _: Option<u16>,
        ) -> data_core::download::BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
            self.hub.fetch_x_posts(None, None)
        }
        fn subscribe_x(
            &self,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<XFeedEvent>, KytrixError>,
        > {
            self.hub.subscribe_x()
        }
    }

    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_cancel", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_cancel"))
                .build(),
            EventBuilder::new("ev_has", today, Some(14 * 3_600), "US Retail Sales")
                .series(Some("ser_has"))
                .build(),
            EventBuilder::new("ev_empty", today, Some(15 * 3_600), "US Empty Hist")
                .series(Some("ser_empty"))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_has",
        make_detail("ev_has", Some("ser_has"), today, 12),
    );
    seed_detail(
        &hub,
        "ser_empty",
        make_detail("ev_empty", Some("ser_empty"), today, 0),
    );
    let (tx, rx) = oneshot::channel();
    let src = Arc::new(PendingSource {
        hub: Arc::clone(&hub),
        pending_rx: Mutex::new(Some(rx)),
    });
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<EconomicCalendarWidget>()
        .expect("register");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(EconomicCalendarWidget::DESCRIPTOR.id.as_str()),
            config: Some(
                VersionedWidgetConfig::encode(&EconomicCalendarConfig::default()).expect("enc"),
            ),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PendingProbe"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        ui::math::LogicalSize::new(px(1000.0), px(760.0)),
        ui::headless::HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_1")));
            services.insert::<dyn KytrixDataSource>(Arc::clone(&src) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn CalendarClock>(Arc::clone(&clock) as Arc<dyn CalendarClock>);
            services.insert(sound);
        },
    );
    wait_until_loaded(&mut h);

    let panel_w = widget_ref(&h).view().measure_panel_width(h.window());
    let pane_chrome = 1000.0 - panel_w;

    let slot_cancel = find_slot_for_event(&h, "ev_cancel");
    let sr_cancel = widget_ref(&h)
        .view()
        .row_slot_root(slot_cancel)
        .expect("sr");
    let (cx, cy, cw, ch) = visual_rect_in_slot(&h, slot_cancel, sr_cancel);
    h.click(cx + cw * 0.5, cy + ch * 0.5);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).docked_inspector_open());
    assert_eq!(
        h.window()
            .text(widget_ref(&h).view().dock_inspector().detail_status_node()),
        Some("Loading details...")
    );

    h.resize(799.0 + pane_chrome, 760.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());

    let _ = tx.send(Ok(make_detail("ev_cancel", Some("ser_cancel"), today, 8)));
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).detail_cache_len(), 0);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());

    h.resize(800.0 + pane_chrome, 760.0);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).docked_inspector_open());
    assert!(!widget_ref(&h).is_modal_inspector_open());

    let slot_has = find_slot_for_event(&h, "ev_has");
    let sr_has = widget_ref(&h)
        .view()
        .row_slot_root(slot_has)
        .expect("sr_has");
    let (hx, hy, hw, hh) = visual_rect_in_slot(&h, slot_has, sr_has);
    h.click(hx + hw * 0.5, hy + hh * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    h.pump_until_idle(40);

    let plot_box = widget_ref(&h).view().dock_inspector().plot_box_node();
    let pr = h.rect_of(plot_box);
    h.hover(
        pr.origin.x.value() + pr.size.width.value() * 0.5,
        pr.origin.y.value() + pr.size.height.value() * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );

    let slot_empty = find_slot_for_event(&h, "ev_empty");
    let sr_empty = widget_ref(&h)
        .view()
        .row_slot_root(slot_empty)
        .expect("sr_empty");
    let (ex, ey, ew, eh) = visual_rect_in_slot(&h, slot_empty, sr_empty);
    h.click(ex + ew * 0.5, ey + eh * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).selected_event_id() == Some("ev_empty")
            && widget_ref(harness).detail_cache_len() == 2
    });
    h.pump_until_idle(40);

    let insp = widget_ref(&h).view().dock_inspector();
    assert!(insp.chart_hover_card_root().is_none());
    assert_eq!(h.rect_of(insp.chart_card_node()).size.height.value(), 0.0);
    assert_eq!(h.rect_of(insp.past_card_node()).size.height.value(), 0.0);
    assert_eq!(
        h.rect_of(insp.detail_status_node()).size.height.value(),
        0.0
    );

    let dec_date = CalendarDate {
        year: 2026,
        month: 12,
        day: 15,
    };
    let leap_jan = CalendarDate {
        year: 2028,
        month: 1,
        day: 31,
    };
    let max_dec = CalendarDate {
        year: 2100,
        month: 12,
        day: 15,
    };
    assert_eq!(
        widget_economic_calendar::clock::resolve_preset_range(DateRangePreset::NextMonth, dec_date),
        (
            CalendarDate {
                year: 2027,
                month: 1,
                day: 1
            },
            CalendarDate {
                year: 2027,
                month: 1,
                day: 31
            }
        )
    );
    assert_eq!(
        widget_economic_calendar::clock::resolve_preset_range(DateRangePreset::NextMonth, leap_jan),
        (
            CalendarDate {
                year: 2028,
                month: 2,
                day: 1
            },
            CalendarDate {
                year: 2028,
                month: 2,
                day: 29
            }
        )
    );
    assert_eq!(
        widget_economic_calendar::clock::resolve_preset_range(DateRangePreset::NextMonth, max_dec),
        (
            widget_economic_calendar::clock::MAX_CALENDAR_DATE,
            widget_economic_calendar::clock::MAX_CALENDAR_DATE
        )
    );
}

#[test]
fn probe_hover_card_locale_and_timezone_invalidation_and_live_refresh() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_inf_1", today, Some(13 * 3_600), "US Core CPI")
                .country("US", Some("USD"))
                .category(CalendarCategory::Inflation)
                .importance(CalendarImportance::High)
                .build(),
            EventBuilder::new("ev_inf_2", today, Some(14 * 3_600), "US Headline CPI")
                .country("US", Some("USD"))
                .category(CalendarCategory::Inflation)
                .importance(CalendarImportance::Medium)
                .build(),
        ],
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

    let slot1 = find_slot_for_event(&h, "ev_inf_1");
    let sr1 = widget_ref(&h).view().row_slot_root(slot1).expect("sr1");
    let (x1, y1, w1, h1) = visual_rect_in_slot(&h, slot1, sr1);
    h.hover(x1 + w1 * 0.5, y1 + h1 * 0.5);
    h.pump_until_idle(20);
    let (_, _, _, _, meta_text, cat_badge, hc_local, _) =
        widget_ref(&h).view().row_hover_card_nodes();
    let cat_text = h.window().children(cat_badge)[0];
    assert_eq!(h.window().text(cat_text), Some("Inflation"));
    assert_eq!(
        h.window().text(hc_local),
        Some("Local 2026-05-13 13:00 UTC")
    );

    h.hover(4.0, 4.0);
    h.pump_until_idle(20);
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);

    let slot2 = find_slot_for_event(&h, "ev_inf_2");
    let sr2 = widget_ref(&h).view().row_slot_root(slot2).expect("sr2");
    let (x2, y2, w2, h2) = visual_rect_in_slot(&h, slot2, sr2);
    h.hover(x2 + w2 * 0.5, y2 + h2 * 0.5);
    h.pump_until_idle(20);
    assert_eq!(h.window().text(cat_text), Some("通胀"));
    assert!(
        h.window()
            .text(meta_text)
            .is_some_and(|t| t.contains("美国"))
    );

    h.hover(4.0, 4.0);
    h.pump_until_idle(20);
    h.set_time_zone(time::UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    h.pump_until_idle(40);

    let slot2_after = find_slot_for_event(&h, "ev_inf_2");
    let sr2_after = widget_ref(&h)
        .view()
        .row_slot_root(slot2_after)
        .expect("sr2_after");
    let (x2a, y2a, w2a, h2a) = visual_rect_in_slot(&h, slot2_after, sr2_after);
    h.hover(x2a + w2a * 0.5, y2a + h2a * 0.5);
    h.pump_until_idle(20);
    assert_eq!(
        h.window().text(hc_local),
        Some("本地 2026-05-13 22:00 UTC+8")
    );

    h.set_language(Locale::En);
    h.pump_until_idle(40);
    assert_eq!(
        h.window().text(cat_text),
        Some("Inflation"),
        "visible hover card category stayed Chinese after En switch"
    );
    assert_eq!(
        h.window().text(hc_local),
        Some("Local 2026-05-13 22:00 UTC+8"),
        "visible hover card time_local stayed Chinese after En switch"
    );

    let (hc_root, _, _, _, _, _, _, _) = widget_ref(&h).view().row_hover_card_nodes();
    assert!(!h.dom_nodes().into_iter().any(|n| n.visible
        && is_descendant(h.window(), n.id, hc_root)
        && n.text.as_deref() == Some("3.5%")));

    crate::fixtures::push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: vec![
                EventBuilder::new("ev_inf_1", today, Some(13 * 3_600), "US Core CPI")
                    .country("US", Some("USD"))
                    .category(CalendarCategory::Inflation)
                    .importance(CalendarImportance::High)
                    .build(),
                EventBuilder::new("ev_inf_2", today, Some(14 * 3_600), "US Headline CPI")
                    .country("US", Some("USD"))
                    .category(CalendarCategory::Inflation)
                    .importance(CalendarImportance::Medium)
                    .actual(Some(metric("3.5%", Some(3.5), Some("%"))))
                    .build(),
            ],
            updated_at_ms: crate::fixtures::ts(now.as_i64() + 2_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.dom_nodes().into_iter().any(|n| {
            n.visible
                && is_descendant(harness.window(), n.id, hc_root)
                && n.text.as_deref() == Some("3.5%")
        })
    });
}

#[test]
fn probe_next_up_exact_boundaries_and_flash_scroll_click_coherence() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let events = vec![
        EventBuilder::new("ev_all_day_high", today, None, "All Day High")
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_exact_now", today, Some(12 * 3_600), "Exact Now High")
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new(
            "ev_released_high",
            today,
            Some(12 * 3_600 + 60),
            "Released High",
        )
        .importance(CalendarImportance::High)
        .actual(Some(metric("1.0%", Some(1.0), Some("%"))))
        .build(),
        EventBuilder::new(
            "ev_med_earlier",
            today,
            Some(12 * 3_600 + 120),
            "Medium Earlier",
        )
        .importance(CalendarImportance::Medium)
        .build(),
        EventBuilder::new(
            "ev_high_target",
            today,
            Some(12 * 3_600 + 300),
            "Target High",
        )
        .importance(CalendarImportance::High)
        .build(),
        EventBuilder::new(
            "ev_pin_later",
            today,
            Some(12 * 3_600 + 600),
            "Pinned Later",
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
    let mut cfg = EconomicCalendarConfig::default();
    cfg.toggle_pin("ev_pin_later", None, now.as_i64() + 3_600_000, now.as_i64());
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        sound,
        cfg,
        (1000.0, 560.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let (prefix, cd, name) = widget_ref(&h).view().next_up_child_nodes();
    assert_eq!(h.window().text(prefix), Some("Next major"));
    assert_eq!(h.window().text(cd), Some("00:05:00"));
    assert!(
        h.window()
            .text(name)
            .is_some_and(|t| t.contains("Target High"))
    );

    crate::fixtures::push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: vec![
                EventBuilder::new("ev_all_day_high", today, None, "All Day High")
                    .importance(CalendarImportance::High)
                    .build(),
                EventBuilder::new("ev_exact_now", today, Some(12 * 3_600), "Exact Now High")
                    .importance(CalendarImportance::High)
                    .build(),
                EventBuilder::new(
                    "ev_released_high",
                    today,
                    Some(12 * 3_600 + 60),
                    "Released High",
                )
                .importance(CalendarImportance::High)
                .actual(Some(metric("1.0%", Some(1.0), Some("%"))))
                .build(),
                EventBuilder::new(
                    "ev_med_earlier",
                    today,
                    Some(12 * 3_600 + 120),
                    "Medium Earlier",
                )
                .importance(CalendarImportance::Medium)
                .build(),
                EventBuilder::new(
                    "ev_high_target",
                    today,
                    Some(12 * 3_600 + 300),
                    "Target High",
                )
                .importance(CalendarImportance::High)
                .actual(Some(metric("2.0%", Some(2.0), Some("%"))))
                .build(),
                EventBuilder::new(
                    "ev_pin_later",
                    today,
                    Some(12 * 3_600 + 600),
                    "Pinned Later",
                )
                .importance(CalendarImportance::Low)
                .build(),
            ],
            updated_at_ms: crate::fixtures::ts(now.as_i64() + 1_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .window()
            .text(widget_ref(harness).view().next_up_child_nodes().0)
            == Some("Next pinned")
    });
    assert!(
        h.window()
            .text(name)
            .is_some_and(|t| t.contains("Pinned Later"))
    );

    let slot = find_slot_for_event(&h, "ev_high_target");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("sr");
    let (rx, ry, rw, rh) = visual_rect_in_slot(&h, slot, sr);
    h.click(rx + rw * 0.5, ry + rh * 0.5);
    h.pump_until_idle(140);
    assert_eq!(widget_ref(&h).selected_event_id(), Some("ev_high_target"));
    assert!(widget_ref(&h).docked_inspector_open());
}
