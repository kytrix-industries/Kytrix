use std::{sync::Arc, time::Duration};

use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{
    CalendarCategory, CalendarDate, CalendarHistoryPoint, CalendarImportance, CalendarMetricValue,
    CalendarPolarity, EconomicCalendarSnapshot, OptFiniteF64,
};
use smol_str::SmolStr;
use ui::{
    controls::overlay::{ModalPreset, ModalShell},
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    kit::context::UiContext,
    math::{LogicalPoint, px},
    theme::Theme,
    tree::NodeId,
};
use widget::headless::{assertions::assert_no_visible_text_overlap, harness::WidgetHarness};
use widget_economic_calendar::{
    chart::CachedChartGeometry,
    clock::{ManualCalendarClock, add_days_clamped},
    config::{CategoryMask, EconomicCalendarConfig, HistoryPeriod, ImportanceMask},
    format::{localized_category, localized_importance},
    view::{ListWidthTier, ToolbarLayoutTier, cal_render_counters, reset_cal_render_counters},
    widget::EconomicCalendarWidget,
};

use crate::fixtures::{
    EventBuilder, default_now_ms, default_today, make_4k_events, make_calendar_harness,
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
            numeric: OptFiniteF64::some(v).unwrap_or(OptFiniteF64::NONE),
            unit: None,
        }),
        forecast: f.map(|v| CalendarMetricValue {
            display: SmolStr::new(format!("{v}")),
            numeric: OptFiniteF64::some(v).unwrap_or(OptFiniteF64::NONE),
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
        let modal_crosshair = h.window().children(plot_box)[1];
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
        let card_r = h.visual_rect_of(card_id);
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
        assert_eq!(h.window().node_motion(card_id).opacity.unwrap_or(1.0), 0.0);
        assert!(
            h.window()
                .chart_content(modal_crosshair)
                .expect("cleared modal crosshair")
                .layers
                .is_empty()
        );
        let scrolled_pr = h.window().node_screen_rect(plot_box);
        h.hover(
            scrolled_pr.origin.x.value() + scrolled_pr.size.width.value() * 0.5,
            scrolled_pr.origin.y.value() + 20.0,
        );
        h.pump_until_idle(40);
        assert!(
            h.window().node_motion(card_id).opacity.unwrap_or(0.0) > 0.5,
            "re-hover after scroll should restore modal chart hover card"
        );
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
        (1000.0, 534.0),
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

fn find_open_listbox_panel(h: &WidgetHarness) -> NodeId {
    h.dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::ListBox))
        .max_by_key(|n| n.z_index)
        .expect("open listbox popup")
        .id
}

fn has_open_listbox(h: &WidgetHarness) -> bool {
    h.dom_nodes()
        .into_iter()
        .any(|n| n.visible && n.a11y_role == Some(accesskit::Role::ListBox))
}

fn find_clear_button_in_trigger(h: &WidgetHarness, trigger: NodeId) -> Option<NodeId> {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, trigger)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.id != trigger
        })
        .map(|n| n.id)
}

fn click_listbox_option_by_label(h: &mut WidgetHarness, listbox: NodeId, label: &str) {
    let vp_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, listbox)
                && h.window().scroll_max_offset(n.id).y.0 > 0.0
        })
        .map_or(listbox, |n| n.id);
    let vp_r = h.visual_rect_of(vp_node);
    let vp_top = vp_r.origin.y.value();
    let vp_bot = vp_top + vp_r.size.height.value();
    let vp_cx = vp_r.origin.x.value() + vp_r.size.width.value() * 0.5;
    let vp_cy = vp_top + vp_r.size.height.value() * 0.5;

    for _ in 0..24 {
        if let Some(opt) = h.dom_nodes().into_iter().find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, listbox)
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some(label)
        }) {
            let opt_r = h.visual_rect_of(opt.id);
            let oy = opt_r.origin.y.value();
            let oh = opt_r.size.height.value();
            if oy >= vp_top - 0.5 && oy + oh <= vp_bot + 0.5 {
                h.click(
                    opt_r.origin.x.value() + opt_r.size.width.value() * 0.5,
                    oy + oh * 0.5,
                );
                h.pump_until_idle(80);
                return;
            }
            let dy = if oy < vp_top - 0.5 { -90.0 } else { 90.0 };
            h.wheel_px(vp_cx, vp_cy, 0.0, dy, Modifiers::empty());
            h.pump_until_idle(80);
        } else {
            h.wheel_px(vp_cx, vp_cy, 0.0, 90.0, Modifiers::empty());
            h.pump_until_idle(80);
        }
    }
    panic!("could not click listbox option {label:?}");
}

#[test]
fn probe_filter_popover_importance_select_all_and_clear_normalization() {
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

    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let control_bg = {
        let (_, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.host.current_theme(reactive).palette.control
    };
    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let pop = widget_ref(&h).active_popup_root().expect("filter pop");
    let imp_select = widget_ref(&h)
        .view()
        .filter_importance_select()
        .expect("imp select");
    let country_combo = widget_ref(&h)
        .view()
        .filter_country_combo()
        .expect("country combo");
    let cat_select = widget_ref(&h)
        .view()
        .filter_category_select()
        .expect("cat select");
    let upcoming_sw = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming sw");
    let pinned_sw = widget_ref(&h)
        .view()
        .filter_pinned_switch()
        .expect("pinned sw");

    assert!(imp_select.selected().is_empty());
    assert_eq!(widget_ref(&h).config_ref().importances, ImportanceMask::ALL);
    assert!(find_clear_button_in_trigger(&h, imp_select.root()).is_none());

    h.click_node(imp_select.root());
    h.pump_until_idle(40);
    assert!(imp_select.is_open());
    let imp_listbox = find_open_listbox_panel(&h);

    for idx in 0..3usize {
        let lbl = localized_importance(ImportanceMask::DISPLAY_ORDER[idx], &tr);
        click_listbox_option_by_label(&mut h, imp_listbox, lbl.as_str());
    }
    assert_eq!(imp_select.selected(), vec![0, 1, 2]);
    assert!(
        !widget_ref(&h)
            .config_ref()
            .importances
            .contains(CalendarImportance::Unspecified)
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

    let last_imp_lbl = localized_importance(ImportanceMask::DISPLAY_ORDER[3], &tr);
    click_listbox_option_by_label(&mut h, imp_listbox, last_imp_lbl.as_str());
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().importances, ImportanceMask::ALL);
    assert!(imp_select.selected().is_empty());
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    assert!(find_clear_button_in_trigger(&h, imp_select.root()).is_none());
    assert_eq!(
        h.window().visual_style(filter_btn).unwrap().background,
        control_bg
    );

    for idx in 0..2usize {
        let lbl = localized_importance(ImportanceMask::DISPLAY_ORDER[idx], &tr);
        click_listbox_option_by_label(&mut h, imp_listbox, lbl.as_str());
    }
    assert_eq!(imp_select.selected(), vec![0, 1]);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!imp_select.is_open());
    assert!(widget_ref(&h).view().is_filter_popover_open());

    let imp_clear = find_clear_button_in_trigger(&h, imp_select.root()).expect("imp clear btn");
    h.click_node(imp_clear);
    h.pump_until_idle(40);
    assert!(imp_select.selected().is_empty());
    assert_eq!(widget_ref(&h).config_ref().importances, ImportanceMask::ALL);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);

    h.click_node(cat_select.root());
    h.pump_until_idle(40);
    assert!(cat_select.is_open());
    let cat_listbox = find_open_listbox_panel(&h);

    for idx in 0..13usize {
        let lbl = localized_category(CalendarCategory::ALL[idx], &tr);
        click_listbox_option_by_label(&mut h, cat_listbox, lbl.as_str());
    }
    assert_eq!(cat_select.selected().len(), 13);
    assert_ne!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);

    let last_cat_lbl = localized_category(CalendarCategory::ALL[13], &tr);
    click_listbox_option_by_label(&mut h, cat_listbox, last_cat_lbl.as_str());
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert!(cat_select.selected().is_empty());
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    assert!(find_clear_button_in_trigger(&h, cat_select.root()).is_none());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!cat_select.is_open());
    h.click_node(cat_select.root());
    h.pump_until_idle(40);
    let cat_listbox2 = find_open_listbox_panel(&h);
    for cat in [CalendarCategory::Inflation, CalendarCategory::Employment] {
        let lbl = localized_category(cat, &tr);
        click_listbox_option_by_label(&mut h, cat_listbox2, lbl.as_str());
    }
    assert_eq!(cat_select.selected().len(), 2);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!cat_select.is_open());

    let cat_clear = find_clear_button_in_trigger(&h, cat_select.root()).expect("cat clear btn");
    h.click_node(cat_clear);
    h.pump_until_idle(40);
    assert!(cat_select.selected().is_empty());
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);

    let us_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop)
                && n.text.as_deref() == Some("US only")
        })
        .expect("US only btn")
        .id;
    h.click_node(us_btn);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().countries,
        vec![SmolStr::new_static("US")]
    );
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    let matched_after_us = widget_ref(&h).engine().matched_events;
    reset_cal_render_counters();

    for _ in 0..3 {
        h.click_node(us_btn);
        h.pump_until_idle(40);
        assert_eq!(
            widget_ref(&h).config_ref().countries,
            vec![SmolStr::new_static("US")]
        );
        assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
        assert_eq!(widget_ref(&h).engine().matched_events, matched_after_us);
    }
    assert_eq!(cal_render_counters().filter_popover_opens, 0);

    h.click_node(imp_select.root());
    h.pump_until_idle(40);
    let imp_lb2 = find_open_listbox_panel(&h);
    click_listbox_option_by_label(
        &mut h,
        imp_lb2,
        localized_importance(CalendarImportance::High, &tr).as_str(),
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    h.click_node(cat_select.root());
    h.pump_until_idle(40);
    let cat_lb3 = find_open_listbox_panel(&h);
    click_listbox_option_by_label(
        &mut h,
        cat_lb3,
        localized_category(CalendarCategory::Inflation, &tr).as_str(),
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    h.click_node(upcoming_sw);
    h.pump_until_idle(80);
    h.click_node(pinned_sw);
    h.pump_until_idle(80);

    assert_ne!(widget_ref(&h).config_ref().importances, ImportanceMask::ALL);
    assert!(!widget_ref(&h).config_ref().countries.is_empty());
    assert_ne!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert!(widget_ref(&h).config_ref().upcoming_only);
    assert!(widget_ref(&h).config_ref().pinned_only);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 5);

    h.click_text("Reset all");
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).config_ref().importances, ImportanceMask::ALL);
    assert!(widget_ref(&h).config_ref().countries.is_empty());
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert!(!widget_ref(&h).config_ref().upcoming_only);
    assert!(!widget_ref(&h).config_ref().pinned_only);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    assert!(imp_select.selected().is_empty());
    assert!(country_combo.selected().is_empty());
    assert!(cat_select.selected().is_empty());
    assert_eq!(
        h.window().visual_style(filter_btn).unwrap().background,
        control_bg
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
fn probe_toolbar_two_tier_hysteresis_zero_overlap_and_collapsed_locale_sync() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let custom_from = add_days_clamped(today, -30);
    let custom_to = add_days_clamped(today, -24);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_cpi", today, Some(13 * 3_600), "US Core CPI").build(),
            EventBuilder::new("ev_gdp", today, Some(14 * 3_600), "EU GDP").build(),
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

    let search_txt = widget_ref(&h).view().search_input().text_node();
    h.click_node(search_txt);
    h.pump_frames(4, 16.6);
    h.type_text("cpi");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(widget_ref(&h).engine().matched_events, 1);

    let panel_w = widget_ref(&h).view().measure_panel_width(h.window());
    let pane_chrome = (1080.0 - panel_w).max(0.0);
    let target_win_for_tb = |tw: f32| tw + pane_chrome;

    let toolbar_root = widget_ref(&h).view().toolbar_root_node();
    let date_btn = widget_ref(&h).view().date_btn_node();
    let search_root = widget_ref(&h).view().search_input().root();
    let filter_btn = widget_ref(&h).view().filter_btn_node();
    let alert_btn = widget_ref(&h).view().alert_btn_node();

    let assert_toolbar_bounds = |harness: &WidgetHarness, tag: &str| {
        let tr = harness.rect_of(toolbar_root);
        let dr = harness.rect_of(date_btn);
        let sr = harness.rect_of(search_root);
        let fr = harness.rect_of(filter_btn);
        let ar = harness.rect_of(alert_btn);
        assert!(
            dr.origin.x.value() + dr.size.width.value() <= sr.origin.x.value() + 0.5,
            "date_btn overlapped search_root ({tag}): dr={dr:?} sr={sr:?}"
        );
        assert!(
            sr.origin.x.value() + sr.size.width.value() <= fr.origin.x.value() + 0.5,
            "search_root overlapped filter_btn ({tag}): sr={sr:?} fr={fr:?}"
        );
        assert!(
            fr.origin.x.value() + fr.size.width.value() <= ar.origin.x.value() + 0.5,
            "filter_btn overlapped alert_btn ({tag}): fr={fr:?} ar={ar:?}"
        );
        assert!(
            ar.origin.x.value() + ar.size.width.value()
                <= tr.origin.x.value() + tr.size.width.value() + 1.5,
            "alert_btn overflowed toolbar ({tag}): ar={ar:?} tr={tr:?}"
        );
        assert_no_visible_text_overlap(harness.window());
    };

    for (tw, expected, tag) in [
        (256.0_f32, ToolbarLayoutTier::FullDate, "preset_0_enter_256"),
        (255.0, ToolbarLayoutTier::IconDate, "preset_0_drop_255"),
        (263.0, ToolbarLayoutTier::IconDate, "preset_0_deadband_263"),
        (264.0, ToolbarLayoutTier::FullDate, "preset_0_recover_264"),
    ] {
        h.resize(target_win_for_tb(tw), 720.0);
        h.pump_until_idle(40);
        assert_eq!(widget_ref(&h).view().toolbar_tier(), expected, "{tag}");
        assert_toolbar_bounds(&h, tag);
        assert_eq!(h.window().focused_node(), Some(search_txt));
        assert_eq!(
            widget_ref(&h).view().search_input().value(h.window()),
            "cpi"
        );
    }

    h.resize(1080.0, 720.0);
    h.pump_until_idle(40);
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let upcoming_sw = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming switch");
    h.click_node(upcoming_sw);
    h.pump_until_idle(60);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(widget_ref(&h).config_ref().active_filter_count() > 0);

    for (tw, expected, tag) in [
        (272.0_f32, ToolbarLayoutTier::FullDate, "preset_1_enter_272"),
        (271.0, ToolbarLayoutTier::IconDate, "preset_1_drop_271"),
        (279.0, ToolbarLayoutTier::IconDate, "preset_1_deadband_279"),
        (280.0, ToolbarLayoutTier::FullDate, "preset_1_recover_280"),
    ] {
        h.resize(target_win_for_tb(tw), 720.0);
        h.pump_until_idle(40);
        assert_eq!(widget_ref(&h).view().toolbar_tier(), expected, "{tag}");
        assert_toolbar_bounds(&h, tag);
    }

    h.resize(1080.0, 720.0);
    h.pump_until_idle(40);
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let upcoming_sw2 = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming switch 2");
    h.click_node(upcoming_sw2);
    h.pump_until_idle(60);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);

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
    h.pump_until(Duration::from_secs(3), |harness| {
        !widget_ref(harness).engine().active_is_live
    });
    h.pump_until_idle(40);

    for (tw, expected, tag) in [
        (344.0_f32, ToolbarLayoutTier::FullDate, "custom_0_enter_344"),
        (343.0, ToolbarLayoutTier::IconDate, "custom_0_drop_343"),
        (351.0, ToolbarLayoutTier::IconDate, "custom_0_deadband_351"),
        (352.0, ToolbarLayoutTier::FullDate, "custom_0_recover_352"),
    ] {
        h.resize(target_win_for_tb(tw), 720.0);
        h.pump_until_idle(40);
        assert_eq!(widget_ref(&h).view().toolbar_tier(), expected, "{tag}");
        assert_toolbar_bounds(&h, tag);
    }

    h.resize(1080.0, 720.0);
    h.pump_until_idle(40);
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    let upcoming_sw3 = widget_ref(&h)
        .view()
        .filter_upcoming_switch()
        .expect("upcoming switch 3");
    h.click_node(upcoming_sw3);
    h.pump_until_idle(60);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(widget_ref(&h).config_ref().active_filter_count() > 0);

    for (tw, expected, tag) in [
        (360.0_f32, ToolbarLayoutTier::FullDate, "custom_1_enter_360"),
        (359.0, ToolbarLayoutTier::IconDate, "custom_1_drop_359"),
        (367.0, ToolbarLayoutTier::IconDate, "custom_1_deadband_367"),
        (368.0, ToolbarLayoutTier::FullDate, "custom_1_recover_368"),
    ] {
        h.resize(target_win_for_tb(tw), 720.0);
        h.pump_until_idle(40);
        assert_eq!(widget_ref(&h).view().toolbar_tier(), expected, "{tag}");
        assert_toolbar_bounds(&h, tag);
    }

    for (tw, tag) in [(240.0_f32, "stress_240"), (170.0, "stress_170")] {
        h.resize(target_win_for_tb(tw), 720.0);
        h.pump_until_idle(40);
        assert_eq!(
            widget_ref(&h).view().toolbar_tier(),
            ToolbarLayoutTier::IconDate,
            "{tag}"
        );
        assert_toolbar_bounds(&h, tag);
    }

    h.resize(target_win_for_tb(320.0), 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        h.window().tooltip(date_btn),
        Some("2026-04-13 To 2026-04-19")
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::IconDate
    );
    let collapsed_r = h.rect_of(date_btn);
    assert!((collapsed_r.size.width.value() - 24.0).abs() <= 0.5);
    assert!((collapsed_r.size.height.value() - 24.0).abs() <= 0.5);
    assert_eq!(
        h.window().tooltip(date_btn),
        Some("2026-04-13 至 2026-04-19")
    );
    assert_eq!(
        h.window().a11y_label(date_btn),
        Some("2026-04-13 至 2026-04-19")
    );

    h.resize(1080.0, 720.0);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().toolbar_tier(),
        ToolbarLayoutTier::FullDate
    );
    let expanded_texts: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant(h.window(), n.id, date_btn))
        .filter_map(|n| n.text)
        .filter(|t| !t.trim().is_empty())
        .collect();
    assert_eq!(expanded_texts, vec!["2026-04-13 至 2026-04-19".to_string()]);
    assert_no_visible_text_overlap(h.window());
}

#[test]
fn probe_docked_inflight_rpc_cancel_on_shrink_and_exact_800px_boundary() {
    use std::sync::Mutex;

    use kytrix_model::{
        domains::{
            CryptoEtfSnapshot, EconomicCalendarDetail, EconomicCalendarRange, FearAndGreedSnapshot,
            MarketIndexEvent, MarketIndicesCatalog, NewsEvent, WalletChain, WalletSelection,
            WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XUserProfile,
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
        fn subscribe_news(
            &self,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<NewsEvent>, KytrixError>,
        > {
            self.hub.subscribe_news()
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
        fn resolve_x_handle(
            &self,
            _: SmolStr,
        ) -> data_core::download::BoxFuture<'_, Result<XUserProfile, KytrixError>> {
            self.hub.resolve_x_handle(SmolStr::default())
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

fn find_scroll_viewport_ancestor(window: &ui::app::Window, mut node: NodeId) -> NodeId {
    while let Some(parent) = window.parent(node) {
        if window.scroll_max_offset(parent).y.0 > 0.0 {
            return parent;
        }
        node = parent;
    }
    panic!("no scroll viewport ancestor found");
}

fn find_modal_chart_hover_card(h: &WidgetHarness, modal_panel: NodeId) -> Option<NodeId> {
    let modal_container = h.window().parent(modal_panel)?;
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.parent == Some(h.window().portal_root())
                && h.window().node_motion(n.id).opacity.unwrap_or(1.0) > 0.01
                && n.id != modal_container
        })
        .map(|n| n.id)
}

#[test]
fn probe_chart_hover_burst_cross_point_nan_oob_docked_and_modal() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_burst", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_burst"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_burst",
        make_detail("ev_burst", Some("ser_burst"), today, 24),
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

    let slot = find_slot_for_event(&h, "ev_burst");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    let (sx, sy, sw, sh) = visual_rect_in_slot(&h, slot, sr);
    h.click(sx + sw * 0.5, sy + sh * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).docked_inspector_open()
            && widget_ref(harness)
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
        24
    );

    let (plot_box, crosshair_node, pt0_x, pt1_x, pt_mid_x, pt_last_x) = {
        let insp = widget_ref(&h).view().dock_inspector();
        (
            insp.plot_box_node(),
            insp.crosshair_chart_node(),
            insp.chart_point_x(0).expect("pt0"),
            insp.chart_point_x(1).expect("pt1"),
            insp.chart_point_x(12).expect("pt12"),
            insp.chart_point_x(23).expect("pt23"),
        )
    };
    let pr = h.rect_of(plot_box);
    let burst_x = pr.origin.x.value() + pt1_x;
    let base_y = pr.origin.y.value() + 24.0;
    h.hover(burst_x, base_y);
    h.pump_until_idle(20);

    let card_root = widget_ref(&h)
        .view()
        .dock_inspector()
        .chart_hover_card_root()
        .expect("chart hover card");
    let builds_before = widget_ref(&h).view().dock_inspector().chart_build_count();
    let base_nodes = h.dom_nodes().len();
    let batch_rebuilds_before = h.headless.batch_rebuilds(h.win);
    EconomicCalendarWidget::reset_render_counters();

    for step in 1..=50usize {
        let dx = ((step % 5) as f32 - 2.0) * 0.7;
        let dy = ((step % 15) as f32) * 7.5;
        let px_x = burst_x + dx;
        let px_y = base_y + dy;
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
            "docked burst step {step} expected pure motion_only_update: layout={} paint={} motion={}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update
        );
        let vr = h.visual_rect_of(card_root);
        assert!((vr.origin.y.value() - px_y).abs() <= 1.0);
    }
    assert_eq!(h.headless.batch_rebuilds(h.win) - batch_rebuilds_before, 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(
        widget_ref(&h).view().dock_inspector().chart_build_count(),
        builds_before
    );

    for (idx, pt_x, cy_off) in [
        (0usize, pt0_x, 40.0_f32),
        (23, pt_last_x, 80.0),
        (12, pt_mid_x, 55.0),
        (23, pt_last_x, 95.0),
        (0, pt0_x, 30.0),
    ] {
        let cx = pr.origin.x.value() + pt_x;
        let cy = pr.origin.y.value() + cy_off;
        h.hover(cx, cy);
        h.pump_until_idle(20);
        assert!(
            widget_ref(&h)
                .view()
                .dock_inspector()
                .chart_hover_card_root()
                .is_some(),
            "cross-point jump idx={idx} hid card"
        );
        let ch = h.window().chart_content(crosshair_node).expect("crosshair");
        assert!(!ch.layers.is_empty());
        let vr = h.visual_rect_of(card_root);
        assert!((vr.origin.y.value() - cy).abs() <= 1.0);
        if idx == 23 {
            assert!(vr.origin.x.value() + vr.size.width.value() <= cx - 12.0 + 1.0);
        }
    }

    for invalid_pos in [
        LogicalPoint::new(px(f32::NAN), px(base_y)),
        LogicalPoint::new(px(burst_x), px(f32::NAN)),
        LogicalPoint::new(px(f32::INFINITY), px(f32::NEG_INFINITY)),
        LogicalPoint::new(px(-500.0), px(-500.0)),
        LogicalPoint::new(px(9000.0), px(9000.0)),
        LogicalPoint::new(px(burst_x), px(pr.origin.y.value() - 12.0)),
        LogicalPoint::new(
            px(burst_x),
            px(pr.origin.y.value() + pr.size.height.value() + 12.0),
        ),
    ] {
        h.hover(burst_x, base_y + 20.0);
        h.pump_until_idle(20);
        assert!(
            widget_ref(&h)
                .view()
                .dock_inspector()
                .chart_hover_card_root()
                .is_some()
        );
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: invalid_pos,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_until_idle(20);
        assert!(
            widget_ref(&h)
                .view()
                .dock_inspector()
                .chart_hover_card_root()
                .is_none(),
            "invalid/OOB pointer {invalid_pos:?} did not clear chart hover card"
        );
        assert!(
            h.window()
                .chart_content(crosshair_node)
                .expect("crosshair")
                .layers
                .is_empty(),
            "invalid/OOB pointer {invalid_pos:?} did not clear crosshair"
        );
    }

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    h.resize(700.0, 620.0);
    h.pump_until_idle(40);
    let m_slot = find_slot_for_event(&h, "ev_burst");
    let m_sr = widget_ref(&h).view().row_slot_root(m_slot).expect("m_slot");
    let (mx, my, mw, mh) = visual_rect_in_slot(&h, m_slot, m_sr);
    h.click(mx + mw * 0.5, my + mh * 0.5);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).is_modal_inspector_open()
    });
    h.pump_until_idle(40);

    let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
    let (_, modal_plot) = find_modal_chart_and_plot(&h, modal_panel);
    let modal_crosshair = h.window().children(modal_plot)[1];
    let mpr = h.window().node_screen_rect(modal_plot);
    let m_burst_x = mpr.origin.x.value() + mpr.size.width.value() * 0.2;
    let m_base_y = mpr.origin.y.value() + 24.0;
    h.hover(m_burst_x, m_base_y);
    h.pump_until_idle(20);
    let modal_card = find_modal_chart_hover_card(&h, modal_panel).expect("modal card");
    let m_rebuilds_before = h.headless.batch_rebuilds(h.win);
    for step in 1..=30usize {
        let cy = m_base_y + ((step % 12) as f32) * 8.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(m_burst_x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout && !out.did_paint && out.motion_only_update);
        assert!((h.visual_rect_of(modal_card).origin.y.value() - cy).abs() <= 1.0);
    }
    assert_eq!(h.headless.batch_rebuilds(h.win) - m_rebuilds_before, 0);

    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(f32::NAN), px(f32::INFINITY)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    assert!(find_modal_chart_hover_card(&h, modal_panel).is_none());
    assert!(
        h.window()
            .chart_content(modal_crosshair)
            .expect("modal crosshair")
            .layers
            .is_empty()
    );
}

#[test]
fn probe_inspector_scroll_drag_set_offset_wheel_and_modal_reopen_no_leak() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: vec![
            EventBuilder::new("ev_scr", today, Some(13 * 3_600), "US Core CPI")
                .series(Some("ser_scr"))
                .actual(Some(metric("3.2%", Some(3.2), Some("%"))))
                .build(),
        ],
        updated_at_ms: now,
    }));
    seed_detail(
        &hub,
        "ser_scr",
        make_detail("ev_scr", Some("ser_scr"), today, 36),
    );
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (1100.0, 480.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot = find_slot_for_event(&h, "ev_scr");
    let sr = widget_ref(&h).view().row_slot_root(slot).expect("slot");
    let (sx, sy, sw, sh) = visual_rect_in_slot(&h, slot, sr);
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

    let (plot_box, crosshair_node, pt0_x) = {
        let insp = widget_ref(&h).view().dock_inspector();
        (
            insp.plot_box_node(),
            insp.crosshair_chart_node(),
            insp.chart_point_x(0).expect("pt0"),
        )
    };
    let dock_vp = find_scroll_viewport_ancestor(h.window(), plot_box);
    let dock_sa_outer = h.window().parent(dock_vp).expect("dock scroll outer");
    let dock_hit_target = h.window().children(dock_sa_outer)[2];
    assert!(h.window().scroll_max_offset(dock_vp).y.0 > 20.0);

    let pr = h.window().node_screen_rect(plot_box);
    let hx = pr.origin.x.value() + pt0_x;
    let hy = pr.origin.y.value() + 36.0;
    h.hover(hx, hy);
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );

    h.wheel_px(hx, hy, 0.0, 60.0, Modifiers::empty());
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_none()
    );
    assert!(
        h.window()
            .chart_content(crosshair_node)
            .expect("dock crosshair after wheel")
            .layers
            .is_empty()
    );
    h.pump_until_idle(80);

    let pr_after_wheel = h.window().node_screen_rect(plot_box);
    h.hover(
        pr_after_wheel.origin.x.value() + pt0_x,
        pr_after_wheel.origin.y.value() + 36.0,
    );
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );

    let hit_m = h.window().node_motion(dock_hit_target);
    let sb_x = hit_m.rect_x.expect("hit rect_x") + hit_m.rect_w.expect("hit rect_w") * 0.5;
    let sb_y =
        hit_m.rect_y.expect("hit rect_y") + (hit_m.rect_h.expect("hit rect_h") * 0.5).max(8.0);
    let scroll_before_drag = h.window().scroll_offset(dock_vp).y.0;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sb_x), px(sb_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sb_x), px(sb_y + 40.0)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sb_x), px(sb_y + 40.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    let scroll_after_drag = h.window().scroll_offset(dock_vp).y.0;
    assert!(scroll_after_drag > scroll_before_drag + 1.0);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_none(),
        "docked scrollbar drag did not clear chart hover card"
    );
    assert!(
        h.window()
            .chart_content(crosshair_node)
            .expect("dock crosshair after drag")
            .layers
            .is_empty()
    );
    h.pump_until_idle(80);

    let pr_after_drag = h.window().node_screen_rect(plot_box);
    h.hover(
        pr_after_drag.origin.x.value() + pt0_x,
        pr_after_drag.origin.y.value() + 36.0,
    );
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.set_scroll_offset(dock_vp, LogicalPoint::new(px(0.0), px(0.0))));
    }
    h.pump_frame(16.6);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_none(),
        "docked programmatic set_scroll_offset did not clear chart hover card"
    );
    assert!(
        h.window()
            .chart_content(crosshair_node)
            .expect("dock crosshair after set_scroll_offset")
            .layers
            .is_empty()
    );
    h.pump_until_idle(80);

    let pr_reset = h.window().node_screen_rect(plot_box);
    h.hover(
        pr_reset.origin.x.value() + pt0_x,
        pr_reset.origin.y.value() + 36.0,
    );
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .dock_inspector()
            .chart_hover_card_root()
            .is_some()
    );
    {
        let list_stage = widget_ref(&h).view().list_stage_node();
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(win.focus_node(list_stage, false));
    }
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

    let slot_reopen = find_slot_for_event(&h, "ev_scr");
    let sr_reopen = widget_ref(&h)
        .view()
        .row_slot_root(slot_reopen)
        .expect("slot");
    let (rx, ry, rw, rh) = visual_rect_in_slot(&h, slot_reopen, sr_reopen);
    h.click(rx + rw * 0.5, ry + rh * 0.5);
    h.pump_until_idle(40);
    let pr_reopen = h.window().node_screen_rect(plot_box);
    h.hover(
        pr_reopen.origin.x.value() + pt0_x,
        pr_reopen.origin.y.value() + 36.0,
    );
    h.pump_until_idle(20);
    let dock_card = widget_ref(&h)
        .view()
        .dock_inspector()
        .chart_hover_card_root()
        .expect("dock card");
    h.resize(790.0, 480.0);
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
        h.window().node_motion(dock_card).opacity.unwrap_or(1.0),
        0.0
    );

    h.resize(700.0, 460.0);
    h.pump_until_idle(40);
    let baseline_nodes = h.dom_nodes().len();

    for cycle in 0..15usize {
        let m_slot = find_slot_for_event(&h, "ev_scr");
        let m_sr = widget_ref(&h).view().row_slot_root(m_slot).expect("m_slot");
        let (mx, my, mw, mh) = visual_rect_in_slot(&h, m_slot, m_sr);
        h.click(mx + mw * 0.5, my + mh * 0.5);
        h.pump_until(Duration::from_secs(3), |harness| {
            widget_ref(harness).is_modal_inspector_open()
        });
        h.pump_until_idle(40);

        let modal_panel = widget_ref(&h).modal_root_node().expect("modal panel");
        let (_, modal_plot) = find_modal_chart_and_plot(&h, modal_panel);
        let modal_crosshair = h.window().children(modal_plot)[1];
        let modal_vp = find_scroll_viewport_ancestor(h.window(), modal_plot);
        let modal_sa_outer = h.window().parent(modal_vp).expect("modal scroll outer");
        let modal_hit_target = h.window().children(modal_sa_outer)[2];

        let mpr = h.window().node_screen_rect(modal_plot);
        let mhx = mpr.origin.x.value() + mpr.size.width.value() * 0.25;
        let mhy = mpr.origin.y.value() + 30.0;
        h.hover(mhx, mhy);
        h.pump_until_idle(20);
        assert!(find_modal_chart_hover_card(&h, modal_panel).is_some());

        match cycle % 3 {
            0 => {
                h.wheel_px(mhx, mhy, 0.0, 50.0, Modifiers::empty());
            }
            1 => {
                let m_hit_m = h.window().node_motion(modal_hit_target);
                let msb_x = m_hit_m.rect_x.expect("m hit rect_x")
                    + m_hit_m.rect_w.expect("m hit rect_w") * 0.5;
                let msb_y = m_hit_m.rect_y.expect("m hit rect_y")
                    + (m_hit_m.rect_h.expect("m hit rect_h") * 0.5).max(8.0);
                h.headless.inject_input(
                    h.win,
                    InputKind::PointerDown {
                        position: LogicalPoint::new(px(msb_x), px(msb_y)),
                        button: PointerButton::Primary,
                        modifiers: Modifiers::empty(),
                    },
                );
                h.pump_frame(16.6);
                h.headless.inject_input(
                    h.win,
                    InputKind::PointerMove {
                        position: LogicalPoint::new(px(msb_x), px(msb_y + 36.0)),
                        modifiers: Modifiers::empty(),
                    },
                );
                h.pump_frame(16.6);
                h.headless.inject_input(
                    h.win,
                    InputKind::PointerUp {
                        position: LogicalPoint::new(px(msb_x), px(msb_y + 36.0)),
                        button: PointerButton::Primary,
                        modifiers: Modifiers::empty(),
                    },
                );
                h.pump_frame(16.6);
            }
            _ => {
                let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
                assert!(win.set_scroll_offset(modal_vp, LogicalPoint::new(px(0.0), px(48.0))));
                let _ = win;
                h.pump_frame(16.6);
            }
        }

        assert!(
            find_modal_chart_hover_card(&h, modal_panel).is_none(),
            "cycle {cycle} did not hide modal chart hover card on scroll"
        );
        assert!(
            h.window()
                .chart_content(modal_crosshair)
                .expect("modal crosshair")
                .layers
                .is_empty(),
            "cycle {cycle} did not clear modal crosshair on scroll"
        );
        h.pump_until_idle(80);

        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(80);
        assert!(!widget_ref(&h).is_modal_inspector_open());
        assert_eq!(h.window().open_overlay_count(), 0);
        assert_eq!(
            h.dom_nodes().len(),
            baseline_nodes,
            "node leak after modal cycle {cycle}"
        );
    }
}

#[test]
fn probe_row_hover_rc_cell_sync_countdown_tall_short_same_xy_scroll_rehover() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let long_name = "Very Long Wrapped Economic Indicator Title That Forces Multiple Lines Inside The Row Hover Card";
    let mut initial_events = vec![
        EventBuilder::new("ev_short_1", today, Some(12 * 3_600 + 180), "US Core CPI")
            .country("US", Some("USD"))
            .category(CalendarCategory::Inflation)
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_tall", today, Some(12 * 3_600 + 300), long_name)
            .country("EU", Some("EUR"))
            .category(CalendarCategory::Unspecified)
            .importance(CalendarImportance::Medium)
            .build(),
        EventBuilder::new("ev_short_2", today, Some(12 * 3_600 + 420), "US Payrolls")
            .country("US", Some("USD"))
            .category(CalendarCategory::Employment)
            .importance(CalendarImportance::High)
            .build(),
    ];
    for extra in 0..12usize {
        initial_events.push(
            EventBuilder::new(
                &format!("ev_extra_{extra}"),
                today,
                Some(12 * 3_600 + 600 + (extra as u32) * 60),
                &format!("Filler Event {extra}"),
            )
            .build(),
        );
    }
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: initial_events,
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        sound,
        EconomicCalendarConfig::default(),
        (960.0, 320.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot1 = find_slot_for_event(&h, "ev_short_1");
    let sr1 = widget_ref(&h).view().row_slot_root(slot1).expect("sr1");
    let (x1, y1, w1, h1) = visual_rect_in_slot(&h, slot1, sr1);
    let cursor_x1 = x1 + w1 * 0.25;
    let cursor_y1 = y1 + h1 * 0.5;
    h.hover(cursor_x1, cursor_y1);
    h.pump_until_idle(20);

    let (card_root, title_node, _, _, _, _, _, _) = widget_ref(&h).view().row_hover_card_nodes();
    assert_eq!(widget_ref(&h).view().row_hover_card_root(), Some(card_root));
    let r_short_1 = h.visual_rect_of(card_root);
    assert!((r_short_1.origin.x.value() - (cursor_x1 + 12.0)).abs() <= 1.0);
    let short_h = r_short_1.size.height.value();

    let follow_x = cursor_x1 + 44.0;
    let follow_y = cursor_y1 + 2.0;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(follow_x), px(follow_y)),
            modifiers: Modifiers::empty(),
        },
    );
    let follow_out = h.pump_frame(16.6);
    assert!(!follow_out.did_layout && !follow_out.did_paint && follow_out.motion_only_update);
    let r_follow = h.visual_rect_of(card_root);
    assert!((r_follow.origin.x.value() - (follow_x + 12.0)).abs() <= 1.0);
    let expected_follow_y = follow_y.min(320.0 - 8.0 - short_h);
    assert!((r_follow.origin.y.value() - expected_follow_y).abs() <= 1.0);

    clock.advance_ms(1_000);
    h.pump_frame(16.6);
    assert!(h.dom_nodes().into_iter().any(|n| n.visible
        && is_descendant(h.window(), n.id, card_root)
        && n.text.as_deref() == Some("In 00:02:59")));
    let follow_after_tick_x = follow_x + 28.0;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(follow_after_tick_x), px(follow_y)),
            modifiers: Modifiers::empty(),
        },
    );
    let tick_follow_out = h.pump_frame(16.6);
    assert!(
        !tick_follow_out.did_layout
            && !tick_follow_out.did_paint
            && tick_follow_out.motion_only_update
    );
    assert!(
        (h.visual_rect_of(card_root).origin.x.value() - (follow_after_tick_x + 12.0)).abs() <= 1.0
    );

    let slot_tall = find_slot_for_event(&h, "ev_tall");
    let sr_tall = widget_ref(&h)
        .view()
        .row_slot_root(slot_tall)
        .expect("sr_tall");
    let (xt, yt, wt, ht) = visual_rect_in_slot(&h, slot_tall, sr_tall);
    let tall_cursor_x = xt + wt * 0.25;
    let tall_cursor_y = yt + ht * 0.5;
    h.hover(tall_cursor_x, tall_cursor_y);
    h.pump_until_idle(40);
    assert_no_visible_text_overlap(h.window());
    let r_tall = h.visual_rect_of(card_root);
    assert!(r_tall.size.height.value() > short_h + 12.0);
    assert!(r_tall.origin.y.value() + r_tall.size.height.value() <= 320.0 - 8.0 + 0.5);

    let mut updated_events = vec![
        EventBuilder::new("ev_short_1", today, Some(12 * 3_600 + 180), "US Core CPI")
            .country("US", Some("USD"))
            .category(CalendarCategory::Inflation)
            .importance(CalendarImportance::High)
            .build(),
        EventBuilder::new("ev_short_2", today, Some(12 * 3_600 + 300), "US Payrolls")
            .country("US", Some("USD"))
            .category(CalendarCategory::Employment)
            .importance(CalendarImportance::High)
            .build(),
    ];
    for extra in 0..12usize {
        updated_events.push(
            EventBuilder::new(
                &format!("ev_extra_{extra}"),
                today,
                Some(12 * 3_600 + 600 + (extra as u32) * 60),
                &format!("Filler Event {extra}"),
            )
            .build(),
        );
    }
    push_live_snapshot(
        &hub,
        EconomicCalendarSnapshot {
            window_start: ws,
            window_end: we,
            events: updated_events,
            updated_at_ms: ts(now.as_i64() + 2_000),
        },
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.window().text(title_node) == Some("US Payrolls (May)")
    });
    h.pump_until_idle(40);
    assert_no_visible_text_overlap(h.window());
    let r_shrunk_same_xy = h.visual_rect_of(card_root);
    assert!((r_shrunk_same_xy.size.height.value() - short_h).abs() <= 2.0);
    assert!(r_shrunk_same_xy.origin.y.value() > r_tall.origin.y.value() + 10.0);
    assert!((r_shrunk_same_xy.origin.x.value() - (tall_cursor_x + 12.0)).abs() <= 1.0);
    assert!(
        r_shrunk_same_xy.origin.y.value() + r_shrunk_same_xy.size.height.value()
            <= 320.0 - 8.0 + 0.5
    );

    let re_follow_x = tall_cursor_x + 36.0;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(re_follow_x), px(tall_cursor_y)),
            modifiers: Modifiers::empty(),
        },
    );
    let post_shrink_follow = h.pump_frame(16.6);
    assert!(
        !post_shrink_follow.did_layout
            && !post_shrink_follow.did_paint
            && post_shrink_follow.motion_only_update
    );
    assert!((h.visual_rect_of(card_root).origin.x.value() - (re_follow_x + 12.0)).abs() <= 1.0);

    h.wheel_px(re_follow_x, tall_cursor_y, 0.0, 20.0, Modifiers::empty());
    assert!(widget_ref(&h).view().row_hover_card_root().is_none());
    assert_eq!(
        h.window().node_motion(card_root).opacity.unwrap_or(1.0),
        0.0
    );

    h.hover(re_follow_x + 16.0, tall_cursor_y);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).view().row_hover_card_root(), Some(card_root));
    let r_rehover = h.visual_rect_of(card_root);
    assert!((r_rehover.origin.x.value() - (re_follow_x + 28.0)).abs() <= 1.0);
}

#[test]
fn probe_narrow_to_wide_diagonal_resize_with_24px_height_gain_preserves_true_viewport() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: make_4k_events(today),
        updated_at_ms: now,
    }));
    let clock = Arc::new(ManualCalendarClock::new(now));
    let sound = make_test_audio_hub();
    let mut h = make_calendar_harness(
        hub,
        clock,
        sound,
        EconomicCalendarConfig::default(),
        (320.0, 700.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let view = widget_ref(&h).view();
    assert_eq!(view.list_tier(), ListWidthTier::Narrow);
    assert_eq!(view.toolbar_tier(), ToolbarLayoutTier::FullDate);
    let (hdr_actual, _, _, _) = view.header_cell_nodes();
    let header_row = h.window().parent(hdr_actual).expect("header_row");
    assert_eq!(h.rect_of(header_row).size.height.value(), 0.0);

    let list_stage = view.list_stage_node();
    let narrow_list_h = h.rect_of(list_stage).size.height.value();
    assert!(narrow_list_h > 400.0);

    h.resize(960.0, 724.0);
    h.pump_until_idle(40);

    let view_after = widget_ref(&h).view();
    assert_eq!(view_after.list_tier(), ListWidthTier::Wide);
    assert_eq!(view_after.toolbar_tier(), ToolbarLayoutTier::FullDate);

    let hdr_h = h.rect_of(header_row).size.height.value();
    assert!((hdr_h - 24.0).abs() <= 0.5, "hdr_h={hdr_h}");

    let (_, measured_h, screen_rect) = view_after.measure_list_viewport(h.window());
    let true_h = h.window().node_screen_rect(list_stage).size.height.value();
    assert!(
        (measured_h - true_h).abs() <= 0.5,
        "measured_h={measured_h} true_h={true_h}"
    );
    assert!(
        (screen_rect.size.height.value() - true_h).abs() <= 0.5,
        "screen_rect_h={} true_h={true_h}",
        screen_rect.size.height.value()
    );
    assert!(
        (true_h - narrow_list_h).abs() <= 0.5,
        "true_h={true_h} narrow_list_h={narrow_list_h}"
    );
    assert_no_visible_text_overlap(h.window());

    let lr = h.rect_of(list_stage);
    let sx = lr.origin.x.value() + lr.size.width.value() * 0.5;
    let sy = lr.origin.y.value() + lr.size.height.value() * 0.5;
    let initial_scroll = widget_ref(&h).scroll_y();
    h.wheel_px(sx, sy, 0.0, 140.0, Modifiers::empty());
    h.pump_until_idle(80);
    assert!(widget_ref(&h).scroll_y() > initial_scroll + 20.0);
    assert_no_visible_text_overlap(h.window());

    h.wheel_px(sx, sy, 0.0, -70.0, Modifiers::empty());
    h.pump_until_idle(80);
    let (_, post_scroll_measured_h, _) = widget_ref(&h).view().measure_list_viewport(h.window());
    assert!((post_scroll_measured_h - true_h).abs() <= 0.5);
    assert_no_visible_text_overlap(h.window());
    widget::headless::assertions::assert_not_blank(&h.readback());
}

#[test]
fn probe_nested_popover_escape_cascade_and_right_edge_bounds() {
    let today = default_today();
    let now = default_now_ms(today);
    let (ws, we) = week_bounds(today);
    let hub = setup_hub(Some(EconomicCalendarSnapshot {
        window_start: ws,
        window_end: we,
        events: make_4k_events(today),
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
    let alert_btn = widget_ref(&h).view().alert_btn_node();

    for &(vw, vh) in &[(1080.0_f32, 720.0_f32), (420.0, 720.0)] {
        h.resize(vw, vh);
        h.pump_until_idle(40);

        h.click_node(filter_btn);
        h.pump_until_idle(40);
        assert!(widget_ref(&h).view().is_filter_popover_open());
        let f_pop = widget_ref(&h).active_popup_root().expect("filter pop");
        let f_pop_r = h.visual_rect_of(f_pop);
        assert!(f_pop_r.origin.x.value() >= 5.5);
        assert!(f_pop_r.origin.x.value() + f_pop_r.size.width.value() <= vw - 5.5);

        let country_combo = widget_ref(&h)
            .view()
            .filter_country_combo()
            .expect("country combo");
        let c_trig_r = h.visual_rect_of(country_combo.root());
        h.click_node(country_combo.root());
        h.pump_until_idle(40);
        assert!(country_combo.is_open());
        let country_panel = find_open_listbox_panel(&h);
        let cp_r = h.visual_rect_of(country_panel);
        assert!(cp_r.size.width.value() >= 240.0 - 0.5);
        assert!(cp_r.origin.x.value() >= 5.5);
        assert!(cp_r.origin.x.value() + cp_r.size.width.value() <= vw - 5.5);
        assert!(cp_r.origin.y.value() + cp_r.size.height.value() <= vh - 5.5);
        assert!(
            (cp_r.origin.x.value() + cp_r.size.width.value()
                - (c_trig_r.origin.x.value() + c_trig_r.size.width.value()))
            .abs()
                <= 1.5
        );

        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!country_combo.is_open());
        assert!(!has_open_listbox(&h));
        assert!(widget_ref(&h).view().is_filter_popover_open());
        assert!(h.window().has_open_popups());

        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!widget_ref(&h).view().is_filter_popover_open());
        assert!(!h.window().has_open_popups());
        assert_eq!(h.window().focused_node(), Some(filter_btn));

        h.click_node(filter_btn);
        h.pump_until_idle(40);
        let cat_select = widget_ref(&h)
            .view()
            .filter_category_select()
            .expect("cat select");
        let cat_trig_r = h.visual_rect_of(cat_select.root());
        h.click_node(cat_select.root());
        h.pump_until_idle(40);
        assert!(cat_select.is_open());
        let cat_panel = find_open_listbox_panel(&h);
        let cat_r = h.visual_rect_of(cat_panel);
        assert!(cat_r.size.width.value() >= 200.0 - 0.5);
        assert!(cat_r.origin.x.value() >= 5.5);
        assert!(cat_r.origin.x.value() + cat_r.size.width.value() <= vw - 5.5);
        assert!(cat_r.origin.y.value() + cat_r.size.height.value() <= vh - 5.5);
        assert!(
            (cat_r.origin.x.value() + cat_r.size.width.value()
                - (cat_trig_r.origin.x.value() + cat_trig_r.size.width.value()))
            .abs()
                <= 1.5
        );

        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!cat_select.is_open());
        assert!(widget_ref(&h).view().is_filter_popover_open());

        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!widget_ref(&h).view().is_filter_popover_open());
        assert!(!h.window().has_open_popups());
        assert_eq!(h.window().focused_node(), Some(filter_btn));

        h.click_node(alert_btn);
        h.pump_until_idle(40);
        assert!(widget_ref(&h).view().is_alert_popover_open());
        let a_pop = widget_ref(&h).active_popup_root().expect("alert pop");
        let a_pop_r = h.visual_rect_of(a_pop);
        assert!(a_pop_r.origin.x.value() >= 5.5);
        assert!(a_pop_r.origin.x.value() + a_pop_r.size.width.value() <= vw - 5.5);

        let scope_select = widget_ref(&h)
            .view()
            .alert_scope_select()
            .expect("scope select");
        let sc_trig_r = h.visual_rect_of(scope_select.root());
        h.click_node(scope_select.root());
        h.pump_until_idle(40);
        assert!(scope_select.is_open());
        let sc_panel = find_open_listbox_panel(&h);
        let sc_r = h.visual_rect_of(sc_panel);
        assert!(sc_r.size.width.value() >= 216.0 - 0.5);
        assert!(sc_r.origin.x.value() >= 5.5);
        assert!(sc_r.origin.x.value() + sc_r.size.width.value() <= vw - 5.5);
        assert!(sc_r.origin.y.value() + sc_r.size.height.value() <= vh - 5.5);
        assert!(
            (sc_r.origin.x.value() + sc_r.size.width.value()
                - (sc_trig_r.origin.x.value() + sc_trig_r.size.width.value()))
            .abs()
                <= 1.5
        );

        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!scope_select.is_open());
        assert!(!has_open_listbox(&h));
        assert!(widget_ref(&h).view().is_alert_popover_open());

        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(40);
        assert!(!widget_ref(&h).view().is_alert_popover_open());
        assert!(!h.window().has_open_popups());
        assert_eq!(h.window().focused_node(), Some(alert_btn));

        h.click_node(filter_btn);
        h.pump_until_idle(40);
        let imp_select = widget_ref(&h)
            .view()
            .filter_importance_select()
            .expect("imp select");
        h.click_node(imp_select.root());
        h.pump_until_idle(40);
        assert!(imp_select.is_open());

        h.click_node(alert_btn);
        h.pump_until_idle(60);
        assert!(!imp_select.is_open());
        assert!(!widget_ref(&h).view().is_filter_popover_open());
        assert!(!has_open_listbox(&h));
        assert!(!h.window().has_open_popups());

        h.click_node(alert_btn);
        h.pump_until_idle(40);
        assert!(widget_ref(&h).view().is_alert_popover_open());
        let scope_select2 = widget_ref(&h)
            .view()
            .alert_scope_select()
            .expect("scope select 2");
        h.click_node(scope_select2.root());
        h.pump_until_idle(40);
        assert!(scope_select2.is_open());

        h.click_node(filter_btn);
        h.pump_until_idle(60);
        assert!(!scope_select2.is_open());
        assert!(!widget_ref(&h).view().is_alert_popover_open());
        assert!(!has_open_listbox(&h));
        assert!(!h.window().has_open_popups());
    }
}
