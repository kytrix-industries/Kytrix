use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use market_model::{
    error::MarketError,
    market::OrderBookLevel,
    prediction::{
        PredictionEventsPage, PredictionOracleStatus, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange, PredictionSeries,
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
    tree::NodeId,
};
use widget::{
    headless::assertions::{assert_no_zero_size_canvases, assert_not_blank},
    instrument_tabs::InstrumentTabsConfig,
};
use widget_prediction_market::{
    clock::ManualPredictionClock,
    config::{DetailTab, PredictionMarketTabConfig, PrimarySubpanelTab, SubPanelDock, WidgetMode},
    viewport::DetailHostMode,
};

use crate::fixtures::{
    BASE_NOW_MS, MockPredictionHub, all_visible_brand_loaders, assert_pure_brand_loader_in, dec,
    event_selection, make_book, make_multi_outcome_event, make_scanner_cards,
    make_series_for_range, make_trades, mount_single_pane, node_is_descendant_of, pm_widget, ts,
    wait_monitor_ready, wait_scanner_ready,
};

#[test]
fn extreme_narrow_resize_storm_and_dpr_switches() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-storm",
        "Resize Storm Extreme Narrow Probe Event",
        &[
            ("ms1", "Alpha Candidate", 0.45, "macro"),
            ("ms2", "Beta Candidate", 0.35, "macro"),
            ("ms3", "Gamma Candidate", 0.22, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Disputed,
        BASE_NOW_MS,
    );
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

    let sizes_and_dprs = [
        (320.0f32, 260.0f32, 1.0f32),
        (320.0, 260.0, 1.75),
        (519.0, 360.0, 1.0),
        (520.0, 360.0, 1.75),
        (640.0, 480.0, 1.0),
        (839.0, 560.0, 1.75),
        (840.0, 560.0, 1.0),
        (320.0, 260.0, 1.0),
        (1200.0, 700.0, 1.75),
        (1200.0, 700.0, 1.0),
    ];
    for (w, ht, dpr) in sizes_and_dprs {
        h.headless.resize_window(
            h.win,
            LogicalSize::new(px(w), px(ht)),
            ScaleFactor::new(dpr),
        );
        h.pump_until_idle(25);
        assert_not_blank(&h.readback());
        h.assert_rendered_text_integrity();
        assert_no_zero_size_canvases(h.window());
    }
}

#[test]
fn non_uniform_text_length_recycling_zero_overlap() {
    let hub = MockPredictionHub::new();
    let mut cards = make_scanner_cards(48, BASE_NOW_MS);
    for (i, c) in cards.iter_mut().enumerate() {
        c.event.route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
        c.event.event_id = format_smolstr!("rec-{i:02}");
        c.title = if i % 2 == 0 {
            SmolStr::new_static("X")
        } else {
            format_smolstr!(
                "Extraordinarily Long Prediction Market Question Title #{i:02} Covering Macro Rates Liquidity And Settlement Mechanics"
            )
        };
    }
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: cards,
            categories: Vec::new(),
            next_cursor: None,
        },
    );

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            None,
            PredictionMarketTabConfig {
                mode: WidgetMode::Scanner,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1024.0), px(520.0)),
    );
    wait_scanner_ready(&mut h, 48);
    h.assert_rendered_text_integrity();

    let first_row = pm_widget(&h, &h.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("first row");
    let rr = h.rect_of(first_row);
    let sx = rr.origin.x.0 + rr.size.width.0 * 0.5;
    let sy = rr.origin.y.0 + 30.0;
    for step in 0..18 {
        let dy = if step < 9 { 140.0 } else { -140.0 };
        h.wheel_px(sx, sy, 0.0, dy, Modifiers::empty());
        h.pump_until_idle(60);
        h.assert_rendered_text_integrity();
    }

    let mut specs = Vec::with_capacity(36);
    let owned_strings: Vec<(String, String)> = (0..36)
        .map(|i| {
            let mid = format!("mo-{i:02}");
            let lbl = if i % 2 == 0 {
                format!("Q{i}")
            } else {
                format!(
                    "Very Long Non-Uniform Recycled Outcome Label #{i:02} Testing FixedBoxText Integrity"
                )
            };
            (mid, lbl)
        })
        .collect();
    for (i, (mid, lbl)) in owned_strings.iter().enumerate() {
        specs.push((mid.as_str(), lbl.as_str(), 0.90 - (i as f64) * 0.02, "grp"));
    }
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-recycle-outcomes",
        "Outcome Recycling Stress Event",
        &specs,
        Some(false),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let legs: Vec<_> = detail
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&legs, PredictionRange::All, 32, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

    let mut hm = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                primary_tab: PrimarySubpanelTab::Outcomes,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(640.0)),
    );
    wait_monitor_ready(&mut hm);
    hm.assert_rendered_text_integrity();
    let (_, row0) = pm_widget(&hm, &hm.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("outcome row 0");
    let or0 = hm.rect_of(row0);
    for step in 0..14 {
        let dy = if step < 7 { 120.0 } else { -120.0 };
        hm.wheel_px(
            or0.origin.x.0 + or0.size.width.0 * 0.5,
            or0.origin.y.0 + 30.0,
            0.0,
            dy,
            Modifiers::empty(),
        );
        hm.pump_until_idle(60);
        hm.assert_rendered_text_integrity();
    }
}

#[test]
fn splitter_and_chart_pan_pointer_cancel_recovery() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-cancel",
        "PointerCancel Recovery Event",
        &[("mc-1", "Alpha", 0.55, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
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
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);

    let splitter_r = node_effective_screen_rect(
        h.window(),
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .expect("subpanel")
            .splitter(),
    )
    .expect("main splitter overlay rect");
    let sp_start = LogicalPoint::new(
        px(splitter_r.origin.x.0 + splitter_r.size.width.0 * 0.5),
        px(splitter_r.origin.y.0 + splitter_r.size.height.0 * 0.5),
    );
    let sp_moved = LogicalPoint::new(px(sp_start.x.0 - 80.0), sp_start.y);
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: sp_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: sp_moved,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    let ratio_at_cancel = pm_widget(&h, &h.primary_pane)
        .active_tab_config()
        .unwrap()
        .split_ratio;
    h.headless.inject_input(h.win, InputKind::PointerCancel);
    h.pump_frame(16.6);

    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sp_start.x.0 + 180.0), sp_start.y),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    let ratio_after_move = pm_widget(&h, &h.primary_pane)
        .active_tab_config()
        .unwrap()
        .split_ratio;
    assert!(
        (ratio_after_move - ratio_at_cancel).abs() < 1e-4,
        "splitter drag must stop immediately after PointerCancel"
    );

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
        -260.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(20);
    let p_start = LogicalPoint::new(
        px(plot_r.origin.x.0 + plot_r.size.width.0 * 0.4),
        px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: p_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(p_start.x.0 + 60.0), p_start.y),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    let xmin_at_cancel = pm_widget(&h, &h.primary_pane).viewport().x_min_ms;
    h.headless.inject_input(h.win, InputKind::PointerCancel);
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(p_start.x.0 + 180.0), p_start.y),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    assert!(
        (pm_widget(&h, &h.primary_pane).viewport().x_min_ms - xmin_at_cancel).abs() < 1.0,
        "chart pan drag must not remain stuck after PointerCancel"
    );
    assert!(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_some(),
        "normal hover must work immediately after pan PointerCancel"
    );
}

#[test]
fn stale_out_of_order_rest_vs_ws_book_race_rejected() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-race",
        "Out-Of-Order Book Race Event",
        &[("mr-1", "Race Market", 0.55, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let leg = detail.markets[0].default_leg.clone().expect("leg");
    hub.set_event_detail(detail);
    let series = make_series_for_range(
        std::slice::from_ref(&leg),
        PredictionRange::All,
        24,
        BASE_NOW_MS,
        false,
    );
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

    let stale_rest_book = PredictionOrderBook {
        leg,
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: dec(0.30),
            quantity: Decimal::new(1_000, 0),
        }],
        asks: vec![OrderBookLevel {
            price: dec(0.70),
            quantity: Decimal::new(1_000, 0),
        }],
        last_trade_price: Some(dec(0.50)),
        timestamp: ts(BASE_NOW_MS - 10_000),
    };
    hub.queue_book_response(180, Ok(stale_rest_book));

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("mr-1")),
                detail_tab: DetailTab::Book,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    h.pump_until(Duration::from_secs(3), |_| hub.active_book_streams() >= 1);

    hub.push_book_live(vec![PredictionOrderBookUpdate::Replace {
        bids: vec![OrderBookLevel {
            price: dec(0.58),
            quantity: Decimal::new(5_000, 0),
        }],
        asks: vec![OrderBookLevel {
            price: dec(0.60),
            quantity: Decimal::new(5_000, 0),
        }],
        timestamp: ts(BASE_NOW_MS + 5_000),
    }]);
    h.pump_until(Duration::from_secs(2), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .best_bid
            == Some(dec(0.58))
    });

    std::thread::sleep(Duration::from_millis(240));
    h.pump_frames(8, 16.6);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).book_snapshot().best_bid,
        Some(dec(0.58)),
        "stale delayed REST book snapshot must NEVER clobber newer WS book state"
    );
}

#[test]
fn series_loading_error_empty_and_single_point_states() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-edge-series",
        "Series Edge States Event",
        &[("me-1", "Edge Outcome", 0.52, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let leg = detail.markets[0].default_leg.clone().expect("leg");
    hub.set_event_detail(detail);
    hub.queue_series_response(180, Err(MarketError::RateLimited));
    hub.queue_series_response(
        0,
        Ok(vec![PredictionSeries {
            leg: leg.clone(),
            points: Vec::new(),
            candles: Vec::new(),
        }]),
    );
    hub.queue_series_response(
        0,
        Ok(vec![PredictionSeries {
            leg: leg.clone(),
            points: vec![PredictionPricePoint {
                timestamp: ts(BASE_NOW_MS),
                probability: dec(0.64),
            }],
            candles: Vec::new(),
        }]),
    );

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                detail_dismissed_by_user: true,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1024.0), px(640.0)),
    );
    h.pump_until(Duration::from_secs(2), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some()
    });
    let main_cs_root = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .root();
    assert_pure_brand_loader_in(h.window(), main_cs_root, 32.0, "series loading probe");
    assert!(
        !h.visible_texts()
            .iter()
            .any(|t| t.contains("Loading probability history")),
        "series loading probe must render pure BrandLoader without text"
    );

    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();

    h.click_text("Retry");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No probability history available"))
    });
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();

    h.click_text("1H");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .series()
            .get(&leg, PredictionRange::Hour1)
            .is_some_and(|b| b.len() == 1)
    });
    h.pump_until_idle(20);
    assert_not_blank(&h.readback());
    assert_no_zero_size_canvases(h.window());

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
    h.assert_rendered_text_integrity();
}

fn effective_node_fill(window: &ui::app::Window, node: NodeId) -> Color {
    window
        .node_motion(node)
        .fill
        .or_else(|| window.visual_style(node).map(|v| v.background))
        .unwrap_or(Color::TRANSPARENT)
}

fn colors_close(a: Color, b: Color) -> bool {
    let ca = a.to_srgb_u8();
    let cb = b.to_srgb_u8();
    ca[0].abs_diff(cb[0]) <= 3
        && ca[1].abs_diff(cb[1]) <= 3
        && ca[2].abs_diff(cb[2]) <= 3
        && ca[3].abs_diff(cb[3]) <= 3
}

#[test]
fn d6_detail_splitter_pointer_capture_release_on_hide_modal_and_cancel() {
    let hub = MockPredictionHub::new();
    let specs: Vec<(String, String)> = (0..10)
        .map(|i| (format!("m-{i:02}"), format!("Outcome {i:02}")))
        .collect();
    let spec_refs: Vec<(&str, &str, f64, &str)> = specs
        .iter()
        .enumerate()
        .map(|(i, (id, lbl))| (id.as_str(), lbl.as_str(), 0.55 - (i as f64) * 0.04, "macro"))
        .collect();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d6-cancel",
        "Detail Splitter Capture Release Probe",
        &spec_refs,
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
    let series = make_series_for_range(&all_legs, PredictionRange::All, 64, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));
    for l in &all_legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 24, Decimal::new(1, 2), BASE_NOW_MS)),
        );
    }

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-00")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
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
            && pm_widget(harness, &harness.primary_pane).detail_host_mode()
                == DetailHostMode::DockRight
    });
    h.pump_until_idle(25);

    let theme = Theme::dark();
    let (det_spl, det_hl, det_slot) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        (
            sub.detail_splitter(),
            sub.detail_divider_hairline(),
            sub.detail_inline_slot(),
        )
    };

    let spl_r =
        node_effective_screen_rect(h.window(), det_spl).expect("detail splitter overlay rect");
    let sp_start = LogicalPoint::new(
        px(spl_r.origin.x.0 + spl_r.size.width.0 * 0.5),
        px(spl_r.origin.y.0 + spl_r.size.height.0 * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: sp_start,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: sp_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert_eq!(
        h.window().pointer_capture(),
        Some(det_spl),
        "PointerDown on detail_splitter must capture pointer"
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sp_start.x.0 - 80.0), sp_start.y),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(30);
    assert!(
        colors_close(
            effective_node_fill(h.window(), det_hl),
            theme.palette.accent
        ),
        "dragging detail_splitter must keep hairline accent-highlighted"
    );
    let w_at_cancel = h.rect_of(det_slot).size.width.0;

    h.headless.inject_input(h.win, InputKind::PointerCancel);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(30);
    assert_eq!(
        h.window().pointer_capture(),
        None,
        "PointerCancel must release detail_splitter pointer capture"
    );
    assert!(
        colors_close(
            effective_node_fill(h.window(), det_hl),
            theme.palette.divider
        ),
        "hairline must revert to palette.divider after PointerCancel"
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sp_start.x.0 + 180.0), sp_start.y),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    assert!(
        (h.rect_of(det_slot).size.width.0 - w_at_cancel).abs() < 1.0,
        "detail splitter drag must stay stopped after PointerCancel"
    );

    let spl_r2 =
        node_effective_screen_rect(h.window(), det_spl).expect("detail splitter overlay rect 2");
    let sp2 = LogicalPoint::new(
        px(spl_r2.origin.x.0 + spl_r2.size.width.0 * 0.5),
        px(spl_r2.origin.y.0 + spl_r2.size.height.0 * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: sp2,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: sp2,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert_eq!(h.window().pointer_capture(), Some(det_spl));

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(600.0), px(420.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(30);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden,
        "narrow resize must transition inline detail into Tier 3 Hidden"
    );
    assert_eq!(
        h.window().pointer_capture(),
        None,
        "transition to Hidden during drag must release detail_splitter pointer capture"
    );

    let (_, row0) = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("outcome row in Tier 3");
    let r0 = h.visual_rect_of(row0);
    h.click(
        r0.origin.x.0 + r0.size.width.0 * 0.5,
        r0.origin.y.0 + r0.size.height.0 * 0.5,
    );
    h.pump_until_idle(25);
    assert!(
        h.window().has_open_modal(),
        "subsequent outcome click must not be blocked and must open Detail Modal"
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!h.window().has_open_modal());

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1400.0), px(900.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(30);
    let (_, reopen_row) = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("outcome row to reopen detail");
    let rr = h.visual_rect_of(reopen_row);
    h.click(
        rr.origin.x.0 + rr.size.width.0 * 0.5,
        rr.origin.y.0 + rr.size.height.0 * 0.5,
    );
    h.pump_until_idle(30);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );

    let spl_r3 =
        node_effective_screen_rect(h.window(), det_spl).expect("detail splitter overlay rect 3");
    let sp3 = LogicalPoint::new(
        px(spl_r3.origin.x.0 + spl_r3.size.width.0 * 0.5),
        px(spl_r3.origin.y.0 + spl_r3.size.height.0 * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: sp3,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: sp3,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert_eq!(h.window().pointer_capture(), Some(det_spl));

    h.headless.activate_a11y(h.win);
    h.pump_frame(16.6);
    let a11y_update = h.headless.take_a11y_update(h.win).expect("a11y tree");
    let rules_ak_id = a11y_update
        .nodes
        .iter()
        .find(|(_, n)| n.role() == accesskit::Role::Tab && n.label() == Some("Rules"))
        .map(|(id, _)| *id)
        .expect("Rules tab accesskit node");
    assert!(h.headless.dispatch_a11y_action(
        h.win,
        accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: rules_ak_id,
            data: None,
        },
    ));
    h.pump_until_idle(30);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .primary_tab,
        PrimarySubpanelTab::Rules
    );
    assert_eq!(
        h.window().pointer_capture(),
        None,
        "switching to Rules tab mid-drag must release detail_splitter pointer capture"
    );

    h.click_text("Outcomes");
    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .primary_tab,
        PrimarySubpanelTab::Outcomes
    );
    assert!(
        colors_close(
            effective_node_fill(h.window(), det_hl),
            theme.palette.divider
        ),
        "hairline must be back to palette.divider after Rules roundtrip"
    );
    h.assert_rendered_text_integrity();
}

#[test]
fn r3_probe_rapid_splitter_drag_with_pointer_cancel_and_tab_switch_on_book_depth() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-probe-drag",
        "Rapid Splitter Drag Cancel Tab Switch Probe",
        &[
            ("pd-0", "Outcome Zero", 0.48, "macro"),
            ("pd-1", "Outcome One", 0.32, "macro"),
            ("pd-2", "Outcome Two", 0.20, "macro"),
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
    let series = make_series_for_range(&all_legs, PredictionRange::All, 48, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));
    for l in &all_legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 28, Decimal::new(1, 2), BASE_NOW_MS)),
        );
        hub.set_trades(l.clone(), Ok(make_trades(l, 24, BASE_NOW_MS, 6)));
    }
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.40,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("pd-0")),
                detail_tab: DetailTab::Book,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && pm_widget(harness, &harness.primary_pane).detail_host_mode()
                == DetailHostMode::DockRight
    });
    h.pump_until_idle(25);

    let (det_spl, bodies_host) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        (sub.detail_splitter(), sub.bodies_host())
    };
    let tabs = ["Order Book", "Depth", "Trades", "Binary"];
    for cycle in 0..4usize {
        h.click_text(tabs[cycle % tabs.len()]);
        h.pump_until_idle(20);
        let spl_r = node_effective_screen_rect(h.window(), det_spl).expect("det_spl");
        let body_r = h.rect_of(bodies_host);
        let right_edge = body_r.origin.x.0 + body_r.size.width.0;
        let cy = spl_r.origin.y.0 + spl_r.size.height.0 * 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerDown {
                position: LogicalPoint::new(
                    px(spl_r.origin.x.0 + spl_r.size.width.0 * 0.5),
                    px(cy),
                ),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        assert_eq!(h.window().pointer_capture(), Some(det_spl));

        for step in 0..10usize {
            let target_w = 290.0 + (((cycle * 10 + step) % 9) as f32) * 42.0;
            let x = right_edge - target_w - 0.5;
            h.headless.inject_input(
                h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(cy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let _ = h.pump_frame(16.6);
            if cycle % tabs.len() == 0 {
                let bv = pm_widget(&h, &h.primary_pane)
                    .subpanel()
                    .and_then(|s| s.book())
                    .expect("book");
                let slot_r = h.rect_of(bv.bids_slot());
                if let Some((bar, _)) = bv.side_bar_and_row(false, 0) {
                    let bar_r = node_effective_screen_rect(h.window(), bar).expect("bar rect");
                    assert!(
                        bar_r.size.width.0.is_finite()
                            && (bar_r.right().0 - slot_r.right().0).abs() <= 1.5
                    );
                }
            }
        }
        h.headless.inject_input(h.win, InputKind::PointerCancel);
        h.pump_frame(16.6);
        assert_eq!(
            h.window().pointer_capture(),
            None,
            "cycle {cycle}: PointerCancel must release capture"
        );
    }

    h.hover(4.0, 4.0);
    h.pump_until_idle(40);
    assert!(!h.window().has_active_animations());
    assert_eq!(h.window().pointer_capture(), None);
    assert_not_blank(&h.readback());
    assert_no_zero_size_canvases(h.window());
    h.assert_rendered_text_integrity();
}

#[test]
fn r3_probe_ws_metadata_storm_during_initial_book_load_and_empty_trades_load() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-probe-storm",
        "WS Metadata Storm Probe",
        &[("st-0", "Storm Market", 0.54, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let yes_leg = detail.markets[0].legs[0].leg.clone();
    let all_legs: Vec<_> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&all_legs, PredictionRange::All, 32, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

    let book_tx = hub.gate_book_response();
    let trades_tx = hub.gate_trades_response();
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("st-0")),
                detail_tab: DetailTab::Book,
                show_bid_ask_guides: true,
                whale_sound_enabled: true,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        hub.active_book_streams() >= 1 && hub.active_trades_streams() >= 1
    });

    for i in 1..=50i64 {
        hub.push_book_live(vec![
            PredictionOrderBookUpdate::TickSize {
                tick_size: Decimal::new(2, 2),
                timestamp: ts(BASE_NOW_MS + i * 100),
            },
            PredictionOrderBookUpdate::LastTrade {
                price: dec(0.56),
                timestamp: ts(BASE_NOW_MS + i * 100),
            },
            PredictionOrderBookUpdate::Levels {
                bids: Vec::new(),
                asks: Vec::new(),
                timestamp: ts(BASE_NOW_MS + i * 100),
            },
        ]);
        hub.push_trades_live(Vec::new());
    }
    h.pump_frames(8, 16.6);
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book");
        assert_pure_brand_loader_in(h.window(), bv.root(), 24.0, "storm keeps Book loading");
    }

    h.click_a11y(accesskit::Role::Tab, "Depth");
    h.pump_frames(4, 16.6);
    {
        let dv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.depth())
            .expect("depth");
        assert_pure_brand_loader_in(h.window(), dv.root(), 24.0, "storm keeps Depth loading");
    }

    h.click_a11y(accesskit::Role::Tab, "Trades");
    h.pump_frames(4, 16.6);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades");
        assert_pure_brand_loader_in(h.window(), tv.root(), 24.0, "storm keeps Trades loading");
    }

    let rest_book = make_book(yes_leg, 24, Decimal::new(1, 2), BASE_NOW_MS);
    let _ = book_tx.send(Ok(rest_book));
    let _ = trades_tx.send(Ok(Vec::new()));

    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No recent trades"))
            && all_visible_brand_loaders(harness.window()).is_empty()
    });
    h.click_a11y(accesskit::Role::Tab, "Order Book");
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).book_snapshot().best_bid,
        Some(dec(0.49)),
        "initial REST snapshot must NOT be dropped after WS metadata storm"
    );
    h.click_a11y(accesskit::Role::Tab, "Depth");
    h.pump_until_idle(25);
    assert!(all_visible_brand_loaders(h.window()).is_empty());
    assert!(!h.window().has_active_animations());
    h.assert_rendered_text_integrity();
}

#[test]
fn r3_probe_rapid_range_outcome_leg_thrash_dual_leg_and_stale_rpc_cancel() {
    let hub = MockPredictionHub::new();
    let specs = [
        ("th-0", "Thrash Alpha", 0.42, "macro"),
        ("th-1", "Thrash Beta", 0.28, "macro"),
        ("th-2", "Thrash Gamma", 0.18, "macro"),
        ("th-3", "Thrash Delta", 0.12, "macro"),
        ("th-4", "Thrash Epsilon", 0.06, "macro"),
        ("th-5", "Thrash Zeta", 0.04, "macro"),
    ];
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-probe-thrash",
        "Rapid Range Outcome Leg Thrash Probe",
        &specs,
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
    for range in [
        PredictionRange::Hour1,
        PredictionRange::Hour6,
        PredictionRange::Day1,
        PredictionRange::Week1,
        PredictionRange::Month1,
        PredictionRange::All,
    ] {
        let s = make_series_for_range(&all_legs, range, 32, BASE_NOW_MS, false);
        hub.set_series_for_range(ev.clone(), range, Ok(s.clone()));
        if range == PredictionRange::All {
            hub.set_series_default(ev.clone(), s);
        }
    }
    for l in &all_legs {
        hub.set_book(
            l.clone(),
            Ok(make_book(l.clone(), 16, Decimal::new(1, 2), BASE_NOW_MS)),
        );
    }
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("th-0")),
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
    h.pump_until_idle(20);

    let tx_1h = hub.gate_series_response(Some(PredictionRange::Hour1));
    let tx_6h = hub.gate_series_response(Some(PredictionRange::Hour6));
    let tx_1d = hub.gate_series_response(Some(PredictionRange::Day1));
    let tx_7d = hub.gate_series_response(Some(PredictionRange::Week1));

    for lbl in ["1H", "6H", "1D", "1W", "1M", "ALL"] {
        h.click_text(lbl);
        h.pump_frames(2, 16.6);
    }
    h.pump_until(Duration::from_secs(2), |_| {
        tx_1h.is_closed() && tx_6h.is_closed() && tx_1d.is_closed() && tx_7d.is_closed()
    });

    let outcomes_root = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .expect("outcomes")
        .root();
    for target_lbl in [
        "Thrash Beta",
        "Thrash Gamma",
        "Thrash Delta",
        "Thrash Alpha",
    ] {
        if let Some(n) = h.dom_nodes().into_iter().find(|n| {
            n.visible
                && n.text.as_deref() == Some(target_lbl)
                && node_is_descendant_of(h.window(), n.id, outcomes_root)
        }) {
            let r = h.visual_rect_of(n.id);
            h.click(
                r.origin.x.0 + r.size.width.0 * 0.5,
                r.origin.y.0 + r.size.height.0 * 0.5,
            );
            h.pump_frames(2, 16.6);
        }
    }

    h.click_text("Order Book");
    h.pump_frames(2, 16.6);
    h.click_a11y(accesskit::Role::RadioButton, "No");
    h.pump_frames(2, 16.6);
    h.click_a11y(accesskit::Role::RadioButton, "Yes");
    h.pump_frames(2, 16.6);
    h.click_text("Binary");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .viewport()
            .has_data
            && pm_widget(harness, &harness.primary_pane)
                .detail_viewport()
                .has_data
            && all_visible_brand_loaders(harness.window()).is_empty()
    });
    h.pump_until_idle(40);

    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .range,
        PredictionRange::All
    );
    assert!(!h.window().has_active_animations());
    assert_no_zero_size_canvases(h.window());
    h.assert_rendered_text_integrity();
}
