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
    event::{InputKind, Modifiers, PointerButton},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
};
use widget::{
    headless::assertions::{assert_contains_text, assert_no_zero_size_charts, assert_not_blank},
    instrument_tabs::InstrumentTabsConfig,
};
use widget_prediction_market::{
    clock::ManualPredictionClock,
    config::{DetailTab, PredictionMarketTabConfig, PrimarySubpanelTab, WidgetMode},
};

use crate::fixtures::{
    BASE_NOW_MS, MockPredictionHub, dec, event_selection, make_book, make_multi_outcome_event,
    make_scanner_cards, make_series_for_range, mount_single_pane, pm_widget, ts,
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
        assert_no_zero_size_charts(h.window());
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

    let splitter_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .expect("subpanel")
            .splitter(),
    );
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
    assert_contains_text(h.window(), "Loading probability history");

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
    assert_no_zero_size_charts(h.window());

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
