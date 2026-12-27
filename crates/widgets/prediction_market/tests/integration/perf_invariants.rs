use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use i18n::locale::Locale;
use market_model::{
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionCategory, PredictionEventsPage, PredictionLegRef, PredictionOracleStatus,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange, PredictionSeries,
        PredictionTrade,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
};
use widget::{
    headless::assertions::{BarAnchor, assert_edge_anchored_bar},
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
};
use widget_prediction_market::{
    clock::ManualPredictionClock,
    config::{PredictionMarketTabConfig, SubPanelTab, WidgetMode},
    widget::PredictionMarketWidget,
};

use crate::fixtures::{
    BASE_NOW_MS, MockPredictionHub, MockTranslator, MockTranslatorMode, dec, event_selection,
    make_book, make_multi_outcome_event, make_scanner_cards, make_series_for_range,
    make_test_audio, make_threshold_ladder_event, make_trades, mount_single_pane, pm_widget, ts,
    wait_monitor_ready, wait_scanner_ready,
};

fn seed_scanner_fixture(hub: &MockPredictionHub) {
    hub.set_venue_loaded(VenueId::Polymarket, true);
    hub.set_venue_loaded(VenueId::Kalshi, true);
    hub.set_venue_loaded(VenueId::Hyperliquid, true);
    let cards = make_scanner_cards(100, BASE_NOW_MS);
    let cats = vec![
        PredictionCategory {
            key: SmolStr::new_static("macro"),
            label: SmolStr::new_static("Macro"),
        },
        PredictionCategory {
            key: SmolStr::new_static("crypto"),
            label: SmolStr::new_static("Crypto"),
        },
    ];
    for v in [VenueId::Polymarket, VenueId::Kalshi, VenueId::Hyperliquid] {
        let vc: Vec<_> = cards
            .iter()
            .filter(|c| c.event.route.venue == v)
            .cloned()
            .collect();
        hub.set_scanner_page(
            v,
            PredictionEventsPage {
                events: vc,
                categories: cats.clone(),
                next_cursor: None,
            },
        );
    }
}

fn spawn_monitor_6_curves(
    sub_tab: SubPanelTab,
    extra_outcomes: usize,
) -> (
    Arc<MockPredictionHub>,
    Arc<ManualPredictionClock>,
    Vec<PredictionLegRef>,
    widget::headless::harness::WidgetHarness,
) {
    let hub = MockPredictionHub::new();
    let count = extra_outcomes.max(6);
    let owned: Vec<(String, String)> = (0..count)
        .map(|i| (format!("m-{i:02}"), format!("Outcome {i:02}")))
        .collect();
    let specs: Vec<(&str, &str, f64, &str)> = owned
        .iter()
        .enumerate()
        .map(|(i, (id, lbl))| {
            let p = (0.45 - (i as f64) * 0.005).clamp(0.05, 0.90);
            (id.as_str(), lbl.as_str(), p, "macro")
        })
        .collect();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-inv",
        "Invariant Monitor Event",
        &specs,
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let legs: Vec<PredictionLegRef> = detail
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    hub.set_event_detail(detail);
    let all_series = make_series_for_range(&legs, PredictionRange::All, 96, BASE_NOW_MS, false);
    let h1_series = make_series_for_range(&legs, PredictionRange::Hour1, 30, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), all_series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(all_series));
    hub.set_series_for_range(ev.clone(), PredictionRange::Hour1, Ok(h1_series));
    for l in &legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 48, Decimal::new(1, 2), BASE_NOW_MS)),
        );
        hub.set_trades(l.clone(), Ok(make_trades(l, 24, BASE_NOW_MS, 8)));
    }

    let pinned: Vec<SmolStr> = (0..6).map(|i| format_smolstr!("m-{i:02}")).collect();
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let audio = make_test_audio();
    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev),
            subpanel_tab: sub_tab,
            pinned_market_ids: pinned,
            whale_sound_enabled: true,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        Some(audio),
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);
    (hub, clock, legs, h)
}

#[test]
fn inv_01_scanner_draw_calls_bounded() {
    let hub = MockPredictionHub::new();
    seed_scanner_fixture(&hub);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::empty(),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 100);
    let dc = h.window().last_render_stats().draw_calls;
    assert!(dc > 0 && dc <= 64, "scanner draw_calls={dc} out of (0, 64]");
}

#[test]
fn inv_02_scanner_idle_60_frames_zero_redraw() {
    let hub = MockPredictionHub::new();
    seed_scanner_fixture(&hub);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::empty(),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 100);
    let nodes0 = h.dom_nodes().len();
    for i in 0..60 {
        let out = h.pump_frame(16.6);
        assert!(out.idle, "scanner idle frame {i} was not idle: {out:?}");
        assert!(!out.did_layout && !out.did_paint);
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
}

#[test]
fn inv_03_scanner_wheel_scroll_zero_node_churn() {
    let hub = MockPredictionHub::new();
    seed_scanner_fixture(&hub);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::empty(),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 100);
    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let row0 = pm_widget(&h, &h.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("row0");
    let rr = h.rect_of(row0);
    for _ in 0..16 {
        h.wheel_px(
            rr.origin.x.0 + rr.size.width.0 * 0.5,
            rr.origin.y.0 + 30.0,
            0.0,
            100.0,
            Modifiers::empty(),
        );
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_04_scanner_7_sorts_and_filters_zero_toolbar_rebuild() {
    let mounts_before = PredictionMarketWidget::telemetry().scanner_mounts;
    let hub = MockPredictionHub::new();
    seed_scanner_fixture(&hub);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::empty(),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 100);
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    assert_eq!(
        pm_widget(&h, &h.primary_pane).scanner_mounts() - mounts_before,
        1
    );

    let sorts = [
        "|24h Δpp|",
        "Liquidity",
        "Expiring Soon",
        "Implied APY",
        "Spread",
        "Open Interest",
        "24h Volume",
    ];
    let mut cur = "24h Volume";
    for next in sorts {
        h.click_text(cur);
        h.pump_until_idle(20);
        h.click_text(next);
        h.pump_until_idle(20);
        h.assert_rendered_text_integrity();
        cur = next;
    }
    h.click_text("All Venues");
    h.pump_until_idle(20);
    h.click_text("Polymarket");
    h.pump_until_idle(20);
    h.click_text("All Categories");
    h.pump_until_idle(20);
    h.click_text("Macro");
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).scanner_mounts() - mounts_before,
        1
    );
}

#[test]
fn inv_05_scanner_30s_poll_steady_zero_churn_zero_layout() {
    let hub = MockPredictionHub::new();
    let mut cards = make_scanner_cards(12, BASE_NOW_MS);
    for (i, c) in cards.iter_mut().enumerate() {
        c.event.route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
        c.event.event_id = format_smolstr!("st-{i:02}");
        c.options[0].probability = Some(dec(0.51));
    }
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: cards.clone(),
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::empty(),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 12);
    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for c in &mut cards {
        c.options[0].probability = Some(dec(0.52));
    }
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: cards,
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    let rpcs_before = hub.rpc_counts().events;
    clock.advance_secs(30);
    let mut saw_layout = false;
    for _ in 0..30 {
        let out = h.pump_frame(16.6);
        saw_layout |= out.did_layout;
        assert_eq!(h.dom_nodes().len(), nodes0);
        if hub.rpc_counts().events > rpcs_before && out.idle {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    assert!(hub.rpc_counts().events > rpcs_before);
    assert!(!saw_layout, "steady 30s poll must not trigger relayout");
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_06_scanner_hidden_zero_background_poll() {
    let (hub, clock, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let rpcs0 = hub.rpc_counts().events;
    clock.advance_secs(90);
    h.pump_frames(10, 16.6);
    assert_eq!(hub.rpc_counts().events, rpcs0);
}

#[test]
fn inv_07_monitor_draw_calls_bounded_all_modes() {
    let hub = MockPredictionHub::new();
    let detail = make_threshold_ladder_event("ev-dc-all", BASE_NOW_MS);
    let ev = detail.event.clone();
    let legs: Vec<_> = detail
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&legs, PredictionRange::All, 64, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));
    for l in &legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 24, Decimal::new(1, 2), BASE_NOW_MS)),
        );
        hub.set_trades(l.clone(), Ok(make_trades(l, 24, BASE_NOW_MS, 8)));
    }
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);

    for label in ["Outcomes", "Order Book", "Depth", "Trades", "Rules"] {
        h.click_text(label);
        h.pump_until_idle(25);
        let dc = h.window().last_render_stats().draw_calls;
        assert!(
            dc > 0 && dc <= 72,
            "draw_calls={dc} out of (0, 72] on sub-tab {label}"
        );
    }
    h.click_text("Distribution");
    h.pump_until_idle(25);
    let dc_dist = h.window().last_render_stats().draw_calls;
    assert!(
        dc_dist > 0 && dc_dist <= 72,
        "draw_calls={dc_dist} out of (0, 72] on Distribution mode"
    );
}

#[test]
fn inv_08_monitor_idle_60_frames_zero_redraw() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let nodes0 = h.dom_nodes().len();
    for i in 0..60 {
        let out = h.pump_frame(16.6);
        assert!(out.idle, "monitor idle frame {i} was not idle: {out:?}");
        assert!(!out.did_layout && !out.did_paint);
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
}

#[test]
fn inv_09_chart_hover_sweep_zero_base_rebuild_zero_layout_zero_churn() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let plot_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    h.hover(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.1,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);

    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let nodes0 = h.dom_nodes().len();

    for i in 0..60 {
        let frac = 0.12 + (i as f32 / 60.0) * 0.78;
        let x = plot_r.origin.x.0 + plot_r.size.width.0 * frac;
        let y = plot_r.origin.y.0 + plot_r.size.height.0 * (0.25 + ((i % 7) as f32) * 0.08);
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "hover sweep step {i} caused relayout");
        assert_eq!(h.dom_nodes().len(), nodes0);
        if i == 30 {
            h.assert_rendered_text_integrity();
        }
    }
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_10_chart_hover_subpixel_same_index_noop() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let plot_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    let x = (plot_r.origin.x.0 + plot_r.size.width.0 * 0.5).round();
    let y = (plot_r.origin.y.0 + plot_r.size.height.0 * 0.5).round();
    h.hover(x, y);
    h.pump_until_idle(20);

    let hu0 = pm_widget(&h, &h.primary_pane).hover_updates();
    for d in [0.12f32, -0.15, 0.08, -0.10] {
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x + d), px(y + d)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "subpixel jitter ({d}) caused layout/paint: {out:?}"
        );
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).hover_updates() - hu0, 0);
}

#[test]
fn inv_11_chart_hover_y_follow_motion_only_zero_batch_rebuild() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let (plot_r, ch_h) = {
        let cs = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart");
        (h.rect_of(cs.plot_host()), cs.crosshair_h())
    };
    let x = plot_r.origin.x.0 + plot_r.size.width.0 * 0.5;
    let y1 = plot_r.origin.y.0 + plot_r.size.height.0 * 0.30;
    h.hover(x, y1);
    h.pump_until_idle(20);

    let ty_before = h.window().node_motion(ch_h).translate.y;
    let br0 = h.headless.batch_rebuilds(h.win);
    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();

    let y2 = plot_r.origin.y.0 + plot_r.size.height.0 * 0.72;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(x), px(y2)),
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout && !out.did_paint);
    assert!(
        out.motion_only_update,
        "expected motion_only_update, got {out:?}"
    );
    assert_eq!(h.headless.batch_rebuilds(h.win) - br0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );
    let ty_after = h.window().node_motion(ch_h).translate.y;
    assert!((ty_after - ty_before).abs() > 10.0);
}

#[test]
fn inv_12_chart_hover_exit_zero_layout_zero_churn() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let plot_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    h.hover(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);

    let nodes0 = h.dom_nodes().len();
    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout);
    assert_eq!(h.dom_nodes().len(), nodes0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );
    assert!(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_none()
    );
}

#[test]
fn inv_13_chart_pan_zoom_reset_zero_churn_zero_rpc() {
    let (hub, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let (plot_r, xaxis_r) = {
        let cs = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart");
        (h.rect_of(cs.plot_host()), h.rect_of(cs.x_axis_row()))
    };
    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let rpcs0 = hub.rpc_counts().series;

    h.wheel_px(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        0.0,
        -240.0,
        Modifiers::empty(),
    );
    h.drag(
        (
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.35,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        ),
        (
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.65,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        ),
        4,
    );
    h.drag(
        (
            xaxis_r.origin.x.0 + xaxis_r.size.width.0 * 0.5,
            xaxis_r.origin.y.0 + xaxis_r.size.height.0 * 0.5,
        ),
        (
            xaxis_r.origin.x.0 + xaxis_r.size.width.0 * 0.3,
            xaxis_r.origin.y.0 + xaxis_r.size.height.0 * 0.5,
        ),
        3,
    );
    h.double_click(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);

    assert_eq!(h.dom_nodes().len(), nodes0);
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(hub.rpc_counts().series - rpcs0, 0);
}

#[test]
fn inv_14_chart_shift_drag_ruler_zero_base_rebuild_zero_churn() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let plot_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let nodes0 = h.dom_nodes().len();

    let p0 = LogicalPoint::new(
        px(plot_r.origin.x.0 + plot_r.size.width.0 * 0.2),
        px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: p0,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(p0.x.0 + 30.0), p0.y),
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_frame(16.6);

    for step in 1..=12 {
        let pos = LogicalPoint::new(px(p0.x.0 + 30.0 + (step as f32) * 18.0), p0.y);
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::SHIFT,
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "ruler step {step} triggered relayout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(p0.x.0 + 246.0), p0.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_frame(16.6);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(h.dom_nodes().len(), nodes0);
}

#[test]
fn inv_15_chart_live_series_tick_zero_churn_zero_layout_tabular() {
    let (hub, _, legs, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    h.pump_until(Duration::from_secs(3), |_| hub.active_series_streams() >= 1);
    h.pump_until_idle(20);

    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for i in 1..=24i64 {
        let batch: Vec<PredictionSeries> = legs[..6]
            .iter()
            .enumerate()
            .map(|(k, l)| PredictionSeries {
                leg: l.clone(),
                points: vec![PredictionPricePoint {
                    timestamp: ts(BASE_NOW_MS + i * 60_000),
                    probability: dec(0.42 + (k as f64) * 0.05 + ((i % 5) as f64) * 0.002),
                }],
                candles: Vec::new(),
            })
            .collect();
        hub.push_series_live(batch);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "live series tick {i} triggered layout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_16_legend_hover_highlight_zero_series_clone_zero_churn() {
    let (hub, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let chips = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .legend_chip_nodes();
    assert_eq!(chips.len(), 6);
    let clones0 = pm_widget(&h, &h.primary_pane).series_clones();
    let rpcs0 = hub.rpc_counts().series;
    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for chip in chips {
        h.hover_node(chip);
        h.pump_until_idle(10);
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    h.hover(4.0, 4.0);
    h.pump_until_idle(10);
    assert_eq!(pm_widget(&h, &h.primary_pane).series_clones() - clones0, 0);
    assert_eq!(hub.rpc_counts().series - rpcs0, 0);
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_17_range_cache_hit_zero_rpc_and_strict_window_isolation() {
    let (hub, _, legs, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let all_bounds = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&legs[0], PredictionRange::All)
        .unwrap()
        .bounds_ms()
        .unwrap();

    h.click_text("1H");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .series()
            .get(&legs[0], PredictionRange::Hour1)
            .is_some()
    });
    h.pump_until_idle(20);
    let (h1_lo, h1_hi) = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&legs[0], PredictionRange::Hour1)
        .unwrap()
        .bounds_ms()
        .unwrap();
    assert!(h1_hi - h1_lo <= 3_600_000);
    assert!(h1_lo > all_bounds.0);

    let rpcs_before_hit = hub.rpc_counts().series;
    h.click_text("ALL");
    h.pump_until_idle(20);
    assert_eq!(hub.rpc_counts().series - rpcs_before_hit, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .series()
            .get(&legs[0], PredictionRange::All)
            .unwrap()
            .bounds_ms(),
        Some(all_bounds)
    );
}

#[test]
fn inv_18_book_live_delta_zero_layout_zero_churn_zero_toolbar_rebuild() {
    let (hub, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Book, 6);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .asks
            .is_empty()
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(25);

    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for i in 1..=24i64 {
        hub.push_book_live(vec![PredictionOrderBookUpdate::Levels {
            bids: vec![OrderBookLevel {
                price: dec(0.49),
                quantity: Decimal::new(2_500 + (i % 9) * 100, 0),
            }],
            asks: vec![OrderBookLevel {
                price: dec(0.51),
                quantity: Decimal::new(2_500 + (i % 7) * 100, 0),
            }],
            timestamp: ts(BASE_NOW_MS + i * 50),
        }]);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "book live delta {i} triggered layout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_19_book_depth_bar_anim_motion_only_and_edge_anchored() {
    let (hub, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Book, 6);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(30);

    let ver_before = pm_widget(&h, &h.primary_pane).book_snapshot().version;
    hub.push_book_live(vec![PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: dec(0.49),
            quantity: Decimal::new(95_000, 0),
        }],
        asks: vec![OrderBookLevel {
            price: dec(0.51),
            quantity: Decimal::new(95_000, 0),
        }],
        timestamp: ts(BASE_NOW_MS + 1_000),
    }]);
    h.pump_until(Duration::from_secs(2), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .version
            > ver_before
    });
    let _ = h.pump_frame(16.6);

    let br0 = h.headless.batch_rebuilds(h.win);
    let mut motion_frames = 0usize;
    for _ in 0..8 {
        let out = h.pump_frame(16.6);
        if !out.idle {
            assert!(
                out.motion_only_update && !out.did_paint && !out.did_layout,
                "bar anim frame must be pure motion_only_update, got {out:?}"
            );
            motion_frames += 1;
        }
    }
    assert!(
        motion_frames >= 1,
        "size-jump book delta must animate depth bars via GPU motion"
    );
    assert_eq!(h.headless.batch_rebuilds(h.win) - br0, 0);

    h.pump_until_idle(60);
    let w = pm_widget(&h, &h.primary_pane);
    let bv = w.subpanel().and_then(|s| s.book()).expect("book");
    let (bar, row) = bv.side_bar_and_row(false, 0).expect("bid bar 0");
    assert_edge_anchored_bar(
        h.window(),
        bar,
        row,
        BarAnchor::Right,
        w.book_snapshot().bids[0].depth_ratio,
        0.45,
        2.0,
    );
}

#[test]
fn inv_20_book_hover_vwap_card_and_projection_zero_layout_zero_churn() {
    let (hub, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Book, 6);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .asks
            .is_empty()
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(25);

    let mut targets = Vec::new();
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book");
        for i in 0..6 {
            if let Some((_, row)) = bv.side_bar_and_row(true, i) {
                targets.push(h.visual_rect_of(row));
            }
            if let Some((_, row)) = bv.side_bar_and_row(false, i) {
                targets.push(h.visual_rect_of(row));
            }
        }
    }
    assert!(targets.len() >= 8);
    h.hover(
        targets[0].origin.x.0 + targets[0].size.width.0 * 0.5,
        targets[0].origin.y.0 + targets[0].size.height.0 * 0.5,
    );
    h.pump_until_idle(20);

    let nodes0 = h.dom_nodes().len();
    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    for r in targets.iter().take(12) {
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(r.origin.x.0 + r.size.width.0 * 0.5),
                    px(r.origin.y.0 + r.size.height.0 * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "book hover caused relayout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );
    let proj = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .book_proj_line();
    assert!(ui::headless::effective_opacity(h.window(), proj) > 0.5);
}

#[test]
fn inv_21_book_wheel_scroll_zero_node_churn() {
    let (hub, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Book, 6);
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .len()
            >= 20
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(25);

    let nodes0 = h.dom_nodes().len();
    let bid_r = {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book");
        let (_, row) = bv.side_bar_and_row(false, 0).expect("bid row 0");
        h.visual_rect_of(row)
    };
    for _ in 0..12 {
        h.wheel_px(
            bid_r.origin.x.0 + bid_r.size.width.0 * 0.5,
            bid_r.origin.y.0 + bid_r.size.height.0 * 0.5,
            0.0,
            60.0,
            Modifiers::empty(),
        );
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
}

#[test]
fn inv_22_depth_live_tick_zero_layout_zero_churn() {
    let (hub, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Depth, 6);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(25);

    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for i in 1..=16i64 {
        hub.push_book_live(vec![PredictionOrderBookUpdate::Levels {
            bids: vec![OrderBookLevel {
                price: dec(0.49),
                quantity: Decimal::new(3_000 + i * 250, 0),
            }],
            asks: vec![OrderBookLevel {
                price: dec(0.51),
                quantity: Decimal::new(3_000 + i * 200, 0),
            }],
            timestamp: ts(BASE_NOW_MS + i * 100),
        }]);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "depth live tick {i} triggered layout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_23_trades_burst_64_zero_churn_ring_capped_500() {
    let (hub, clock, legs, mut h) = spawn_monitor_6_curves(SubPanelTab::Trades, 6);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
            && hub.active_trades_streams() >= 1
    });
    h.pump_until_idle(25);

    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for b in 0..10usize {
        let burst: Vec<PredictionTrade> = (0..64)
            .map(|i| PredictionTrade {
                trade_id: format_smolstr!("inv23-{b}-{i}"),
                leg: legs[0].clone(),
                price: dec(0.52),
                size: Decimal::new(if i == 0 { 25_000 } else { 100 }, 0),
                notional: Decimal::new(if i == 0 { 13_000 } else { 52 }, 0),
                side: if i % 2 == 0 {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                timestamp: ts(BASE_NOW_MS + (b * 64 + i) as i64 * 10),
            })
            .collect();
        clock.advance_ms(50);
        hub.push_trades_live(burst);
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane).trades().len() == 500
    });
    assert!(pm_widget(&h, &h.primary_pane).trades().len() <= 500);
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_24_outcomes_sort_and_scroll_zero_node_churn() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 64);
    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for hdr in ["Outcome", "Prob", "24h Chg", "Volume"] {
        h.click_text(hdr);
        h.pump_until_idle(15);
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    let (_, row0) = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("outcome row");
    let rr = h.rect_of(row0);
    for _ in 0..12 {
        h.wheel_px(
            rr.origin.x.0 + rr.size.width.0 * 0.5,
            rr.origin.y.0 + 20.0,
            0.0,
            100.0,
            Modifiers::empty(),
        );
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

#[test]
fn inv_25_subtab_roundtrip_and_dock_toggle_zero_mount_churn() {
    let mounts_before = PredictionMarketWidget::telemetry().subpanel_mounts;
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for tab in ["Order Book", "Depth", "Trades", "Rules", "Outcomes"] {
        h.click_text(tab);
        h.pump_until_idle(20);
    }
    let nodes_after_warm = h.dom_nodes().len();
    assert_eq!(
        pm_widget(&h, &h.primary_pane).subpanel_mounts() - mounts_before,
        1
    );

    for tab in ["Order Book", "Depth", "Trades", "Rules", "Outcomes"] {
        h.click_text(tab);
        h.pump_until_idle(20);
    }
    h.click_a11y(accesskit::Role::Button, "Dock bottom");
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Dock right");
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Collapse sub-panel");
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Expand sub-panel");
    h.pump_until_idle(20);

    assert_eq!(
        pm_widget(&h, &h.primary_pane).subpanel_mounts() - mounts_before,
        1
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(h.dom_nodes().len(), nodes_after_warm);
}

#[test]
fn inv_26_responsive_resize_sweep_zero_churn_and_text_integrity() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(SubPanelTab::Outcomes, 6);
    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for (w, ht) in [
        (840.0f32, 700.0f32),
        (839.0, 700.0),
        (640.0, 500.0),
        (520.0, 420.0),
        (519.0, 420.0),
        (320.0, 260.0),
        (1200.0, 700.0),
    ] {
        h.headless
            .resize_window(h.win, LogicalSize::new(px(w), px(ht)), ScaleFactor::ONE);
        h.pump_until_idle(25);
        h.assert_rendered_text_integrity();
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(h.dom_nodes().len(), nodes0);
}

#[test]
fn inv_27_warm_tab_switch_zero_refetch_preserves_state() {
    let hub = MockPredictionHub::new();
    let detail_a = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-tab-a",
        "Tab Alpha Event",
        &[("ta-1", "Alpha Yes", 0.58, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let detail_b = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-tab-b",
        "Tab Beta Event",
        &[("tb-1", "Beta Yes", 0.41, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev_a = detail_a.event.clone();
    let ev_b = detail_b.event.clone();
    let leg_a = detail_a.markets[0].default_leg.clone().unwrap();
    let leg_b = detail_b.markets[0].default_leg.clone().unwrap();
    hub.set_event_detail(detail_a);
    hub.set_event_detail(detail_b);
    let sa = make_series_for_range(&[leg_a], PredictionRange::All, 64, BASE_NOW_MS, false);
    let sb = make_series_for_range(&[leg_b], PredictionRange::All, 64, BASE_NOW_MS, false);
    hub.set_series_default(ev_a.clone(), sa.clone());
    hub.set_series_for_range(ev_a.clone(), PredictionRange::All, Ok(sa));
    hub.set_series_default(ev_b.clone(), sb.clone());
    hub.set_series_for_range(ev_b.clone(), PredictionRange::All, Ok(sb));

    let translator = MockTranslator::new(MockTranslatorMode::Available);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let cfg = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry {
                id: widget::persistence::TabId::generate(),
                selection: Some(event_selection(&ev_a)),
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(ev_a.clone()),
                    ai_translate_enabled: true,
                    ..PredictionMarketTabConfig::default()
                },
            },
            InstrumentTabEntry {
                id: widget::persistence::TabId::generate(),
                selection: Some(event_selection(&ev_b)),
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(ev_b.clone()),
                    ..PredictionMarketTabConfig::default()
                },
            },
        ],
        0,
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        clock,
        Some(translator),
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);
    h.set_language(Locale::ZhCn);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .translations()
            .is_empty()
    });
    h.pump_until_idle(20);

    let plot_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    h.wheel_px(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        0.0,
        -220.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(20);
    let zoomed_span_a = pm_widget(&h, &h.primary_pane).viewport().span_ms();

    let labels = pm_widget(&h, &h.primary_pane).tab_labels(&h.host);
    h.click_a11y(accesskit::Role::Tab, labels[1].as_str());
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some_and(|d| d.event == ev_b)
            && pm_widget(harness, &harness.primary_pane)
                .viewport()
                .has_data
    });
    h.pump_until_idle(20);

    let rpcs_before_warm = hub.rpc_counts();
    let clones0 = pm_widget(&h, &h.primary_pane).series_clones();
    let labels2 = pm_widget(&h, &h.primary_pane).tab_labels(&h.host);
    h.click_a11y(accesskit::Role::Tab, labels2[0].as_str());
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Tab, labels2[1].as_str());
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Tab, labels2[0].as_str());
    h.pump_until_idle(20);

    let rpcs_after_warm = hub.rpc_counts();
    assert_eq!(
        rpcs_after_warm.event_detail - rpcs_before_warm.event_detail,
        0
    );
    assert_eq!(rpcs_after_warm.series - rpcs_before_warm.series, 0);
    assert_eq!(pm_widget(&h, &h.primary_pane).series_clones() - clones0, 0);
    assert!((pm_widget(&h, &h.primary_pane).viewport().span_ms() - zoomed_span_a).abs() < 1.0);
    assert!(!pm_widget(&h, &h.primary_pane).translations().is_empty());
}

#[test]
fn inv_28_chart_mode_trend_distribution_toggle_zero_churn_zero_rpc() {
    let hub = MockPredictionHub::new();
    let detail = make_threshold_ladder_event("ev-mode-toggle", BASE_NOW_MS);
    let ev = detail.event.clone();
    let legs: Vec<_> = detail
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&legs, PredictionRange::All, 64, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);

    let rpcs0 = hub.rpc_counts().series;
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let nodes0 = h.dom_nodes().len();

    for _ in 0..4 {
        h.click_text("Distribution");
        h.pump_until_idle(20);
        h.click_text("Trend");
        h.pump_until_idle(20);
    }

    assert_eq!(hub.rpc_counts().series - rpcs0, 0);
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(h.dom_nodes().len(), nodes0);
}
