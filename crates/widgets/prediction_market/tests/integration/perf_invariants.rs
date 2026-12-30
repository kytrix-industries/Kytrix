use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionCategory, PredictionEventsPage, PredictionLegRef, PredictionOracleStatus,
        PredictionOrderBook, PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::node_effective_screen_rect,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    theme::Theme,
};
use widget::{
    headless::assertions::{BarAnchor, assert_edge_anchored_bar, find_node_by_a11y},
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
};
use widget_prediction_market::{
    clock::ManualPredictionClock,
    config::{
        ChartScale, CurveStyle, DetailTab, PredictionMarketTabConfig, PrimarySubpanelTab,
        SubPanelDock, WidgetMode,
    },
    viewport::DetailHostMode,
    widget::PredictionMarketWidget,
};

use crate::fixtures::{
    BASE_NOW_MS, MockPredictionHub, MockTranslator, MockTranslatorMode, all_visible_brand_loaders,
    dec, event_selection, make_book, make_multi_outcome_event, make_scanner_cards,
    make_series_for_range, make_test_audio, make_threshold_ladder_event, make_trades,
    mount_single_pane, pm_widget, ts, wait_monitor_ready, wait_scanner_ready,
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
    primary: PrimarySubpanelTab,
    detail_init: Option<(&str, DetailTab)>,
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
    let all_legs: Vec<PredictionLegRef> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    let all_series = make_series_for_range(&all_legs, PredictionRange::All, 96, BASE_NOW_MS, false);
    let h1_series =
        make_series_for_range(&all_legs, PredictionRange::Hour1, 30, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), all_series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(all_series));
    hub.set_series_for_range(ev.clone(), PredictionRange::Hour1, Ok(h1_series));
    for l in &all_legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 48, Decimal::new(1, 2), BASE_NOW_MS)),
        );
        hub.set_trades(l.clone(), Ok(make_trades(l, 24, BASE_NOW_MS, 8)));
    }

    let pinned: Vec<SmolStr> = (0..6).map(|i| format_smolstr!("m-{i:02}")).collect();
    let (detail_market_id, detail_tab) = match detail_init {
        Some((mid, dt)) => (Some(SmolStr::new(mid)), dt),
        None => (None, DetailTab::YesNoChart),
    };
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let audio = make_test_audio();
    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev),
            primary_tab: primary,
            detail_market_id,
            detail_tab,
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
    let (hub, clock, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let all_legs: Vec<_> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&all_legs, PredictionRange::All, 64, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));
    for l in &all_legs {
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

    let (_, row0) = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("outcome row 0");
    let r0 = h.visual_rect_of(row0);
    h.click(
        r0.origin.x.0 + r0.size.width.0 * 0.5,
        r0.origin.y.0 + r0.size.height.0 * 0.5,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h.pump_until_idle(25);

    for (label, max_dc) in [
        ("Binary", 80usize),
        ("Order Book", 72),
        ("Depth", 72),
        ("Trades", 72),
        ("Rules", 72),
        ("Outcomes", 72),
    ] {
        h.click_text(label);
        h.pump_until_idle(25);
        let dc = h.window().last_render_stats().draw_calls;
        assert!(
            dc > 0 && dc <= max_dc,
            "draw_calls={dc} out of (0, {max_dc}] on tab {label}"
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
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (hub, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (hub, _, legs, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (hub, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (hub, _, legs, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let (hub, _, _, mut h) = spawn_monitor_6_curves(
        PrimarySubpanelTab::Outcomes,
        Some(("m-00", DetailTab::Book)),
        6,
    );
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
    let (hub, _, _, mut h) = spawn_monitor_6_curves(
        PrimarySubpanelTab::Outcomes,
        Some(("m-00", DetailTab::Book)),
        6,
    );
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
    let (hub, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Right,
        0.45,
        LogicalSize::new(px(1200.0), px(700.0)),
        Some(("m-00", DetailTab::Book)),
    );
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
    let (hub, _, _, mut h) = spawn_monitor_6_curves(
        PrimarySubpanelTab::Outcomes,
        Some(("m-00", DetailTab::Book)),
        6,
    );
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
    let (hub, _, _, mut h) = spawn_monitor_6_curves(
        PrimarySubpanelTab::Outcomes,
        Some(("m-00", DetailTab::Depth)),
        6,
    );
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
    let (hub, clock, legs, mut h) = spawn_monitor_6_curves(
        PrimarySubpanelTab::Outcomes,
        Some(("m-00", DetailTab::Trades)),
        6,
    );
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
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 64);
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
    let det_mounts_before = PredictionMarketWidget::telemetry().detail_panel_mounts;
    let (_, _, _, mut h) = spawn_monitor_6_curves(
        PrimarySubpanelTab::Outcomes,
        Some(("m-00", DetailTab::YesNoChart)),
        6,
    );
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for tab in [
        "Order Book",
        "Depth",
        "Trades",
        "Binary",
        "Rules",
        "Outcomes",
    ] {
        h.click_text(tab);
        h.pump_until_idle(20);
    }
    let nodes_after_warm = h.dom_nodes().len();
    assert_eq!(
        pm_widget(&h, &h.primary_pane).subpanel_mounts() - mounts_before,
        1
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_panel_mounts() - det_mounts_before,
        1
    );

    for tab in [
        "Order Book",
        "Depth",
        "Trades",
        "Binary",
        "Rules",
        "Outcomes",
    ] {
        h.click_text(tab);
        h.pump_until_idle(20);
    }
    h.click_a11y(accesskit::Role::Button, "Switch to top-bottom split");
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Switch to side-by-side split");
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Collapse sub-panel");
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Expand sub-panel");
    h.pump_until_idle(20);

    assert_eq!(
        pm_widget(&h, &h.primary_pane).subpanel_mounts() - mounts_before,
        1
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_panel_mounts() - det_mounts_before,
        1
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(h.dom_nodes().len(), nodes_after_warm);
}

#[test]
fn inv_26_responsive_resize_sweep_zero_churn_and_text_integrity() {
    let (_, _, _, mut h) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 6);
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
    let legs_a: Vec<PredictionLegRef> = detail_a
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    let legs_b: Vec<PredictionLegRef> = detail_b
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail_a);
    hub.set_event_detail(detail_b);
    let sa = make_series_for_range(&legs_a, PredictionRange::All, 64, BASE_NOW_MS, false);
    let sb = make_series_for_range(&legs_b, PredictionRange::All, 64, BASE_NOW_MS, false);
    hub.set_series_default(ev_a.clone(), sa.clone());
    hub.set_series_for_range(ev_a.clone(), PredictionRange::All, Ok(sa));
    hub.set_series_default(ev_b.clone(), sb.clone());
    hub.set_series_for_range(ev_b.clone(), PredictionRange::All, Ok(sb));

    let translator = MockTranslator::new(MockTranslatorMode::Ready);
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

fn find_switch_in_row(window: &ui::app::Window, label: &str) -> ui::headless::DomDumpNode {
    let nodes = ui::headless::dump_dom_nodes(window);
    let lbl = nodes
        .iter()
        .find(|n| n.visible && n.text.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no visible setting row label {label:?}"));
    let left_id = lbl.parent.expect("label parent");
    let row_id = window.parent(left_id).expect("setting row");
    nodes
        .into_iter()
        .find(|n| {
            if !n.visible || n.a11y_role != Some(accesskit::Role::Switch) {
                return false;
            }
            let mut cur = Some(n.id);
            while let Some(c) = cur {
                if c == row_id {
                    return true;
                }
                cur = window.parent(c);
            }
            false
        })
        .unwrap_or_else(|| panic!("no switch in setting row {label:?}"))
}

fn spawn_dual_chart_monitor(
    dock: SubPanelDock,
    split_ratio: f32,
    size: LogicalSize,
    detail_init: Option<(&str, DetailTab)>,
) -> (
    Arc<MockPredictionHub>,
    Arc<ManualPredictionClock>,
    Vec<PredictionLegRef>,
    PredictionLegRef,
    widget::headless::harness::WidgetHarness,
) {
    let hub = MockPredictionHub::new();
    let specs = [
        ("m-00", "Outcome 00", 0.45, "macro"),
        ("m-01", "Outcome 01", 0.28, "macro"),
        ("m-02", "Outcome 02", 0.16, "macro"),
        ("m-03", "Outcome 03", 0.11, "macro"),
        ("m-04", "Outcome 04", 0.06, "macro"),
        ("m-05", "Outcome 05", 0.04, "macro"),
    ];
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dual-inv",
        "Dual Chart Invariant Event",
        &specs,
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let primary_legs: Vec<PredictionLegRef> = detail
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    let detail_no_leg = detail.markets[0].legs[1].leg.clone();
    let all_legs: Vec<PredictionLegRef> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    let all_series = make_series_for_range(&all_legs, PredictionRange::All, 96, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), all_series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(all_series));
    for l in &all_legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 32, Decimal::new(1, 2), BASE_NOW_MS)),
        );
        hub.set_trades(l.clone(), Ok(make_trades(l, 24, BASE_NOW_MS, 8)));
    }

    let pinned: Vec<SmolStr> = specs.iter().take(4).map(|s| SmolStr::new(s.0)).collect();
    let (detail_market_id, detail_tab) = match detail_init {
        Some((mid, dt)) => (Some(SmolStr::new(mid)), dt),
        None => (None, DetailTab::YesNoChart),
    };
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: dock,
                split_ratio,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id,
                detail_tab,
                pinned_market_ids: pinned,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        size,
    );
    wait_monitor_ready(&mut h);
    if detail_init.is_some_and(|(_, dt)| dt == DetailTab::YesNoChart) {
        h.pump_until(Duration::from_secs(3), |harness| {
            pm_widget(harness, &harness.primary_pane)
                .detail_viewport()
                .has_data
        });
        h.pump_until_idle(25);
    }
    (hub, clock, primary_legs, detail_no_leg, h)
}

#[test]
fn inv_29_dual_chart_concurrent_live_tick_zero_churn_zero_layout() {
    let (hub, _, primary_legs, detail_no_leg, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Bottom,
        0.55,
        LogicalSize::new(px(1200.0), px(720.0)),
        Some(("m-00", DetailTab::YesNoChart)),
    );
    h.pump_until(Duration::from_secs(3), |_| hub.active_series_streams() >= 1);
    h.pump_until_idle(25);

    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let sub0 = pm_widget(&h, &h.primary_pane).subpanel_mounts();
    let det0 = pm_widget(&h, &h.primary_pane).detail_panel_mounts();
    let main_len0 = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&primary_legs[1], PredictionRange::All)
        .map_or(0, |b| b.len());
    let det_len0 = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&detail_no_leg, PredictionRange::All)
        .map_or(0, |b| b.len());

    for i in 1..=24i64 {
        let mut batch: Vec<PredictionSeries> = primary_legs[..4]
            .iter()
            .enumerate()
            .map(|(k, l)| PredictionSeries {
                leg: l.clone(),
                points: vec![PredictionPricePoint {
                    timestamp: ts(BASE_NOW_MS + i * 60_000),
                    probability: dec(0.451 - (k as f64) * 0.08 + ((i % 7) as f64) * 0.001),
                }],
                candles: Vec::new(),
            })
            .collect();
        batch.push(PredictionSeries {
            leg: detail_no_leg.clone(),
            points: vec![PredictionPricePoint {
                timestamp: ts(BASE_NOW_MS + i * 60_000),
                probability: dec(0.549 - ((i % 7) as f64) * 0.001),
            }],
            candles: Vec::new(),
        });
        hub.push_series_live(batch);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "dual live tick {i} triggered layout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }

    h.pump_until(Duration::from_secs(2), |harness| {
        let s = pm_widget(harness, &harness.primary_pane).series();
        s.get(&primary_legs[1], PredictionRange::All)
            .is_some_and(|b| b.len() > main_len0)
            && s.get(&detail_no_leg, PredictionRange::All)
                .is_some_and(|b| b.len() > det_len0)
    });
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(pm_widget(&h, &h.primary_pane).subpanel_mounts() - sub0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_panel_mounts() - det0,
        0
    );
    assert_eq!(h.dom_nodes().len(), nodes0);
}

#[test]
fn inv_30_dual_chart_hover_surface_isolation_and_detail_y_motion_only() {
    let (_, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Bottom,
        0.55,
        LogicalSize::new(px(1200.0), px(720.0)),
        Some(("m-00", DetailTab::YesNoChart)),
    );
    let (main_r, det_r, det_ch_h) = {
        let w = pm_widget(&h, &h.primary_pane);
        let mc = w.chart_surface().expect("main chart");
        let dc = w.detail_chart_surface().expect("detail chart");
        (
            h.rect_of(mc.plot_host()),
            h.rect_of(dc.plot_host()),
            dc.crosshair_h(),
        )
    };

    h.hover(
        main_r.origin.x.0 + main_r.size.width.0 * 0.2,
        main_r.origin.y.0 + main_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    let nodes0 = h.dom_nodes().len();
    let det_base0 = pm_widget(&h, &h.primary_pane).detail_base_chart_builds();
    let det_hu0 = pm_widget(&h, &h.primary_pane).detail_hover_updates();

    for i in 0..20 {
        let frac = 0.15 + (i as f32 / 20.0) * 0.70;
        let x = main_r.origin.x.0 + main_r.size.width.0 * frac;
        let y = main_r.origin.y.0 + main_r.size.height.0 * 0.45;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "main hover sweep {i} triggered layout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_base_chart_builds() - det_base0,
        0
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_hover_updates() - det_hu0,
        0
    );

    h.hover(4.0, 4.0);
    h.pump_until_idle(20);
    h.hover(
        det_r.origin.x.0 + det_r.size.width.0 * 0.2,
        det_r.origin.y.0 + det_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);

    let main_base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    let main_hu0 = pm_widget(&h, &h.primary_pane).hover_updates();
    for i in 0..20 {
        let frac = 0.15 + (i as f32 / 20.0) * 0.70;
        let x = det_r.origin.x.0 + det_r.size.width.0 * frac;
        let y = det_r.origin.y.0 + det_r.size.height.0 * 0.45;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "detail hover sweep {i} triggered layout");
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - main_base0,
        0
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).hover_updates() - main_hu0, 0);

    let dx = det_r.origin.x.0 + det_r.size.width.0 * 0.5;
    let dy1 = det_r.origin.y.0 + det_r.size.height.0 * 0.28;
    h.hover(dx, dy1);
    h.pump_until_idle(20);
    let ty_before = h.window().node_motion(det_ch_h).translate.y;
    let br0 = h.headless.batch_rebuilds(h.win);
    let det_base1 = pm_widget(&h, &h.primary_pane).detail_base_chart_builds();

    let dy2 = det_r.origin.y.0 + det_r.size.height.0 * 0.74;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(dx), px(dy2)),
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout && !out.did_paint && out.motion_only_update);
    assert_eq!(h.headless.batch_rebuilds(h.win) - br0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_base_chart_builds() - det_base1,
        0
    );
    let ty_after = h.window().node_motion(det_ch_h).translate.y;
    assert!((ty_after - ty_before).abs() > 10.0);
}

#[test]
fn inv_31_detail_panel_tier_resize_transitions_zero_mount_churn() {
    let (_, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Right,
        0.45,
        LogicalSize::new(px(1200.0), px(700.0)),
        Some(("m-00", DetailTab::YesNoChart)),
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );

    let sub0 = pm_widget(&h, &h.primary_pane).subpanel_mounts();
    let det0 = pm_widget(&h, &h.primary_pane).detail_panel_mounts();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let nodes0 = h.dom_nodes().len();

    let sequence = [
        (1000.0f32, 700.0f32, DetailHostMode::DockBottom),
        (1000.0, 460.0, DetailHostMode::Hidden),
        (1200.0, 700.0, DetailHostMode::DockRight),
    ];
    for cycle in 0..3 {
        for (w, ht, expected_mode) in sequence {
            h.headless
                .resize_window(h.win, LogicalSize::new(px(w), px(ht)), ScaleFactor::ONE);
            h.pump_until_idle(25);
            assert_eq!(
                pm_widget(&h, &h.primary_pane).detail_host_mode(),
                expected_mode,
                "cycle {cycle} size {w}x{ht} mode mismatch"
            );
            assert_eq!(h.dom_nodes().len(), nodes0);
            h.assert_rendered_text_integrity();
        }
    }

    assert_eq!(pm_widget(&h, &h.primary_pane).subpanel_mounts() - sub0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_panel_mounts() - det0,
        0
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
}

fn is_descendant_of(
    window: &ui::app::Window,
    mut node: ui::tree::NodeId,
    ancestor: ui::tree::NodeId,
) -> bool {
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

fn click_outcome_row_by_label(h: &mut widget::headless::harness::WidgetHarness, label: &str) {
    let outcomes_root = pm_widget(h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .expect("outcomes view")
        .root();
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.text.as_deref() == Some(label)
                && is_descendant_of(h.window(), n.id, outcomes_root)
        })
        .unwrap_or_else(|| panic!("no visible outcome row with label {label:?}"));
    let r = h.visual_rect_of(node.id);
    h.click(
        r.origin.x.0 + r.size.width.0 * 0.5,
        r.origin.y.0 + r.size.height.0 * 0.5,
    );
}

#[test]
fn inv_32_detail_modal_promote_and_dismiss_zero_node_leak() {
    let (_, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Right,
        0.45,
        LogicalSize::new(px(1000.0), px(460.0)),
        None,
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden
    );
    let nodes_before_modal = h.dom_nodes().len();

    for cycle in 0..3 {
        click_outcome_row_by_label(&mut h, "Outcome 00");
        h.pump_until_idle(25);
        assert!(
            h.window().has_open_modal(),
            "cycle {cycle}: Tier 3 click must open Detail Modal"
        );
        for tab in ["Order Book", "Depth", "Trades", "Binary"] {
            h.click_text(tab);
            h.pump_until_idle(25);
        }
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(60);
        assert!(!h.window().has_open_modal());
        assert_eq!(
            h.dom_nodes().len(),
            nodes_before_modal,
            "cycle {cycle}: dismissing Detail Modal leaked DOM nodes"
        );
    }

    click_outcome_row_by_label(&mut h, "Outcome 00");
    h.pump_until_idle(25);
    assert!(h.window().has_open_modal());
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1200.0), px(700.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(30);
    assert!(!h.window().has_open_modal());
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    for tab in ["Order Book", "Depth", "Trades", "Binary"] {
        h.click_text(tab);
        h.pump_until_idle(25);
    }
    h.click_a11y(accesskit::Role::Button, "Close detail panel");
    h.pump_until_idle(25);
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1000.0), px(460.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(25);
    let nodes_after_inline_warm = h.dom_nodes().len();

    for cycle in 0..3 {
        click_outcome_row_by_label(&mut h, "Outcome 00");
        h.pump_until_idle(25);
        assert!(h.window().has_open_modal());
        for tab in ["Order Book", "Depth", "Trades", "Binary"] {
            h.click_text(tab);
            h.pump_until_idle(25);
        }
        h.headless.resize_window(
            h.win,
            LogicalSize::new(px(1200.0), px(700.0)),
            ScaleFactor::ONE,
        );
        h.pump_until_idle(30);
        assert!(!h.window().has_open_modal());
        assert_eq!(
            pm_widget(&h, &h.primary_pane).detail_host_mode(),
            DetailHostMode::DockRight
        );
        h.click_a11y(accesskit::Role::Button, "Close detail panel");
        h.pump_until_idle(25);
        h.headless.resize_window(
            h.win,
            LogicalSize::new(px(1000.0), px(460.0)),
            ScaleFactor::ONE,
        );
        h.pump_until_idle(25);
        assert!(!h.window().has_open_modal());
        assert_eq!(
            h.dom_nodes().len(),
            nodes_after_inline_warm,
            "promote cycle {cycle}: Modal auto-promote + dismiss leaked DOM nodes"
        );
    }
}

#[test]
fn inv_33_summary_strip_intrinsic_kpi_tick_zero_layout_zero_churn() {
    let hub = MockPredictionHub::new();
    let mut detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-summary-inv33",
        "Summary Intrinsic KPI Tick Event",
        &[
            ("sk-1", "Lead Outcome", 0.451, "macro"),
            ("sk-2", "Runner Up", 0.351, "macro"),
            ("sk-3", "Third Place", 0.240, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let end_ms = BASE_NOW_MS + 15 * 86_400_000 + 23 * 3_600_000;
    detail.end_time = Some(ts(end_ms));
    for m in &mut detail.markets {
        m.end_time = Some(ts(end_ms));
    }
    detail.markets[0].best_bid = None;
    detail.markets[0].best_ask = None;

    let ev = detail.event.clone();
    let lead_leg = detail.markets[0].default_leg.clone().expect("lead leg");
    let all_legs: Vec<PredictionLegRef> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&all_legs, PredictionRange::All, 64, BASE_NOW_MS, false);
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
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1400.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |_| hub.active_series_streams() >= 1);
    hub.push_series_live(vec![PredictionSeries {
        leg: lead_leg.clone(),
        points: vec![PredictionPricePoint {
            timestamp: ts(BASE_NOW_MS + 60_000),
            probability: dec(0.451),
        }],
        candles: Vec::new(),
    }]);
    h.pump_until_idle(25);

    for key in [
        "Lead:", "24h:", "Vol:", "Liq:", "Left:", "OI:", "Sum:", "APY:",
    ] {
        assert!(
            h.visible_texts().iter().any(|t| t == key),
            "expected {key} visible at 1400x720"
        );
    }

    let nodes0 = h.dom_nodes().len();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();

    for i in 1..=20i64 {
        let p = 0.451 + ((i % 9) as f64) * 0.001;
        let step_ms = BASE_NOW_MS + (i + 1) * 60_000;
        clock.set(BASE_NOW_MS + (i % 10) * 3_600_000);
        hub.push_series_live(vec![PredictionSeries {
            leg: lead_leg.clone(),
            points: vec![PredictionPricePoint {
                timestamp: ts(step_ms),
                probability: dec(p),
            }],
            candles: Vec::new(),
        }]);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "same-advance-shape summary KPI tick {i} triggered layout: {out:?}"
        );
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);

    hub.push_series_live(vec![PredictionSeries {
        leg: lead_leg,
        points: vec![PredictionPricePoint {
            timestamp: ts(BASE_NOW_MS + 30 * 60_000),
            probability: dec(0.085),
        }],
        candles: Vec::new(),
    }]);
    h.pump_until_idle(25);
    assert_eq!(h.dom_nodes().len(), nodes0);
    h.assert_rendered_text_integrity();
}

#[test]
fn inv_34_chart_options_popover_toggle_and_dismiss_zero_node_leak() {
    let (_, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Right,
        0.65,
        LogicalSize::new(px(1200.0), px(720.0)),
        None,
    );
    let nodes_closed = h.dom_nodes().len();
    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();

    h.click_node(opt_btn);
    h.pump_until_idle(25);
    let nodes_open = h.dom_nodes().len();
    assert!(nodes_open > nodes_closed);

    for _ in 0..3 {
        for lbl in [
            "50% midline",
            "Bid/Ask spread guides",
            "Future-dimming mask",
        ] {
            let sw = find_switch_in_row(h.window(), lbl);
            let r = node_effective_screen_rect(h.window(), sw.id).expect("sw rect");
            h.headless.click(
                h.win,
                r.origin.x.0 + r.size.width.0 * 0.5,
                r.origin.y.0 + r.size.height.0 * 0.5,
            );
            let out = h.pump_frame(16.6);
            assert!(!out.did_layout, "toggling {lbl} caused relayout");
            h.pump_until_idle(60);
            assert_eq!(h.dom_nodes().len(), nodes_open);
        }
    }

    h.click_text("Probability (%)");
    h.pump_until_idle(20);
    assert!(find_node_by_a11y(h.window(), accesskit::Role::ListBox, "").is_some());
    h.click_text("Price (¢)");
    h.pump_until_idle(20);

    h.click_node(opt_btn);
    h.pump_until_idle(60);
    assert!(!h.window().has_open_popups());
    assert_eq!(
        h.dom_nodes().len(),
        nodes_closed,
        "dismissing Chart Options Popover must leak zero DOM nodes"
    );
}

#[test]
fn inv_35_staggered_hover_interpolation_zero_churn_and_y_motion_only() {
    let hub = MockPredictionHub::new();
    let day_ms: i64 = 86_400_000;
    let start_ms = BASE_NOW_MS - 15 * day_ms;
    let specs = [
        ("st-0", "Early Alpha", 0.48, "macro"),
        ("st-1", "Early Beta", 0.32, "macro"),
        ("st-2", "Late Gamma", 0.55, "macro"),
        ("st-3", "Late Delta", 0.42, "macro"),
        ("st-4", "Late Epsilon", 0.28, "macro"),
        ("st-5", "Late Zeta", 0.16, "macro"),
    ];
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-inv35-staggered",
        "Staggered Hover Invariant Event",
        &specs,
        Some(false),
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

    let series: Vec<PredictionSeries> = legs
        .iter()
        .enumerate()
        .map(|(k, leg)| {
            let first_day = if k < 2 { 0 } else { 10 };
            let pts: Vec<PredictionPricePoint> = (first_day..=15)
                .map(|d| {
                    let wave = ((d as f64) * 0.45 + (k as f64) * 0.6).sin() * 0.08;
                    let p = (0.20 + (k as f64) * 0.11 + wave).clamp(0.05, 0.94);
                    PredictionPricePoint {
                        timestamp: ts(start_ms + d * day_ms),
                        probability: dec(p),
                    }
                })
                .collect();
            PredictionSeries {
                leg: leg.clone(),
                points: pts,
                candles: Vec::new(),
            }
        })
        .collect();
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                pinned_market_ids: specs.iter().map(|s| SmolStr::new(s.0)).collect(),
                chart_scale: ChartScale::Logit,
                curve_style: CurveStyle::Linear,
                subpanel_open: false,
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

    let plot_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    let y_mid = plot_r.origin.y.0 + plot_r.size.height.0 * 0.45;
    h.hover(plot_r.origin.x.0 + plot_r.size.width.0 * 0.12, y_mid);
    h.pump_until_idle(20);

    let nodes0 = h.dom_nodes().len();
    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    let mut layout_frames = 0usize;

    for i in 0..40usize {
        let frac = 0.12 + (i as f32 / 39.0) * 0.80;
        let x = plot_r.origin.x.0 + plot_r.size.width.0 * frac;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y_mid)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        if out.did_layout {
            layout_frames += 1;
        }
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert!(
        layout_frames <= 1,
        "40-step staggered scrub across 2->6 boundary should trigger at most 1 HoverCard resize layout, got {layout_frames}"
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );

    let stag_x = plot_r.origin.x.0 + plot_r.size.width.0 * 0.30;
    h.hover(stag_x, plot_r.origin.y.0 + plot_r.size.height.0 * 0.25);
    h.pump_until_idle(20);

    let br0 = h.headless.batch_rebuilds(h.win);
    let base1 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    for step in 1..=10usize {
        let y = plot_r.origin.y.0 + plot_r.size.height.0 * (0.25 + (step as f32) * 0.05);
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(stag_x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint && out.motion_only_update,
            "staggered zone Y move {step} must be pure motion_only_update, got {out:?}"
        );
        assert_eq!(h.dom_nodes().len(), nodes0);
    }
    assert_eq!(h.headless.batch_rebuilds(h.win) - br0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base1,
        0
    );
}

#[test]
fn inv_36_detail_splitter_live_drag_zero_mount_zero_slot_rebuild() {
    let (_, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Bottom,
        0.38,
        LogicalSize::new(px(1400.0), px(900.0)),
        Some(("m-00", DetailTab::YesNoChart)),
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    let (det_spl, bodies_host, det_dock_btn) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        (
            sub.detail_splitter(),
            sub.bodies_host(),
            det.dock_toggle_button_node().expect("det dock btn"),
        )
    };

    let sub0 = pm_widget(&h, &h.primary_pane).subpanel_mounts();
    let det0 = pm_widget(&h, &h.primary_pane).detail_panel_mounts();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let nodes0 = h.dom_nodes().len();

    let body_r = h.rect_of(bodies_host);
    let right_edge = body_r.origin.x.0 + body_r.size.width.0;
    let spl_r =
        node_effective_screen_rect(h.window(), det_spl).expect("detail splitter overlay right");
    let cy = spl_r.origin.y.0 + spl_r.size.height.0 * 0.5;
    let sp0 = LogicalPoint::new(px(spl_r.origin.x.0 + spl_r.size.width.0 * 0.5), px(cy));
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: sp0,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    for step in 0..24usize {
        let target_w = 320.0 + ((step % 12) as f32) * 28.0;
        let x = right_edge - target_w - 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        assert_eq!(
            h.dom_nodes().len(),
            nodes0,
            "DockRight splitter drag step {step} churned DOM nodes"
        );
    }
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(right_edge - 420.0), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);

    h.click_node(det_dock_btn);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom
    );
    assert_eq!(h.dom_nodes().len(), nodes0);

    let body_rb = h.rect_of(bodies_host);
    let bottom_edge = body_rb.origin.y.0 + body_rb.size.height.0;
    let spl_rb =
        node_effective_screen_rect(h.window(), det_spl).expect("detail splitter overlay bottom");
    let bx = spl_rb.origin.x.0 + spl_rb.size.width.0 * 0.5;
    let spb0 = LogicalPoint::new(px(bx), px(spl_rb.origin.y.0 + spl_rb.size.height.0 * 0.5));
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: spb0,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    for step in 0..24usize {
        let target_h = 210.0 + ((step % 12) as f32) * 12.0;
        let y = bottom_edge - target_h - 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(bx), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        assert_eq!(
            h.dom_nodes().len(),
            nodes0,
            "DockBottom splitter drag step {step} churned DOM nodes"
        );
    }
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(bx), px(bottom_edge - 260.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);

    assert_eq!(pm_widget(&h, &h.primary_pane).subpanel_mounts() - sub0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_panel_mounts() - det0,
        0
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(h.dom_nodes().len(), nodes0);
}

#[test]
fn inv_37_detail_dock_button_flip_zero_teardown_remount() {
    let (hub, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Bottom,
        0.38,
        LogicalSize::new(px(1400.0), px(900.0)),
        Some(("m-00", DetailTab::Book)),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(25);

    let det_dock_btn = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.inline_detail())
        .and_then(|d| d.dock_toggle_button_node())
        .expect("detail dock toggle btn");

    h.click_node(det_dock_btn);
    h.pump_until_idle(20);
    h.click_node(det_dock_btn);
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );

    let sub0 = pm_widget(&h, &h.primary_pane).subpanel_mounts();
    let det0 = pm_widget(&h, &h.primary_pane).detail_panel_mounts();
    let tb0 = pm_widget(&h, &h.primary_pane).toolbar_rebuilds();
    let book_subs0 = hub.rpc_counts().book_subs;
    let nodes0 = h.dom_nodes().len();

    for step in 0..10usize {
        let expected = if step % 2 == 0 {
            DetailHostMode::DockBottom
        } else {
            DetailHostMode::DockRight
        };
        let r = h.rect_of(det_dock_btn);
        h.headless.click(
            h.win,
            r.origin.x.0 + r.size.width.0 * 0.5,
            r.origin.y.0 + r.size.height.0 * 0.5,
        );
        let _ = h.pump_frame(16.6);
        assert_eq!(
            pm_widget(&h, &h.primary_pane).detail_host_mode(),
            expected,
            "Book flip step {step} must flip in 1 single frame"
        );
        h.pump_until_idle(15);
        assert_eq!(h.dom_nodes().len(), nodes0);
    }

    h.click_text("Binary");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h.pump_until_idle(25);
    let nodes_chart = h.dom_nodes().len();
    for step in 0..4usize {
        let expected = if step % 2 == 0 {
            DetailHostMode::DockBottom
        } else {
            DetailHostMode::DockRight
        };
        let r = h.rect_of(det_dock_btn);
        h.headless.click(
            h.win,
            r.origin.x.0 + r.size.width.0 * 0.5,
            r.origin.y.0 + r.size.height.0 * 0.5,
        );
        let _ = h.pump_frame(16.6);
        assert_eq!(
            pm_widget(&h, &h.primary_pane).detail_host_mode(),
            expected,
            "YesNoChart flip step {step} must flip in 1 single frame"
        );
        h.pump_until_idle(15);
        assert_eq!(h.dom_nodes().len(), nodes_chart);
    }

    assert_eq!(pm_widget(&h, &h.primary_pane).subpanel_mounts() - sub0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_panel_mounts() - det0,
        0
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).toolbar_rebuilds() - tb0, 0);
    assert_eq!(hub.rpc_counts().book_subs - book_subs0, 0);
}

#[test]
fn inv_38_tall_4k_scanner_and_outcomes_scroll_zero_steady_state_churn() {
    let hub_s = MockPredictionHub::new();
    hub_s.set_venue_loaded(VenueId::Polymarket, true);
    hub_s.set_venue_loaded(VenueId::Kalshi, true);
    hub_s.set_venue_loaded(VenueId::Hyperliquid, true);
    let cards = make_scanner_cards(150, BASE_NOW_MS);
    for v in [VenueId::Polymarket, VenueId::Kalshi, VenueId::Hyperliquid] {
        let vc: Vec<_> = cards
            .iter()
            .filter(|c| c.event.route.venue == v)
            .cloned()
            .collect();
        hub_s.set_scanner_page(
            v,
            PredictionEventsPage {
                events: vc,
                categories: Vec::new(),
                next_cursor: None,
            },
        );
    }
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h_scan = mount_single_pane(
        InstrumentTabsConfig::empty(),
        hub_s,
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1280.0), px(860.0)),
    );
    wait_scanner_ready(&mut h_scan, 150);

    h_scan.headless.resize_window(
        h_scan.win,
        LogicalSize::new(px(2560.0), px(1440.0)),
        ScaleFactor::ONE,
    );
    h_scan.pump_until_idle(25);
    let vis_scan = pm_widget(&h_scan, &h_scan.primary_pane)
        .scanner_view()
        .expect("scanner")
        .visible_row_nodes()
        .len();
    assert!(
        vis_scan > 35,
        "4K scanner must render > 35 active rows, got {vis_scan}"
    );
    let scan_nodes_4k = h_scan.dom_nodes().len();
    let scan_mounts0 = pm_widget(&h_scan, &h_scan.primary_pane).scanner_mounts();
    let scan_tb0 = pm_widget(&h_scan, &h_scan.primary_pane).toolbar_rebuilds();

    let scan_slot_r = h_scan.rect_of(
        pm_widget(&h_scan, &h_scan.primary_pane)
            .scanner_view()
            .expect("sv")
            .list_slot(),
    );
    let sx = scan_slot_r.origin.x.0 + scan_slot_r.size.width.0 * 0.5;
    let sy = scan_slot_r.origin.y.0 + scan_slot_r.size.height.0 * 0.5;
    for step in 0..24usize {
        let dy = if step < 12 { 180.0 } else { -180.0 };
        h_scan.wheel_px(sx, sy, 0.0, dy, Modifiers::empty());
        assert_eq!(h_scan.dom_nodes().len(), scan_nodes_4k);
    }
    for _ in 0..2 {
        h_scan.headless.resize_window(
            h_scan.win,
            LogicalSize::new(px(1280.0), px(860.0)),
            ScaleFactor::ONE,
        );
        h_scan.pump_until_idle(90);
        assert_eq!(h_scan.dom_nodes().len(), scan_nodes_4k);
        h_scan.headless.resize_window(
            h_scan.win,
            LogicalSize::new(px(2560.0), px(1440.0)),
            ScaleFactor::ONE,
        );
        h_scan.pump_until_idle(90);
        assert_eq!(h_scan.dom_nodes().len(), scan_nodes_4k);
    }
    assert_eq!(
        pm_widget(&h_scan, &h_scan.primary_pane).scanner_mounts() - scan_mounts0,
        0
    );
    assert_eq!(
        pm_widget(&h_scan, &h_scan.primary_pane).toolbar_rebuilds() - scan_tb0,
        0
    );
    drop(h_scan);

    let (_, _, _, mut h_out) = spawn_monitor_6_curves(PrimarySubpanelTab::Outcomes, None, 100);
    h_out.headless.resize_window(
        h_out.win,
        LogicalSize::new(px(2560.0), px(1440.0)),
        ScaleFactor::ONE,
    );
    h_out.pump_until_idle(25);
    let vis_out = pm_widget(&h_out, &h_out.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .expect("outcomes")
        .visible_row_nodes()
        .len();
    assert!(
        vis_out > 40,
        "4K outcomes must render > 40 active rows, got {vis_out}"
    );
    let out_nodes_4k = h_out.dom_nodes().len();
    let out_sub0 = pm_widget(&h_out, &h_out.primary_pane).subpanel_mounts();
    let out_tb0 = pm_widget(&h_out, &h_out.primary_pane).toolbar_rebuilds();

    let out_slot_r = h_out.rect_of(
        pm_widget(&h_out, &h_out.primary_pane)
            .subpanel()
            .and_then(|s| s.outcomes())
            .expect("ov")
            .list_slot(),
    );
    let ox = out_slot_r.origin.x.0 + out_slot_r.size.width.0 * 0.5;
    let oy = out_slot_r.origin.y.0 + out_slot_r.size.height.0 * 0.5;
    for step in 0..24usize {
        let dy = if step < 12 { 180.0 } else { -180.0 };
        h_out.wheel_px(ox, oy, 0.0, dy, Modifiers::empty());
        assert_eq!(h_out.dom_nodes().len(), out_nodes_4k);
    }
    for _ in 0..2 {
        h_out.headless.resize_window(
            h_out.win,
            LogicalSize::new(px(1280.0), px(860.0)),
            ScaleFactor::ONE,
        );
        h_out.pump_until_idle(90);
        assert_eq!(h_out.dom_nodes().len(), out_nodes_4k);
        h_out.headless.resize_window(
            h_out.win,
            LogicalSize::new(px(2560.0), px(1440.0)),
            ScaleFactor::ONE,
        );
        h_out.pump_until_idle(90);
        assert_eq!(h_out.dom_nodes().len(), out_nodes_4k);
    }
    assert_eq!(
        pm_widget(&h_out, &h_out.primary_pane).subpanel_mounts() - out_sub0,
        0
    );
    assert_eq!(
        pm_widget(&h_out, &h_out.primary_pane).toolbar_rebuilds() - out_tb0,
        0
    );
}

#[test]
fn inv_39_clean_empty_state_ready_roundtrip_zero_dom_leak() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-inv39-roundtrip",
        "Clean Empty Roundtrip Zero Leak Event",
        &[
            ("m-pop", "Populated Market", 0.58, "macro"),
            ("m-empty", "Empty Market", 0.24, "macro"),
            ("m-nobook", "NoBook Market", 0.18, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let pop_yes = detail.markets[0].legs[0].leg.clone();
    let pop_no = detail.markets[0].legs[1].leg.clone();
    let empty_yes = detail.markets[1].legs[0].leg.clone();
    let nobook_yes = detail.markets[2].legs[0].leg.clone();
    hub.set_event_detail(detail);

    let pop_series = make_series_for_range(
        &[pop_yes.clone(), pop_no],
        PredictionRange::All,
        48,
        BASE_NOW_MS,
        false,
    );
    hub.set_series_default(ev.clone(), pop_series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(pop_series));

    let pop_book = make_book(pop_yes.clone(), 32, Decimal::new(1, 2), BASE_NOW_MS);
    hub.set_book(pop_yes.clone(), Ok(pop_book));
    hub.set_book(
        empty_yes.clone(),
        Ok(PredictionOrderBook {
            leg: empty_yes.clone(),
            tick_size: Decimal::new(1, 2),
            bids: Vec::new(),
            asks: Vec::new(),
            last_trade_price: None,
            timestamp: ts(BASE_NOW_MS),
        }),
    );
    hub.set_book(nobook_yes.clone(), Err(MarketError::NoOrderBook));

    hub.set_trades(
        pop_yes.clone(),
        Ok(make_trades(&pop_yes, 32, BASE_NOW_MS, 8)),
    );
    hub.set_trades(empty_yes, Ok(Vec::new()));
    hub.set_trades(nobook_yes, Ok(Vec::new()));

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                pinned_market_ids: vec![SmolStr::new_static("m-pop")],
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-pop")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h.pump_until_idle(25);
    let det_mounts0 = pm_widget(&h, &h.primary_pane).detail_panel_mounts();

    let mut chart_pop_nodes = None;
    for cycle in 0..3usize {
        click_outcome_row_by_label(&mut h, "Empty Market");
        h.pump_until(Duration::from_secs(3), |harness| {
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("No probability history available"))
        });
        h.pump_until_idle(25);
        for f in 0..30 {
            let out = h.pump_frame(16.6);
            assert!(
                !out.did_layout && !out.did_paint,
                "Detail YesNoChart empty idle frame {f} cycle {cycle} was not idle: {out:?}"
            );
        }
        click_outcome_row_by_label(&mut h, "Populated Market");
        h.pump_until(Duration::from_secs(3), |harness| {
            pm_widget(harness, &harness.primary_pane)
                .detail_viewport()
                .has_data
        });
        h.pump_until_idle(25);
        let n = h.dom_nodes().len();
        if let Some(prev) = chart_pop_nodes {
            assert_eq!(n, prev, "Detail YesNoChart roundtrip leaked DOM nodes");
        } else {
            chart_pop_nodes = Some(n);
        }
    }

    h.click_text("Order Book");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
    });
    h.pump_until_idle(25);
    let mut book_pop_nodes = None;
    for cycle in 0..3usize {
        let (empty_label, expected_msg) = if cycle % 2 == 0 {
            ("Empty Market", "Order book is empty")
        } else {
            ("NoBook Market", "No order book available for this market")
        };
        click_outcome_row_by_label(&mut h, empty_label);
        h.pump_until(Duration::from_secs(3), |harness| {
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains(expected_msg))
        });
        h.pump_until_idle(25);
        for f in 0..30 {
            let out = h.pump_frame(16.6);
            assert!(
                !out.did_layout && !out.did_paint,
                "Detail Book empty idle frame {f} cycle {cycle} was not idle: {out:?}"
            );
        }
        click_outcome_row_by_label(&mut h, "Populated Market");
        h.pump_until(Duration::from_secs(3), |harness| {
            !pm_widget(harness, &harness.primary_pane)
                .book_snapshot()
                .bids
                .is_empty()
        });
        h.pump_until_idle(25);
        let n = h.dom_nodes().len();
        if let Some(prev) = book_pop_nodes {
            assert_eq!(n, prev, "Detail Book roundtrip leaked DOM nodes");
        } else {
            book_pop_nodes = Some(n);
        }
    }

    h.click_text("Depth");
    h.pump_until_idle(25);
    let mut depth_pop_nodes = None;
    for cycle in 0..3usize {
        let (empty_label, expected_msg) = if cycle % 2 == 0 {
            ("Empty Market", "Depth is empty")
        } else {
            ("NoBook Market", "No depth data available")
        };
        click_outcome_row_by_label(&mut h, empty_label);
        h.pump_until(Duration::from_secs(3), |harness| {
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains(expected_msg))
        });
        h.pump_until_idle(25);
        for f in 0..30 {
            let out = h.pump_frame(16.6);
            assert!(
                !out.did_layout && !out.did_paint,
                "Detail Depth empty idle frame {f} cycle {cycle} was not idle: {out:?}"
            );
        }
        click_outcome_row_by_label(&mut h, "Populated Market");
        h.pump_until(Duration::from_secs(3), |harness| {
            !pm_widget(harness, &harness.primary_pane)
                .book_snapshot()
                .bids
                .is_empty()
        });
        h.pump_until_idle(25);
        let n = h.dom_nodes().len();
        if let Some(prev) = depth_pop_nodes {
            assert_eq!(n, prev, "Detail Depth roundtrip leaked DOM nodes");
        } else {
            depth_pop_nodes = Some(n);
        }
    }

    h.click_text("Trades");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
    });
    h.pump_until_idle(25);
    let mut trades_pop_nodes = None;
    for cycle in 0..3usize {
        click_outcome_row_by_label(&mut h, "Empty Market");
        h.pump_until(Duration::from_secs(3), |harness| {
            harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("No recent trades"))
        });
        h.pump_until_idle(25);
        for f in 0..30 {
            let out = h.pump_frame(16.6);
            assert!(
                !out.did_layout && !out.did_paint,
                "Detail Trades empty idle frame {f} cycle {cycle} was not idle: {out:?}"
            );
        }
        click_outcome_row_by_label(&mut h, "Populated Market");
        h.pump_until(Duration::from_secs(3), |harness| {
            !pm_widget(harness, &harness.primary_pane)
                .trades()
                .is_empty()
        });
        h.pump_until_idle(25);
        let n = h.dom_nodes().len();
        if let Some(prev) = trades_pop_nodes {
            assert_eq!(n, prev, "Detail Trades roundtrip leaked DOM nodes");
        } else {
            trades_pop_nodes = Some(n);
        }
    }

    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_panel_mounts() - det_mounts0,
        0
    );
}

fn inv_effective_fill(window: &ui::app::Window, node: ui::tree::NodeId) -> Color {
    window
        .node_motion(node)
        .fill
        .or_else(|| window.visual_style(node).map(|v| v.background))
        .unwrap_or(Color::TRANSPARENT)
}

fn inv_colors_close(a: Color, b: Color) -> bool {
    let ca = a.to_srgb_u8();
    let cb = b.to_srgb_u8();
    ca[0].abs_diff(cb[0]) <= 3
        && ca[1].abs_diff(cb[1]) <= 3
        && ca[2].abs_diff(cb[2]) <= 3
        && ca[3].abs_diff(cb[3]) <= 3
}

#[test]
fn inv_40_splitter_drag_zero_frame_sync_book_depth_trades_outcomes_zero_double_build() {
    let (hub, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Bottom,
        0.38,
        LogicalSize::new(px(1400.0), px(960.0)),
        Some(("m-00", DetailTab::Book)),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(25);

    let (det_spl, bodies_host, det_dock_btn) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        (
            sub.detail_splitter(),
            sub.bodies_host(),
            det.dock_toggle_button_node().expect("det dock btn"),
        )
    };

    let nodes_book = h.dom_nodes().len();
    let body_r = h.rect_of(bodies_host);
    let right_edge = body_r.origin.x.0 + body_r.size.width.0;
    let spl_r = node_effective_screen_rect(h.window(), det_spl).expect("det_spl overlay");
    let cy = spl_r.origin.y.0 + spl_r.size.height.0 * 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(spl_r.origin.x.0 + spl_r.size.width.0 * 0.5), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    for step in 0..24usize {
        let target_w = 300.0 + ((step % 12) as f32) * 30.0;
        let x = right_edge - target_w - 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
        assert_eq!(
            h.dom_nodes().len(),
            nodes_book,
            "Book drag step {step} churned DOM nodes"
        );
        let w = pm_widget(&h, &h.primary_pane);
        let bv = w.subpanel().and_then(|s| s.book()).expect("book");
        let bid_slot_r = h.rect_of(bv.bids_slot());
        let (bid_bar, _) = bv.side_bar_and_row(false, 0).expect("bid 0");
        let bar_r = node_effective_screen_rect(h.window(), bid_bar).expect("bid bar");
        assert!(
            (bar_r.right().0 - bid_slot_r.right().0).abs() <= 1.5,
            "Book drag step {step}: bar not synced on same frame"
        );
        assert!(
            !h.window().has_active_animations_for(bid_bar),
            "Book drag step {step}: spring tail leaked during drag"
        );
    }
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(right_edge - 420.0 - 0.5), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);

    h.click_text("Binary");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h.pump_until_idle(25);
    let nodes_chart = h.dom_nodes().len();
    let spl_rc = node_effective_screen_rect(h.window(), det_spl).expect("det_spl chart");
    let cyc = spl_rc.origin.y.0 + spl_rc.size.height.0 * 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(spl_rc.origin.x.0 + spl_rc.size.width.0 * 0.5), px(cyc)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    for step in 0..12usize {
        let main_b0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
        let det_b0 = pm_widget(&h, &h.primary_pane).detail_base_chart_builds();
        let target_w = 320.0 + ((step % 6) as f32) * 44.0;
        let x = right_edge - target_w - 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(cyc)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
        let main_db = pm_widget(&h, &h.primary_pane).base_chart_builds() - main_b0;
        let det_db = pm_widget(&h, &h.primary_pane).detail_base_chart_builds() - det_b0;
        assert_eq!(main_db, 0, "detail drag must not rebuild Main chart");
        assert!(
            det_db <= 1,
            "detail drag step {step} double-built Detail chart ({det_db} builds)"
        );
        assert_eq!(h.dom_nodes().len(), nodes_chart);
    }
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(right_edge - 420.0 - 0.5), px(cyc)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);

    for tab in ["Depth", "Trades"] {
        h.click_text(tab);
        h.pump_until_idle(25);
        let nodes_t = h.dom_nodes().len();
        let sr = node_effective_screen_rect(h.window(), det_spl).expect("det_spl tab");
        let ty = sr.origin.y.0 + sr.size.height.0 * 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerDown {
                position: LogicalPoint::new(px(sr.origin.x.0 + sr.size.width.0 * 0.5), px(ty)),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        for step in 0..8usize {
            let target_w = 320.0 + ((step % 4) as f32) * 50.0;
            h.headless.inject_input(
                h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(right_edge - target_w - 0.5), px(ty)),
                    modifiers: Modifiers::empty(),
                },
            );
            let _ = h.pump_frame(16.6);
            assert_eq!(
                h.dom_nodes().len(),
                nodes_t,
                "{tab} drag step {step} churned DOM"
            );
        }
        h.headless.inject_input(
            h.win,
            InputKind::PointerUp {
                position: LogicalPoint::new(px(right_edge - 420.0 - 0.5), px(ty)),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_until_idle(20);
    }

    h.click_text("Order Book");
    h.pump_until_idle(20);
    h.click_node(det_dock_btn);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom
    );
    let nodes_bot = h.dom_nodes().len();
    let body_rb = h.rect_of(bodies_host);
    let bottom_edge = body_rb.origin.y.0 + body_rb.size.height.0;
    let spl_rb = node_effective_screen_rect(h.window(), det_spl).expect("det_spl bottom");
    let bx = spl_rb.origin.x.0 + spl_rb.size.width.0 * 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(bx), px(spl_rb.origin.y.0 + spl_rb.size.height.0 * 0.5)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    for step in 0..12usize {
        let target_h = 220.0 + ((step % 6) as f32) * 28.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(bx), px(bottom_edge - target_h - 0.5)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
        assert_eq!(h.dom_nodes().len(), nodes_bot);
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book");
        let mid_r = h.rect_of(bv.mid_bar());
        let (_, ask0) = bv.side_bar_and_row(true, 0).expect("ask0");
        assert!((mid_r.origin.y.0 - h.visual_rect_of(ask0).bottom().0).abs() <= 2.5);
    }
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(bx), px(bottom_edge - 260.0 - 0.5)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    for f in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "post-drag settle frame {f} not idle: {out:?}"
        );
    }
}

#[test]
fn inv_41_brand_loader_all_9_surfaces_enter_exit_and_hidden_tab_suspend_zero_idle_anim() {
    let hub = MockPredictionHub::new();
    hub.set_venue_state(VenueId::Polymarket, VenueLoadState::Loading);
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-inv41",
        "All 9 Surfaces BrandLoader Invariant Event",
        &[
            ("i41-0", "Market Alpha", 0.58, "macro"),
            ("i41-1", "Market Beta", 0.42, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let all_legs: Vec<_> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    let all_series = make_series_for_range(&all_legs, PredictionRange::All, 32, BASE_NOW_MS, false);
    let mut cards = make_scanner_cards(12, BASE_NOW_MS);
    for (i, c) in cards.iter_mut().enumerate() {
        c.event.route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
        c.event.event_id = format_smolstr!("i41-sc-{i:02}");
    }
    let scan_page = PredictionEventsPage {
        events: cards,
        categories: Vec::new(),
        next_cursor: None,
    };
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry {
                id: widget::persistence::TabId::generate(),
                selection: Some(event_selection(&ev)),
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(ev.clone()),
                    subpanel_dock: SubPanelDock::Bottom,
                    split_ratio: 0.42,
                    primary_tab: PrimarySubpanelTab::Outcomes,
                    detail_market_id: Some(SmolStr::new_static("i41-0")),
                    detail_tab: DetailTab::Book,
                    ..PredictionMarketTabConfig::default()
                },
            },
            InstrumentTabEntry {
                id: widget::persistence::TabId::generate(),
                selection: None,
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Scanner,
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
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    h.pump_frames(4, 16.6);
    assert_eq!(all_visible_brand_loaders(h.window()).len(), 1);

    let detail_tx = hub.gate_event_detail_response();
    let main_ser_tx = hub.gate_series_response(Some(PredictionRange::All));
    let book_tx = hub.gate_book_response();
    hub.set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    h.host.venue_states.sync_from_directory(hub.as_ref());
    h.pump_frames(4, 16.6);
    assert_eq!(all_visible_brand_loaders(h.window()).len(), 1);

    hub.set_scanner_page(VenueId::Polymarket, scan_page);
    let labels = pm_widget(&h, &h.primary_pane).tab_labels(&h.host);
    h.click_a11y(accesskit::Role::Tab, labels[1].as_str());
    wait_scanner_ready(&mut h, 12);
    assert!(
        all_visible_brand_loaders(h.window()).is_empty(),
        "switching away from loading Monitor tab must suspend Pane loader"
    );
    assert!(
        !h.window().has_active_animations(),
        "deactivating loading Monitor tab must leave zero running animations"
    );

    let detail_tx2 = hub.gate_event_detail_response();
    let labels2 = pm_widget(&h, &h.primary_pane).tab_labels(&h.host);
    h.click_a11y(accesskit::Role::Tab, labels2[0].as_str());
    h.pump_frames(4, 16.6);
    let _ = detail_tx.send(Ok(detail.clone()));
    let _ = detail_tx2.send(Ok(detail.clone()));
    hub.set_event_detail(detail);
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some()
    });
    h.pump_frames(4, 16.6);
    assert!(
        !all_visible_brand_loaders(h.window()).is_empty(),
        "Main chart & Book must show BrandLoader while gated"
    );

    h.click_a11y(accesskit::Role::Tab, "Depth");
    h.pump_frames(3, 16.6);
    let trades_tx = hub.gate_trades_response();
    h.click_a11y(accesskit::Role::Tab, "Trades");
    h.pump_frames(3, 16.6);
    h.click_a11y(accesskit::Role::Tab, "Binary");
    h.pump_frames(3, 16.6);
    h.click_a11y(accesskit::Role::Tab, "Rules");
    h.pump_frames(3, 16.6);
    h.click_a11y(accesskit::Role::Button, "Collapse sub-panel");
    h.pump_frames(3, 16.6);

    let sc_btn = pm_widget(&h, &h.primary_pane).monitor_scanner_button();
    h.click_node(sc_btn);
    wait_scanner_ready(&mut h, 12);
    assert!(
        all_visible_brand_loaders(h.window()).is_empty(),
        "Monitor -> Scanner while loading must suspend all Monitor BrandLoaders"
    );
    assert!(
        !h.window().has_active_animations(),
        "Monitor -> Scanner mid-load must leave zero running animations"
    );

    hub.set_series_default(ev.clone(), all_series.clone());
    hub.set_series_for_range(ev, PredictionRange::All, Ok(all_series.clone()));
    for l in &all_legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 20, Decimal::new(1, 2), BASE_NOW_MS)),
        );
        hub.set_trades(l.clone(), Ok(make_trades(l, 16, BASE_NOW_MS, 0)));
    }
    let _ = main_ser_tx.send(Ok(all_series));
    let _ = book_tx.send(Ok(make_book(
        all_legs[0].clone(),
        20,
        Decimal::new(1, 2),
        BASE_NOW_MS,
    )));
    let _ = trades_tx.send(Ok(make_trades(&all_legs[0], 16, BASE_NOW_MS, 0)));

    h.click_a11y(accesskit::Role::Button, "Back to Event");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .viewport()
            .has_data
    });
    h.click_a11y(accesskit::Role::Button, "Expand sub-panel");
    h.pump_until_idle(25);
    h.click_a11y(accesskit::Role::Tab, "Outcomes");
    h.pump_until_idle(25);
    for tab in [
        "Order Book",
        "Depth",
        "Trades",
        "Binary",
        "Rules",
        "Outcomes",
    ] {
        h.click_a11y(accesskit::Role::Tab, tab);
        h.pump_until_idle(25);
    }

    assert!(all_visible_brand_loaders(h.window()).is_empty());
    assert!(
        !h.window().has_active_animations(),
        "all 9 surfaces settled must have zero active animations"
    );
    let settled_nodes = h.dom_nodes().len();
    for f in 0..30 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "inv_41 idle frame {f} was not idle: {out:?}"
        );
    }

    let roundtrip_main_tx = hub.gate_series_response(Some(PredictionRange::Hour1));
    let roundtrip_det_tx = hub.gate_series_response(Some(PredictionRange::Hour1));
    h.click_text("1H");
    h.pump_frames(4, 16.6);
    assert!(!all_visible_brand_loaders(h.window()).is_empty());
    let h1_series =
        make_series_for_range(&all_legs, PredictionRange::Hour1, 24, BASE_NOW_MS, false);
    let _ = roundtrip_main_tx.send(Ok(h1_series.clone()));
    let _ = roundtrip_det_tx.send(Ok(h1_series));
    h.pump_until(Duration::from_secs(3), |harness| {
        all_visible_brand_loaders(harness.window()).is_empty()
    });
    h.click_text("ALL");
    h.pump_until_idle(25);
    assert_eq!(
        h.dom_nodes().len(),
        settled_nodes,
        "Loading -> Ready roundtrip leaked DOM nodes"
    );
    assert!(!h.window().has_active_animations());
}

#[test]
fn inv_42_splitter_overlay_hover_press_paint_only_zero_layout_and_t_junction() {
    let (_, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Bottom,
        0.42,
        LogicalSize::new(px(1400.0), px(900.0)),
        Some(("m-00", DetailTab::YesNoChart)),
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    let theme = Theme::dark();
    let (main_spl, main_hl, det_spl, det_hl, dock_btn) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        (
            sub.splitter(),
            sub.splitter_hairline(),
            sub.detail_splitter(),
            sub.detail_divider_hairline(),
            sub.dock_toggle_node(),
        )
    };

    for pass in 0..2usize {
        if pass == 1 {
            h.click_node(dock_btn);
            h.pump_until_idle(25);
        }
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let main_hl_r = h.rect_of(main_hl);
        let main_spl_r =
            node_effective_screen_rect(h.window(), main_spl).expect("main splitter overlay");
        let det_hl_r = h.rect_of(det_hl);
        let det_spl_r =
            node_effective_screen_rect(h.window(), det_spl).expect("detail splitter overlay");
        if pass == 0 {
            assert!((main_hl_r.size.height.0 - 1.0).abs() <= 0.5);
            assert!((main_spl_r.size.height.0 - 6.0).abs() <= 0.5);
            assert!((det_hl_r.size.width.0 - 1.0).abs() <= 0.5);
            assert!((det_spl_r.size.width.0 - 6.0).abs() <= 0.5);
            let out_r = h.rect_of(sub.outcomes_list_slot());
            let det_r = h.rect_of(sub.detail_inline_slot());
            assert!(((out_r.right().0 + 1.0) - det_r.origin.x.0).abs() <= 0.6);
        } else {
            assert!((main_hl_r.size.width.0 - 1.0).abs() <= 0.5);
            assert!((main_spl_r.size.width.0 - 6.0).abs() <= 0.5);
            let chart_r = h.rect_of(sub.chart_slot());
            let insp_r = h.rect_of(sub.inspector_slot());
            assert!(((chart_r.right().0 + 1.0) - insp_r.origin.x.0).abs() <= 0.6);
        }

        let nodes0 = h.dom_nodes().len();
        for (label, spl_r, hl) in [
            ("main_splitter", main_spl_r, main_hl),
            ("detail_splitter", det_spl_r, det_hl),
        ] {
            let cx = spl_r.origin.x.0 + spl_r.size.width.0 * 0.5;
            let cy = spl_r.origin.y.0 + spl_r.size.height.0 * 0.5;
            h.headless.inject_input(
                h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(cx), px(cy)),
                    modifiers: Modifiers::empty(),
                },
            );
            for _ in 0..8 {
                let out = h.pump_frame(16.6);
                assert!(
                    !out.did_layout,
                    "pass {pass} {label} hover triggered layout: {out:?}"
                );
                assert_eq!(h.dom_nodes().len(), nodes0);
            }
            assert!(inv_colors_close(
                inv_effective_fill(h.window(), hl),
                theme.palette.accent
            ));

            h.headless.inject_input(
                h.win,
                InputKind::PointerDown {
                    position: LogicalPoint::new(px(cx), px(cy)),
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            let out_down = h.pump_frame(16.6);
            assert!(
                !out_down.did_layout,
                "pass {pass} {label} PointerDown triggered layout: {out_down:?}"
            );
            assert_eq!(h.dom_nodes().len(), nodes0);

            h.headless.inject_input(
                h.win,
                InputKind::PointerUp {
                    position: LogicalPoint::new(px(cx), px(cy)),
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            let out_up = h.pump_frame(16.6);
            assert!(
                !out_up.did_layout,
                "pass {pass} {label} PointerUp triggered layout: {out_up:?}"
            );
            assert_eq!(h.dom_nodes().len(), nodes0);

            h.headless.inject_input(
                h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(4.0), px(4.0)),
                    modifiers: Modifiers::empty(),
                },
            );
            for _ in 0..8 {
                let out = h.pump_frame(16.6);
                assert!(
                    !out.did_layout,
                    "pass {pass} {label} hover leave triggered layout: {out:?}"
                );
                assert_eq!(h.dom_nodes().len(), nodes0);
            }
            assert!(inv_colors_close(
                inv_effective_fill(h.window(), hl),
                theme.palette.divider
            ));
        }
    }
}

#[test]
fn inv_43_ai_translation_lazy_load_cancel_and_stale_generation_zero_churn() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-inv43",
        "AI Translation Zero Churn Invariant Event",
        &[
            ("tr-0", "Outcome Zero", 0.60, "macro"),
            ("tr-1", "Outcome One", 0.40, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let all_legs: Vec<_> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&all_legs, PredictionRange::All, 32, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

    let translator = MockTranslator::new(MockTranslatorMode::Standby);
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
        Some(Arc::clone(&translator)),
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(25);

    let nodes_idle = h.dom_nodes().len();
    assert_eq!(translator.ensure_model_loaded_calls(), 0);
    assert_eq!(translator.call_count(), 0);
    for f in 0..30 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "Standby idle startup frame {f} was not idle: {out:?}"
        );
    }

    translator.set_mode(MockTranslatorMode::Standby);
    for f in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "duplicate Standby status frame {f} caused churn: {out:?}"
        );
    }

    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_frames(4, 16.6);
    assert_eq!(translator.ensure_model_loaded_calls(), 1);
    assert_eq!(translator.call_count(), 0);

    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_until_idle(25);
    assert!(!h.window().has_active_animations());
    translator.set_mode(MockTranslatorMode::Ready);
    for f in 0..15 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "Ready arrival after cancelled load frame {f} caused churn: {out:?}"
        );
    }
    assert_eq!(
        translator.call_count(),
        0,
        "cancelling during Loading must not translate when Ready later arrives"
    );

    let (mut items_rx, res_tx) = translator.gate_next_batch();
    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_until(Duration::from_secs(3), |_| items_rx.try_recv().is_ok());
    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_until(Duration::from_secs(2), |_| res_tx.is_closed());
    h.pump_until_idle(25);
    assert!(pm_widget(&h, &h.primary_pane).translations().is_empty());

    h.click_a11y(accesskit::Role::Button, "翻译");
    h.hover(4.0, 4.0);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .translations()
            .is_empty()
            && !harness.window().has_active_animations()
    });
    h.pump_until_idle(40);
    let nodes_settled = h.dom_nodes().len();
    for f in 0..30 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "post-translation idle frame {f} was not idle: {out:?}"
        );
        assert_eq!(h.dom_nodes().len(), nodes_settled);
    }
    assert!(nodes_settled <= nodes_idle + 8);
}

#[test]
fn inv_44_book_hover_cursor_follow_same_row_motion_only_side_switch_and_leave() {
    let (hub, _, _, _, mut h) = spawn_dual_chart_monitor(
        SubPanelDock::Right,
        0.25,
        LogicalSize::new(px(1400.0), px(760.0)),
        Some(("m-00", DetailTab::Book)),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .asks
            .is_empty()
            && !pm_widget(harness, &harness.primary_pane)
                .book_snapshot()
                .bids
                .is_empty()
            && hub.active_book_streams() >= 1
    });
    h.pump_until_idle(25);

    let (ask_r, bid_r) = {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book");
        let (_, ask_row) = bv.side_bar_and_row(true, 1).expect("ask row 1");
        let (_, bid_row) = bv.side_bar_and_row(false, 1).expect("bid row 1");
        (h.visual_rect_of(ask_row), h.visual_rect_of(bid_row))
    };

    let vp_w = h.window().viewport().width.0;
    let ask_cy = ask_r.origin.y.0 + ask_r.size.height.0 * 0.5;
    let start_x = ask_r.origin.x.0 + 20.0;
    h.hover(start_x, ask_cy);
    h.pump_until_idle(30);

    let hc_node = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.book())
        .and_then(|b| b.hover_card_node())
        .expect("book hover card visible");
    let card_w = h.visual_rect_of(hc_node).size.width.0;
    assert!(card_w > 100.0);

    let expected_x = |cursor_x: f32| {
        if cursor_x + 12.0 + card_w + 8.0 <= vp_w {
            cursor_x + 12.0
        } else {
            (cursor_x - card_w - 12.0).max(8.0)
        }
    };

    let init_rect = h.visual_rect_of(hc_node);
    assert!(
        (init_rect.origin.x.0 - expected_x(start_x)).abs() <= 1.0,
        "initial book card x={} expected {}",
        init_rect.origin.x.0,
        expected_x(start_x)
    );
    assert!(
        (init_rect.origin.y.0 - ask_cy).abs() <= 1.0,
        "initial book card y={} expected {}",
        init_rect.origin.y.0,
        ask_cy
    );

    let nodes0 = h.dom_nodes().len();
    let rebuilds0 = h.headless.batch_rebuilds(h.win);
    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    let mut prev_rect = init_rect;
    let mut right_side_seen = start_x + 12.0 + card_w + 8.0 <= vp_w;
    let mut left_flip_seen = !right_side_seen;

    let sweep_span = (ask_r.size.width.0 - 52.0).max(40.0);
    for step in 1..=8usize {
        let frac = (step as f32) / 8.0;
        let px_x = start_x + sweep_span * frac;
        let px_y = ask_cy + (((step % 3) as f32) - 1.0) * 2.0;
        if px_x + 12.0 + card_w + 8.0 <= vp_w {
            right_side_seen = true;
        } else {
            left_flip_seen = true;
        }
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
            "ask same-row follow step {step} expected motion_only_update: did_layout={} did_paint={} motion_only={}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update
        );
        assert_eq!(h.headless.batch_rebuilds(h.win) - rebuilds0, 0);
        assert_eq!(h.dom_nodes().len(), nodes0);
        let next_rect = h.visual_rect_of(hc_node);
        let exp_x = expected_x(px_x);
        assert!(
            (next_rect.origin.x.0 - exp_x).abs() <= 1.0,
            "step {step} card x={} expected {exp_x}",
            next_rect.origin.x.0
        );
        assert!((next_rect.origin.y.0 - px_y).abs() <= 1.0);
        assert_ne!(next_rect.origin.x, prev_rect.origin.x);
        prev_rect = next_rect;
    }
    assert!(
        right_side_seen && left_flip_seen,
        "expected both right-of-cursor placement and right-edge left flip during ask row sweep (ask_r={ask_r:?} card_w={card_w} vp_w={vp_w})"
    );

    let bid_cy = bid_r.origin.y.0 + bid_r.size.height.0 * 0.5;
    let bid_start_x = bid_r.origin.x.0 + 24.0;
    h.hover(bid_start_x, bid_cy);
    h.pump_until_idle(30);
    let bid_hc = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.book())
        .and_then(|b| b.hover_card_node())
        .expect("switching from ask to bid must keep book hover card visible");
    assert_eq!(bid_hc, hc_node);
    let proj = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .book_proj_line();
    assert!(ui::headless::effective_opacity(h.window(), proj) > 0.5);

    let bid_rebuilds0 = h.headless.batch_rebuilds(h.win);
    for step in 1..=4usize {
        let px_x = bid_start_x + (step as f32) * 20.0;
        let px_y = bid_cy + (((step % 2) as f32) * 2.0 - 1.0);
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
            "bid same-row follow step {step} expected motion_only_update: did_layout={} did_paint={} motion_only={}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update
        );
        assert_eq!(h.headless.batch_rebuilds(h.win) - bid_rebuilds0, 0);
        assert_eq!(h.dom_nodes().len(), nodes0);
        let next_rect = h.visual_rect_of(hc_node);
        assert!((next_rect.origin.x.0 - expected_x(px_x)).abs() <= 1.0);
        assert!((next_rect.origin.y.0 - px_y).abs() <= 1.0);
    }

    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );

    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .and_then(|b| b.hover_card_node())
            .is_none(),
        "book hover card must hide on leave"
    );
    assert!(ui::headless::effective_opacity(h.window(), proj) < 0.05);
}
