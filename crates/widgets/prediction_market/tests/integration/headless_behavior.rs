use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentSelection, ListingKey},
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionCategory, PredictionEventRef, PredictionEventsPage, PredictionEventsSort,
        PredictionLegRef, PredictionOracleStatus, PredictionOrderBook, PredictionPricePoint,
        PredictionRange, PredictionSeries, PredictionTrade,
    },
    venue::{BINANCE_SPOT, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{effective_opacity, node_effective_screen_rect},
    kit::context::UiContext,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
};
use widget::{
    contract::{DetachDragSink, Widget, WidgetContext, WidgetOutbox},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    headless::assertions::{
        BarAnchor, ColAlign, assert_column_headers_aligned, assert_column_right_ink_aligned,
        assert_contains_text, assert_edge_anchored_bar, assert_no_zero_size_charts,
        assert_not_blank, assert_not_contains_text, find_node_by_a11y,
    },
    identity::WidgetInstanceId,
    instrument_tabs::InstrumentTabsConfig,
    persistence::FollowGroup,
    services::VenueHostRequest,
    status::WidgetSurface,
};
use widget_prediction_market::{
    clock::ManualPredictionClock,
    config::{
        BookMode, ChartMode, ChartScale, CurveStyle, MAX_PINNED_MARKETS, OddsUnit,
        PredictionMarketTabConfig, SubPanelTab, WidgetMode,
    },
    widget::{CUE_WHALE_TRADE, PredictionMarketWidget},
};

use crate::fixtures::{
    BASE_NOW_MS, MockPredictionHub, MockTranslator, MockTranslatorMode, dec, event_selection,
    make_book, make_kalshi_ohlcv_event, make_multi_outcome_event, make_scanner_cards,
    make_series_for_range, make_test_audio, make_three_leg_event, make_threshold_ladder_event,
    make_trades, mount_follow_pair, mount_single_pane, pm_widget, ts, wait_monitor_ready,
    wait_scanner_ready,
};

fn seed_scanner_100(hub: &MockPredictionHub, now_ms: i64) {
    hub.set_venue_loaded(VenueId::Polymarket, true);
    hub.set_venue_loaded(VenueId::Kalshi, true);
    hub.set_venue_loaded(VenueId::Hyperliquid, true);
    let cards = make_scanner_cards(100, now_ms);
    let cats = vec![
        PredictionCategory {
            key: SmolStr::new_static("macro"),
            label: SmolStr::new_static("Macro"),
        },
        PredictionCategory {
            key: SmolStr::new_static("crypto"),
            label: SmolStr::new_static("Crypto"),
        },
        PredictionCategory {
            key: SmolStr::new_static("politics"),
            label: SmolStr::new_static("Politics"),
        },
        PredictionCategory {
            key: SmolStr::new_static("sports"),
            label: SmolStr::new_static("Sports"),
        },
    ];
    for venue in [VenueId::Polymarket, VenueId::Kalshi, VenueId::Hyperliquid] {
        let venue_cards: Vec<_> = cards
            .iter()
            .filter(|c| c.event.route.venue == venue)
            .cloned()
            .collect();
        hub.set_scanner_page(
            venue,
            PredictionEventsPage {
                events: venue_cards,
                categories: cats.clone(),
                next_cursor: None,
            },
        );
    }
}

fn seed_full_event(
    hub: &MockPredictionHub,
    detail: market_model::prediction::PredictionEventDetail,
    now_ms: i64,
    with_candles: bool,
) -> (PredictionEventRef, Vec<PredictionLegRef>) {
    let ev = detail.event.clone();
    let legs: Vec<PredictionLegRef> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    for range in PredictionRange::ALL {
        let count = match range {
            PredictionRange::Hour1 => 30,
            PredictionRange::All => 96,
            _ => 48,
        };
        let series = make_series_for_range(&legs, range, count, now_ms, with_candles);
        if range == PredictionRange::All {
            hub.set_series_default(ev.clone(), series.clone());
        }
        hub.set_series_for_range(ev.clone(), range, Ok(series));
    }
    for leg in &legs {
        hub.set_book(
            leg.clone(),
            Ok(make_book(leg.clone(), 48, Decimal::new(1, 2), now_ms)),
        );
        hub.set_trades(leg.clone(), Ok(make_trades(leg, 32, now_ms, 8)));
    }
    (ev, legs)
}

#[test]
fn scanner_default_7_sorts_filters_and_scroll() {
    let hub = MockPredictionHub::new();
    seed_scanner_100(&hub, BASE_NOW_MS);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::<PredictionMarketTabConfig>::empty();
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 100);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Scanner)
    );
    h.assert_rendered_text_integrity();

    {
        let w = pm_widget(&h, &h.primary_pane);
        let sv = w.scanner_view().expect("scanner view");
        let hdrs = sv.visible_headers();
        let rows = sv.visible_row_cells();
        assert!(!rows.is_empty());
        let aligned: Vec<_> = hdrs
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                (
                    id,
                    if i == 0 {
                        ColAlign::Start
                    } else {
                        ColAlign::End
                    },
                )
            })
            .collect();
        assert_column_headers_aligned(h.window(), &aligned, &rows, 2.0);
    }

    let sort_labels = [
        ("|24h Δpp|", PredictionEventsSort::Change24h),
        ("Liquidity", PredictionEventsSort::Liquidity),
        ("Expiring Soon", PredictionEventsSort::EndTime),
        ("Implied APY", PredictionEventsSort::ImpliedApy),
        ("Spread", PredictionEventsSort::Spread),
        ("Open Interest", PredictionEventsSort::OpenInterest),
        ("24h Volume", PredictionEventsSort::Volume24h),
    ];
    let mut prev_label = "24h Volume";
    for (label, expected_sort) in sort_labels {
        h.click_text(prev_label);
        h.pump_until_idle(20);
        h.click_text(label);
        h.pump_until_idle(20);
        assert_eq!(
            pm_widget(&h, &h.primary_pane)
                .active_tab_config()
                .expect("cfg")
                .scanner
                .sort,
            expected_sort
        );
        h.assert_rendered_text_integrity();
        prev_label = label;
    }

    h.click_text("All Venues");
    h.pump_until_idle(20);
    h.click_text("Polymarket");
    h.pump_until_idle(20);
    let pm_count = pm_widget(&h, &h.primary_pane).scanner().visible_len();
    assert!(pm_count > 0 && pm_count < 100);
    h.click_text("Polymarket");
    h.pump_until_idle(20);
    h.click_text("All Venues");
    h.pump_until_idle(20);
    assert_eq!(pm_widget(&h, &h.primary_pane).scanner().visible_len(), 100);

    h.click_text("All Categories");
    h.pump_until_idle(20);
    h.click_text("Macro");
    h.pump_until_idle(20);
    let macro_count = pm_widget(&h, &h.primary_pane).scanner().visible_len();
    assert_eq!(macro_count, 25);
    h.click_text("Macro");
    h.pump_until_idle(20);
    h.click_text("All Categories");
    h.pump_until_idle(20);
    assert_eq!(pm_widget(&h, &h.primary_pane).scanner().visible_len(), 100);

    let first_before_scroll = pm_widget(&h, &h.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("first row");
    let list_r = h.rect_of(first_before_scroll);
    let sx = list_r.origin.x.0 + list_r.size.width.0 * 0.5;
    let sy = list_r.origin.y.0 + 40.0;
    for _ in 0..8 {
        h.wheel_px(sx, sy, 0.0, 120.0, Modifiers::empty());
    }
    h.pump_until_idle(60);
    let texts_scrolled = h.visible_texts();
    assert!(
        texts_scrolled.iter().any(|t| t.contains("Scan Market #")),
        "scrolled list should still render cards"
    );
    h.assert_rendered_text_integrity();

    let thumb_node = pm_widget(&h, &h.primary_pane)
        .scanner_view()
        .expect("scanner view")
        .scrollbar()
        .hit_target();
    let thumb_r = node_effective_screen_rect(h.window(), thumb_node).expect("scrollbar hit rect");
    assert!(
        thumb_r.size.width.0 > 1.0 && thumb_r.size.height.0 > 1.0,
        "scrollbar hit_target rect must be non-empty, got {thumb_r:?}"
    );
    h.drag(
        (
            thumb_r.origin.x.0 + thumb_r.size.width.0 * 0.5,
            thumb_r.origin.y.0 + thumb_r.size.height.0 * 0.5,
        ),
        (
            thumb_r.origin.x.0 + thumb_r.size.width.0 * 0.5,
            thumb_r.origin.y.0 + thumb_r.size.height.0 * 0.5 + 80.0,
        ),
        6,
    );
    h.hover(4.0, 4.0);
    h.pump_until_idle(60);
    h.assert_rendered_text_integrity();

    let search_box = find_node_by_a11y(h.window(), accesskit::Role::TextInput, "")
        .expect("scanner search input");
    h.click(
        search_box.x + search_box.width * 0.5,
        search_box.y + search_box.height * 0.5,
    );
    h.type_text("#004");
    h.pump_frames(6, 16.6);
    assert_eq!(pm_widget(&h, &h.primary_pane).scanner().visible_len(), 1);
    assert_contains_text(h.window(), "Scan Market #004");
    h.assert_rendered_text_integrity();
}

#[test]
fn scanner_30s_clock_poll_visibility_gate() {
    let hub = MockPredictionHub::new();
    let cards = make_scanner_cards(6, BASE_NOW_MS);
    let first_ev = cards[0].event.clone();
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: vec![cards[0].clone()],
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    let detail = make_multi_outcome_event(
        first_ev.route.clone(),
        first_ev.event_id.as_str(),
        "Poll Target Event",
        &[("m-1", "Outcome A", 0.55, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::single_with_config(
        None,
        PredictionMarketTabConfig {
            mode: WidgetMode::Scanner,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1024.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 1);

    let rpcs_initial = hub.rpc_counts().events;
    assert!(rpcs_initial >= 1);

    clock.advance_secs(29);
    h.pump_frames(4, 16.6);
    assert_eq!(hub.rpc_counts().events, rpcs_initial);

    clock.advance_secs(1);
    h.pump_until(Duration::from_secs(2), |_| {
        hub.rpc_counts().events > rpcs_initial
    });
    h.pump_until_idle(20);
    let rpcs_after_poll = hub.rpc_counts().events;
    assert!(rpcs_after_poll > rpcs_initial);

    let first_row = pm_widget(&h, &h.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("scanner row");
    h.click_node(first_row);
    wait_monitor_ready(&mut h);
    let rpcs_in_monitor = hub.rpc_counts().events;

    clock.advance_secs(90);
    h.pump_frames(8, 16.6);
    assert_eq!(
        hub.rpc_counts().events,
        rpcs_in_monitor,
        "hidden scanner must fire 0 prediction_events RPCs while in Monitor"
    );
}

#[test]
fn scanner_kalshi_credentials_gate_and_recovery() {
    let hub = MockPredictionHub::new();
    hub.set_venue_loaded(VenueId::Polymarket, true);
    hub.set_venue_loaded(VenueId::Kalshi, false);
    hub.set_venue_needs_credentials(VenueId::Kalshi, true);
    hub.set_venue_loaded(VenueId::Hyperliquid, true);

    let pm_cards = make_scanner_cards(3, BASE_NOW_MS)
        .into_iter()
        .filter(|c| c.event.route.venue == VenueId::Polymarket)
        .collect();
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: pm_cards,
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    let kalshi_card = make_scanner_cards(3, BASE_NOW_MS)
        .into_iter()
        .find(|c| c.event.route.venue == VenueId::Kalshi)
        .expect("kalshi card");
    let kalshi_title = kalshi_card.title.clone();
    hub.set_scanner_page(
        VenueId::Kalshi,
        PredictionEventsPage {
            events: vec![kalshi_card],
            categories: Vec::new(),
            next_cursor: None,
        },
    );

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let cfg = InstrumentTabsConfig::single_with_config(
        None,
        PredictionMarketTabConfig {
            mode: WidgetMode::Scanner,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h, 1);
    assert_contains_text(h.window(), "Configure Credentials");
    h.assert_rendered_text_integrity();

    h.click_text("Configure Credentials");
    h.pump_until_idle(20);
    assert!(
        h.spy
            .venue_requests()
            .contains(&VenueHostRequest::ConfigureCredentials(VenueId::Kalshi)),
        "expected ConfigureCredentials(Kalshi), got {:?}",
        h.spy.venue_requests()
    );

    hub.set_venue_needs_credentials(VenueId::Kalshi, false);
    hub.set_venue_loaded(VenueId::Kalshi, true);
    h.set_venue_needs_credentials(VenueId::Kalshi, false);
    h.set_venue_state(VenueId::Kalshi, VenueLoadState::Loaded);
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .scanner()
            .visible_len()
            >= 2
    });
    h.pump_until_idle(20);
    assert_contains_text(h.window(), kalshi_title.as_str());
    assert_not_contains_text(h.window(), "Configure Credentials");
    h.assert_rendered_text_integrity();
}

#[test]
fn scanner_follow_group_click_and_new_tab_semantics() {
    let hub = MockPredictionHub::new();
    let detail_a = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-follow-a",
        "Follow Event Alpha",
        &[("ma", "Alpha Yes", 0.61, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let detail_b = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-follow-b",
        "Follow Event Beta",
        &[("mb", "Beta Yes", 0.44, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev_a, _) = seed_full_event(&hub, detail_a, BASE_NOW_MS, false);
    let (ev_b, _) = seed_full_event(&hub, detail_b, BASE_NOW_MS, false);

    let mut cards = make_scanner_cards(2, BASE_NOW_MS);
    cards[0].event = ev_a.clone();
    cards[0].title = SmolStr::new_static("Follow Event Alpha");
    cards[0].volume_24h = Some(Decimal::new(500_000, 0));
    cards[1].event = ev_b.clone();
    cards[1].title = SmolStr::new_static("Follow Event Beta");
    cards[1].volume_24h = Some(Decimal::new(900_000, 0));
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: cards,
            categories: Vec::new(),
            next_cursor: None,
        },
    );

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let unlinked_cfg = InstrumentTabsConfig::single_with_config(
        None,
        PredictionMarketTabConfig {
            mode: WidgetMode::Scanner,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h_unlinked = mount_single_pane(
        unlinked_cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1024.0), px(700.0)),
    );
    wait_scanner_ready(&mut h_unlinked, 2);

    let row0 = pm_widget(&h_unlinked, &h_unlinked.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("row0");
    let r0 = h_unlinked.rect_of(row0);
    let pt = LogicalPoint::new(
        px(r0.origin.x.0 + r0.size.width.0 * 0.5),
        px(r0.origin.y.0 + r0.size.height.0 * 0.5),
    );
    h_unlinked.headless.inject_input(
        h_unlinked.win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::CTRL,
        },
    );
    h_unlinked.headless.inject_input(
        h_unlinked.win,
        InputKind::PointerUp {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::CTRL,
        },
    );
    h_unlinked.pump_until(Duration::from_secs(3), |h| {
        pm_widget(h, &h.primary_pane).tabs().tab_count() == 2
            && pm_widget(h, &h.primary_pane)
                .active_tab_config()
                .is_some_and(|c| c.mode == WidgetMode::Monitor)
    });
    h_unlinked.pump_until_idle(20);

    let first_tab_id = pm_widget(&h_unlinked, &h_unlinked.primary_pane)
        .tabs()
        .tab_ids()[0]
        .clone();
    let tab_labels = pm_widget(&h_unlinked, &h_unlinked.primary_pane).tab_labels(&h_unlinked.host);
    assert_eq!(tab_labels.len(), 2);
    h_unlinked.click_a11y(accesskit::Role::Tab, tab_labels[0].as_str());
    h_unlinked.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h_unlinked, &h_unlinked.primary_pane)
            .tabs()
            .active_tab_id()
            .as_ref(),
        Some(&first_tab_id)
    );

    let row_mid = pm_widget(&h_unlinked, &h_unlinked.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("row");
    let rm = h_unlinked.rect_of(row_mid);
    let pm_pt = LogicalPoint::new(
        px(rm.origin.x.0 + rm.size.width.0 * 0.5),
        px(rm.origin.y.0 + rm.size.height.0 * 0.5),
    );
    h_unlinked.headless.inject_input(
        h_unlinked.win,
        InputKind::PointerDown {
            position: pm_pt,
            button: PointerButton::Middle,
            modifiers: Modifiers::empty(),
        },
    );
    h_unlinked.headless.inject_input(
        h_unlinked.win,
        InputKind::PointerUp {
            position: pm_pt,
            button: PointerButton::Middle,
            modifiers: Modifiers::empty(),
        },
    );
    h_unlinked.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h_unlinked, &h_unlinked.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Monitor)
    );

    let left_cfg = InstrumentTabsConfig::single_with_config(
        None,
        PredictionMarketTabConfig {
            mode: WidgetMode::Scanner,
            ..PredictionMarketTabConfig::default()
        },
    );
    let right_cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev_a)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev_a.clone()),
            ..PredictionMarketTabConfig::default()
        },
    );
    let (mut h_pair, left_pane, right_pane) =
        mount_follow_pair(left_cfg, right_cfg, Arc::clone(&hub), clock);
    h_pair.pump_until(Duration::from_secs(3), |h| {
        pm_widget(h, &left_pane).scanner().visible_len() >= 2
            && pm_widget(h, &right_pane).event_detail().is_some()
    });
    h_pair.pump_until_idle(20);

    let left_row = pm_widget(&h_pair, &left_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("left scanner row");
    h_pair.click_node(left_row);
    h_pair.pump_until(Duration::from_secs(3), |h| {
        pm_widget(h, &right_pane)
            .event_detail()
            .is_some_and(|d| d.event == ev_b)
    });
    h_pair.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h_pair, &left_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Scanner),
        "linked scanner single-click must broadcast without opening locally or self-echoing"
    );

    let left_row2 = pm_widget(&h_pair, &left_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("left scanner row");
    let lr2 = h_pair.rect_of(left_row2);
    h_pair.double_click(
        lr2.origin.x.0 + lr2.size.width.0 * 0.5,
        lr2.origin.y.0 + lr2.size.height.0 * 0.5,
    );
    h_pair.pump_until(Duration::from_secs(3), |h| {
        pm_widget(h, &left_pane)
            .active_tab_config()
            .is_some_and(|c| c.mode == WidgetMode::Monitor)
            && pm_widget(h, &left_pane)
                .event_detail()
                .is_some_and(|d| d.event == ev_b)
    });
    h_pair.pump_until_idle(20);
}

#[test]
fn plus_inline_pick_and_context_menu_open_scanner_zero_modal_picker() {
    let hub = MockPredictionHub::new();
    let detail_a = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-pick-a",
        "Event Pick Alpha",
        &[
            ("ma-1", "Alpha 1", 0.52, "macro"),
            ("ma-2", "Alpha 2", 0.31, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let detail_b = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-pick-b",
        "Event Pick Beta",
        &[("mb-1", "Beta Solo", 0.77, "crypto")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev_a, _) = seed_full_event(&hub, detail_a, BASE_NOW_MS, false);
    let (ev_b, _) = seed_full_event(&hub, detail_b, BASE_NOW_MS, false);

    let mut card_b = make_scanner_cards(1, BASE_NOW_MS).remove(0);
    card_b.event = ev_b.clone();
    card_b.title = SmolStr::new_static("Event Pick Beta");
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: vec![card_b],
            categories: Vec::new(),
            next_cursor: None,
        },
    );

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev_a)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev_a.clone()),
            pinned_market_ids: vec![SmolStr::new_static("ma-1"), SmolStr::new_static("ma-2")],
            focused_market_id: Some(SmolStr::new_static("ma-2")),
            subpanel_tab: SubPanelTab::Book,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .asks
            .is_empty()
    });
    h.pump_until_idle(20);

    h.click_a11y(accesskit::Role::Button, "Add instrument tab");
    h.pump_until_idle(20);
    assert_eq!(pm_widget(&h, &h.primary_pane).tabs().tab_count(), 2);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Scanner)
    );
    assert!(h.spy.picker_requests().is_empty());

    h.click_a11y(accesskit::Role::Tab, "Event Pick Alpha");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Monitor)
    );

    h.click_a11y(accesskit::Role::Button, "Select instrument");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Scanner)
    );
    assert!(h.spy.picker_requests().is_empty());

    h.click_a11y(accesskit::Role::Button, "Open Event");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Monitor)
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .event_detail()
            .map(|d| &d.event),
        Some(&ev_a)
    );

    let tab_node =
        find_node_by_a11y(h.window(), accesskit::Role::Tab, "Event Pick Alpha").expect("tab");
    let tab_pt = LogicalPoint::new(
        px(tab_node.x + tab_node.width * 0.5),
        px(tab_node.y + tab_node.height * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: tab_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: tab_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    h.click_text("Select instrument");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Scanner)
    );
    assert!(h.spy.picker_requests().is_empty());

    wait_scanner_ready(&mut h, 1);
    let beta_row = pm_widget(&h, &h.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("beta row");
    h.click_node(beta_row);
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some_and(|d| d.event == ev_b)
            && pm_widget(harness, &harness.primary_pane)
                .viewport()
                .has_data
    });
    h.pump_until_idle(20);
    let active_cfg = pm_widget(&h, &h.primary_pane)
        .active_tab_config()
        .expect("active cfg");
    assert_eq!(active_cfg.mode, WidgetMode::Monitor);
    assert!(active_cfg.pinned_market_ids.is_empty());
    assert_eq!(active_cfg.focused_market_id.as_deref(), Some("mb-1"));
    assert_eq!(
        pm_widget(&h, &h.primary_pane).series().visible_legs().len(),
        1
    );
    assert!(h.spy.picker_requests().is_empty());
}

#[test]
fn responsive_breakpoints_320_640_1200_and_175x_dpr() {
    let hub = MockPredictionHub::new();
    seed_scanner_100(&hub, BASE_NOW_MS);
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-resp",
        "Responsive Breakpoint Event With Long Title",
        &[
            ("m1", "Candidate One", 0.45, "macro"),
            ("m2", "Candidate Two", 0.35, "macro"),
            ("m3", "Candidate Three", 0.24, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev),
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);

    for locale in [Locale::En, Locale::ZhCn] {
        h.set_language(locale);
        for dpr in [1.0f32, 1.75f32] {
            for (w, ht) in [(1200.0f32, 700.0f32), (640.0, 500.0), (320.0, 260.0)] {
                h.headless.resize_window(
                    h.win,
                    LogicalSize::new(px(w), px(ht)),
                    ScaleFactor::new(dpr),
                );
                h.pump_until_idle(25);
                let img = h.readback();
                assert_not_blank(&img);
                h.assert_rendered_text_integrity();
                assert_no_zero_size_charts(h.window());

                if w <= 325.0 && ht <= 265.0 {
                    let host = pm_widget(&h, &h.primary_pane)
                        .chart_surface()
                        .expect("chart")
                        .plot_host();
                    let plot_h = h.rect_of(host).size.height.0 - 8.0;
                    assert!(
                        plot_h >= 80.0,
                        "plot_rect.height {plot_h:.1} < 80px at {w}x{ht} dpr={dpr} locale={locale:?}"
                    );
                }
            }
        }
    }

    h.set_language(Locale::En);
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(400.0), px(420.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(20);
    let sc_btn = pm_widget(&h, &h.primary_pane).monitor_scanner_button();
    h.click_node(sc_btn);
    wait_scanner_ready(&mut h, 50);
    h.click_a11y(accesskit::Role::Button, "More");
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    assert_contains_text(h.window(), "Sort");
}

#[test]
fn multi_outcome_master_detail_drilldown_and_non_binary_three_leg() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-multi-8",
        "Eight-Way Championship Market",
        &[
            ("m1", "Team Alpha", 0.30, "east"),
            ("m2", "Team Beta", 0.22, "east"),
            ("m3", "Team Gamma", 0.16, "east"),
            ("m4", "Team Delta", 0.12, "west"),
            ("m5", "Team Epsilon", 0.09, "west"),
            ("m6", "Team Zeta", 0.06, "west"),
            ("m7", "Team Eta", 0.04, "west"),
            ("m8", "Team Theta", 0.03, "west"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev),
            subpanel_tab: SubPanelTab::Outcomes,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);

    let initial_legs = pm_widget(&h, &h.primary_pane)
        .series()
        .visible_legs()
        .to_vec();
    assert_eq!(initial_legs.len(), 4);
    let initial_slots: Vec<u8> = initial_legs
        .iter()
        .map(|l| {
            let slot = pm_widget(&h, &h.primary_pane)
                .series()
                .color_slot(l)
                .expect("slot");
            assert!(usize::from(slot) < MAX_PINNED_MARKETS);
            slot
        })
        .collect();

    let mut checkbox_rects: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::CheckBox)
                && effective_opacity(h.window(), n.id) > 0.5
        })
        .map(|n| h.visual_rect_of(n.id))
        .collect();
    checkbox_rects.sort_by(|a, b| a.origin.y.0.total_cmp(&b.origin.y.0));
    assert!(checkbox_rects.len() >= 7);
    for r in &checkbox_rects[4..7] {
        h.click(
            r.origin.x.0 + r.size.width.0 * 0.5,
            r.origin.y.0 + r.size.height.0 * 0.5,
        );
        h.pump_until_idle(20);
    }
    assert_eq!(
        pm_widget(&h, &h.primary_pane).series().visible_legs().len(),
        MAX_PINNED_MARKETS
    );
    assert!(
        !h.spy.toasts().is_empty(),
        "7th pin attempt should trigger max-6 toast notice"
    );
    for (leg, expected_slot) in initial_legs.iter().zip(initial_slots.iter()) {
        assert_eq!(
            pm_widget(&h, &h.primary_pane).series().color_slot(leg),
            Some(*expected_slot),
            "existing curve colors must stay deterministic on pin"
        );
    }

    let chips = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .legend_chip_nodes();
    assert_eq!(chips.len(), MAX_PINNED_MARKETS);
    h.hover_node(chips[0]);
    h.pump_until_idle(20);
    assert!(
        effective_opacity(h.window(), chips[1]) < effective_opacity(h.window(), chips[0]),
        "legend hover must dim peer legend chips"
    );

    h.click_node(chips[0]);
    h.pump_until_idle(20);
    assert!(
        effective_opacity(h.window(), chips[0]) < 0.6,
        "hidden legend chip must have visually distinct dimmed opacity"
    );
    h.click_node(chips[0]);
    h.pump_until_idle(20);

    let drill_btns: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Inspect"))
        })
        .collect();
    assert!(!drill_btns.is_empty());
    h.click(
        drill_btns[0].x + drill_btns[0].width * 0.5,
        drill_btns[0].y + drill_btns[0].height * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.drilldown_market_id.as_ref())
            .is_some()
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).series().visible_legs().len(),
        2
    );

    h.click_a11y(accesskit::Role::Button, "Back");
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.drilldown_market_id.as_ref())
            .is_none()
    );

    let hub3 = MockPredictionHub::new();
    let three_leg_detail = make_three_leg_event("ev-three-leg", BASE_NOW_MS);
    let (ev3, _) = seed_full_event(&hub3, three_leg_detail, BASE_NOW_MS, false);
    let cfg3 = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev3)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev3),
            subpanel_tab: SubPanelTab::Book,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h3 = mount_single_pane(
        cfg3,
        hub3,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h3);
    assert_contains_text(h3.window(), "Win");
    assert_contains_text(h3.window(), "Draw");
    assert_contains_text(h3.window(), "Lose");
    assert_not_contains_text(h3.window(), "Yes");
    assert_not_contains_text(h3.window(), "No");
    h3.assert_rendered_text_integrity();

    let plot_r = h3.rect_of(
        pm_widget(&h3, &h3.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    h3.hover(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
    );
    h3.pump_until_idle(20);
    assert!(
        pm_widget(&h3, &h3.primary_pane)
            .chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_some()
    );
    assert_contains_text(h3.window(), "Win");
    assert_contains_text(h3.window(), "Draw");
    assert_contains_text(h3.window(), "Lose");
    h3.assert_rendered_text_integrity();
}

#[test]
fn chart_range_isolation_scales_units_ohlcv_ruler_dimming_and_distribution() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-chart-suite",
        "Chart Suite Event",
        &[
            ("mc-1", "Outcome Alpha", 0.62, "macro"),
            ("mc-2", "Outcome Beta", 0.38, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, legs) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev),
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);

    let mode_node = pm_widget(&h, &h.primary_pane).chart_mode_seg_node();
    assert!(
        node_effective_screen_rect(h.window(), mode_node)
            .is_none_or(|r| r.size.width.0 < 1.0 || r.size.height.0 < 1.0),
        "Trend/Distribution toggle must be hidden on categorical event"
    );

    let all_bounds_1 = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&legs[0], PredictionRange::All)
        .expect("all buf")
        .bounds_ms()
        .expect("all bounds");
    let rpcs_before_1h = hub.rpc_counts().series;

    h.click_text("1H");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .series()
            .get(&legs[0], PredictionRange::Hour1)
            .is_some()
    });
    h.pump_until_idle(20);
    let hour1_buf = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&legs[0], PredictionRange::Hour1)
        .expect("1h buf");
    let (h1_lo, h1_hi) = hour1_buf.bounds_ms().expect("1h bounds");
    assert!(
        h1_hi - h1_lo <= 3_600_000,
        "1H series must strictly stay within 1H window"
    );
    assert!(h1_lo > all_bounds_1.0);
    assert!(hub.rpc_counts().series > rpcs_before_1h);

    let rpcs_before_all2 = hub.rpc_counts().series;
    h.click_text("ALL");
    h.pump_until_idle(20);
    assert_eq!(
        hub.rpc_counts().series,
        rpcs_before_all2,
        "ALL -> 1H -> ALL must hit cache with 0 RPCs"
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .series()
            .get(&legs[0], PredictionRange::All)
            .unwrap()
            .bounds_ms(),
        Some(all_bounds_1)
    );

    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    assert_not_contains_text(h.window(), "Candlesticks");
    h.assert_rendered_text_integrity();

    h.click_text("Auto");
    h.pump_until_idle(20);
    h.click_text("Logit");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .chart_scale,
        ChartScale::Logit
    );

    h.click_text("Logit");
    h.pump_until_idle(20);
    h.click_text("0–100%");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .chart_scale,
        ChartScale::ZeroToHundred
    );

    for (cur_lbl, next_lbl, expected_unit) in [
        ("Probability (%)", "Price (¢)", OddsUnit::Cents),
        ("Price (¢)", "Decimal Odds (x)", OddsUnit::Decimal),
        ("Decimal Odds (x)", "American Odds (US)", OddsUnit::American),
        ("American Odds (US)", "Probability (%)", OddsUnit::Percent),
    ] {
        h.click_text(cur_lbl);
        h.pump_until_idle(20);
        h.click_text(next_lbl);
        h.pump_until_idle(20);
        assert_eq!(
            pm_widget(&h, &h.primary_pane)
                .active_tab_config()
                .unwrap()
                .odds_unit,
            expected_unit
        );
    }

    h.click_text("Linear");
    h.pump_until_idle(20);
    h.click_text("Step");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .curve_style,
        CurveStyle::Step
    );

    let switches: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Switch))
        .collect();
    assert!(switches.len() >= 5);
    for sw in &switches[..5] {
        h.click(sw.x + sw.width * 0.5, sw.y + sw.height * 0.5);
        h.pump_until_idle(20);
    }
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .show_future_dimming
    );

    h.click_node(opt_btn);
    h.pump_until_idle(20);

    let plot_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    h.hover(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.45,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.45,
    );
    h.pump_until_idle(20);
    {
        let cs = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart");
        let mask_rect = node_effective_screen_rect(h.window(), cs.future_dim_mask())
            .expect("future dim mask rect");
        assert!(mask_rect.size.width.0 > 10.0);
        let hc = cs.hover_card_node().expect("hover card visible");
        let hc_rect = h.visual_rect_of(hc);
        assert!(hc_rect.size.width.0 > 100.0 && hc_rect.size.height.0 > 20.0);
    }
    h.assert_rendered_text_integrity();

    let p0 = LogicalPoint::new(
        px(plot_r.origin.x.0 + plot_r.size.width.0 * 0.25),
        px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.50),
    );
    let p1 = LogicalPoint::new(
        px(plot_r.origin.x.0 + plot_r.size.width.0 * 0.72),
        px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.35),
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
            position: p1,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: p1,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_until_idle(20);
    {
        let band = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .ruler_band();
        assert!(effective_opacity(h.window(), band) > 0.5);
    }
    h.assert_rendered_text_integrity();
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    {
        let band = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .ruler_band();
        assert!(effective_opacity(h.window(), band) <= 0.01);
    }

    let full_span = pm_widget(&h, &h.primary_pane).viewport().span_ms();
    h.wheel_px(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        0.0,
        -320.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(20);
    assert!(pm_widget(&h, &h.primary_pane).viewport().span_ms() < full_span);

    h.drag(
        (
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.3,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        ),
        (
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.75,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        ),
        5,
    );
    h.pump_until_idle(20);
    assert!(
        !pm_widget(&h, &h.primary_pane)
            .viewport()
            .is_following_latest
    );
    h.click_text("Back to Latest");
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .viewport()
            .is_following_latest
    );

    let xaxis_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("chart")
            .x_axis_row(),
    );
    let span_before_stretch = pm_widget(&h, &h.primary_pane).viewport().span_ms();
    h.drag(
        (
            xaxis_r.origin.x.0 + xaxis_r.size.width.0 * 0.5,
            xaxis_r.origin.y.0 + xaxis_r.size.height.0 * 0.5,
        ),
        (
            xaxis_r.origin.x.0 + xaxis_r.size.width.0 * 0.2,
            xaxis_r.origin.y.0 + xaxis_r.size.height.0 * 0.5,
        ),
        4,
    );
    h.pump_until_idle(20);
    assert!(
        (pm_widget(&h, &h.primary_pane).viewport().span_ms() - span_before_stretch).abs() > 1.0
    );

    h.double_click(
        plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
        plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    assert!(!pm_widget(&h, &h.primary_pane).viewport().is_zoomed());

    let hub_k = MockPredictionHub::new();
    hub_k.set_venue_loaded(VenueId::Kalshi, true);
    let kalshi_detail = make_kalshi_ohlcv_event("ev-kalshi-ohlcv", BASE_NOW_MS);
    let (ev_k, _) = seed_full_event(&hub_k, kalshi_detail, BASE_NOW_MS, true);
    let cfg_k = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev_k)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev_k),
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut hk = mount_single_pane(
        cfg_k,
        hub_k,
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut hk);
    let k_opt = pm_widget(&hk, &hk.primary_pane).chart_options_button();
    hk.click_node(k_opt);
    hk.pump_until_idle(20);
    assert_contains_text(hk.window(), "Candlesticks");
    hk.assert_rendered_text_integrity();

    let hub_d = MockPredictionHub::new();
    let ladder_detail = make_threshold_ladder_event("ev-btc-ladder", BASE_NOW_MS);
    let (ev_d, _) = seed_full_event(&hub_d, ladder_detail, BASE_NOW_MS, false);
    let cfg_d = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev_d)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev_d),
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut hd = mount_single_pane(
        cfg_d,
        hub_d,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut hd);
    let mode_d = pm_widget(&hd, &hd.primary_pane).chart_mode_seg_node();
    let mode_r = node_effective_screen_rect(hd.window(), mode_d).expect("mode seg visible");
    assert!(mode_r.size.width.0 > 40.0);
    hd.click_text("Distribution");
    hd.pump_until_idle(20);
    assert_eq!(
        pm_widget(&hd, &hd.primary_pane)
            .active_tab_config()
            .unwrap()
            .chart_mode,
        ChartMode::Distribution
    );
    assert_contains_text(hd.window(), "EV");
    assert_contains_text(hd.window(), "P25");
    assert_contains_text(hd.window(), "P75");
    hd.assert_rendered_text_integrity();
    assert_no_zero_size_charts(hd.window());
}

#[test]
fn vertical_book_depth_trades_rules_and_collapsed_keepalive() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-subpanels",
        "Subpanel Comprehensive Event",
        &[
            ("ms-1", "Market Alpha", 0.55, "macro"),
            ("ms-2", "Market Beta", 0.45, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Resolved,
        BASE_NOW_MS,
    );
    let (ev, legs) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let audio = make_test_audio();
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev.clone()),
            subpanel_tab: SubPanelTab::Book,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        Some(Arc::clone(&audio)),
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .asks
            .is_empty()
    });
    h.pump_until_idle(25);
    h.assert_rendered_text_integrity();

    let book_img = h.readback();
    {
        let w = pm_widget(&h, &h.primary_pane);
        let bv = w.subpanel().and_then(|s| s.book()).expect("book view");
        let hdrs = bv.header_nodes();
        let aligned = [
            (hdrs[0], ColAlign::Start),
            (hdrs[1], ColAlign::End),
            (hdrs[2], ColAlign::End),
        ];
        let ask_rows_raw = bv.visible_side_rows(true);
        let ask_rows: Vec<Vec<_>> = ask_rows_raw.iter().map(|r| r.to_vec()).collect();
        assert_column_headers_aligned(h.window(), &aligned, &ask_rows, 2.0);
        let right_cells: Vec<_> = ask_rows_raw.iter().map(|r| r[2]).collect();
        assert_column_right_ink_aligned(h.window(), &book_img, &right_cells, 4);

        let (bar, row) = bv.side_bar_and_row(false, 0).expect("bid bar 0");
        let expected_ratio = w.book_snapshot().bids[0].depth_ratio;
        assert_edge_anchored_bar(
            h.window(),
            bar,
            row,
            BarAnchor::Right,
            expected_ratio,
            0.45,
            2.0,
        );
    }

    assert_contains_text(h.window(), "$1k");
    assert_contains_text(h.window(), "$5k");
    assert_contains_text(h.window(), "$25k");

    h.click_a11y(accesskit::Role::RadioButton, "Bids");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .book_mode,
        BookMode::BidsOnly
    );
    h.click_a11y(accesskit::Role::RadioButton, "All");
    h.pump_until_idle(20);

    h.click_text("1.0%");
    h.pump_until_idle(20);
    h.click_text("5.0%");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .book_grouping_mult,
        5
    );
    h.click_text("5.0%");
    h.pump_until_idle(20);
    h.click_text("1.0%");
    h.pump_until_idle(20);

    let bid_row_r = {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book");
        let (_, row) = bv.side_bar_and_row(false, 1).expect("bid row 1");
        h.visual_rect_of(row)
    };
    h.hover(
        bid_row_r.origin.x.0 + bid_row_r.size.width.0 * 0.5,
        bid_row_r.origin.y.0 + bid_row_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    {
        let w = pm_widget(&h, &h.primary_pane);
        assert!(
            w.subpanel()
                .and_then(|s| s.book())
                .and_then(|b| b.hover_card_node())
                .is_some(),
            "book row hover must open VWAP HoverCard"
        );
        let proj = w.chart_surface().expect("chart").book_proj_line();
        assert!(
            effective_opacity(h.window(), proj) > 0.5,
            "book row hover must project horizontal price line onto chart"
        );
    }
    h.assert_rendered_text_integrity();
    h.wheel_px(
        bid_row_r.origin.x.0 + bid_row_r.size.width.0 * 0.5,
        bid_row_r.origin.y.0 + bid_row_r.size.height.0 * 0.5,
        0.0,
        120.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);

    hub.set_book(legs[1].clone(), Err(MarketError::NoOrderBook));
    h.click_a11y(accesskit::Role::RadioButton, "No");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No order book available"))
    });
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane).book_snapshot().is_empty,
        "switching outcome leg must clear stale book immediately"
    );

    hub.set_book(legs[0].clone(), Err(MarketError::RateLimited));
    h.click_a11y(accesskit::Role::RadioButton, "Yes");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });
    h.pump_until_idle(20);
    hub.set_book(
        legs[0].clone(),
        Ok(make_book(
            legs[0].clone(),
            48,
            Decimal::new(1, 2),
            BASE_NOW_MS,
        )),
    );
    h.click_text("Retry");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .is_empty
    });
    h.pump_until_idle(20);

    h.click_text("Depth");
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Bid -2pp");
    assert_contains_text(h.window(), "Ask +2pp");
    assert_no_zero_size_charts(h.window());
    let depth_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.depth())
            .expect("depth")
            .plot_host(),
    );
    h.hover(
        depth_r.origin.x.0 + depth_r.size.width.0 * 0.5,
        depth_r.origin.y.0 + depth_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);

    let hub_empty_depth = MockPredictionHub::new();
    let empty_detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-empty-depth",
        "Empty Depth Event",
        &[("med-1", "Quiet Market", 0.50, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev_ed, ed_legs) = seed_full_event(&hub_empty_depth, empty_detail, BASE_NOW_MS, false);
    hub_empty_depth.set_book(ed_legs[0].clone(), Err(MarketError::NoOrderBook));
    let mut h_ed = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev_ed)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev_ed),
                subpanel_tab: SubPanelTab::Depth,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub_empty_depth,
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h_ed);
    assert_contains_text(h_ed.window(), "No depth data available");
    h_ed.assert_rendered_text_integrity();

    h.click_text("Trades");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
            && hub.active_trades_streams() >= 1
    });
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();

    h.click_text("All");
    h.pump_until_idle(20);
    h.click_text("$1K");
    h.pump_until_idle(20);
    assert!(
        (pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .trade_min_notional
            - 1_000.0)
            .abs()
            < 1e-6
    );
    h.click_text("$1K");
    h.pump_until_idle(20);
    h.click_text("All");
    h.pump_until_idle(20);

    h.click_text("$10K");
    h.pump_until_idle(20);
    h.click_text("$5K");
    h.pump_until_idle(20);
    assert!(
        (pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .whale_threshold
            - 5_000.0)
            .abs()
            < 1e-6
    );

    h.click_a11y(accesskit::Role::Button, "Whale trade alert sound");
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .whale_sound_enabled
    );

    let cues_before = audio.recorded_cues().len();
    hub.push_trades_live(vec![PredictionTrade {
        trade_id: SmolStr::new_static("whale-burst-1"),
        leg: legs[0].clone(),
        price: dec(0.55),
        size: Decimal::new(15_000, 0),
        notional: Decimal::new(8_250, 0),
        side: TradeSide::Buy,
        timestamp: ts(BASE_NOW_MS + 100),
    }]);
    h.pump_until(Duration::from_secs(2), |_| {
        audio.recorded_cues().len() > cues_before
    });
    assert_eq!(
        audio.recorded_cues().last().map(|c| c.as_str()),
        Some(CUE_WHALE_TRADE.as_str())
    );
    let after_first_whale = audio.recorded_cues().len();

    clock.advance_ms(100);
    hub.push_trades_live(vec![PredictionTrade {
        trade_id: SmolStr::new_static("whale-burst-2"),
        leg: legs[0].clone(),
        price: dec(0.56),
        size: Decimal::new(15_000, 0),
        notional: Decimal::new(8_400, 0),
        side: TradeSide::Buy,
        timestamp: ts(BASE_NOW_MS + 200),
    }]);
    h.pump_frames(6, 16.6);
    assert_eq!(
        audio.recorded_cues().len(),
        after_first_whale,
        "whale cue must respect 250ms cooldown"
    );

    clock.advance_ms(260);
    hub.push_trades_live(vec![PredictionTrade {
        trade_id: SmolStr::new_static("whale-burst-3"),
        leg: legs[0].clone(),
        price: dec(0.57),
        size: Decimal::new(15_000, 0),
        notional: Decimal::new(8_550, 0),
        side: TradeSide::Buy,
        timestamp: ts(BASE_NOW_MS + 460),
    }]);
    h.pump_until(Duration::from_secs(2), |_| {
        audio.recorded_cues().len() > after_first_whale
    });

    for batch_idx in 0..10usize {
        let burst: Vec<PredictionTrade> = (0..60)
            .map(|i| PredictionTrade {
                trade_id: format_smolstr!("cap-{batch_idx}-{i}"),
                leg: legs[0].clone(),
                price: dec(0.54),
                size: Decimal::new(200, 0),
                notional: Decimal::new(108, 0),
                side: if i % 2 == 0 {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                timestamp: ts(BASE_NOW_MS + 1_000 + (batch_idx * 60 + i) as i64),
            })
            .collect();
        hub.push_trades_live(burst);
        h.pump_frames(2, 16.6);
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane).trades().len() == 500
    });
    assert!(pm_widget(&h, &h.primary_pane).trades().len() <= 500);

    h.click_a11y(accesskit::Role::Button, "Collapse sub-panel");
    h.pump_until_idle(20);
    h.pump_until(Duration::from_secs(2), |_| {
        hub.active_book_streams() == 0 && hub.active_trades_streams() == 1
    });
    assert_eq!(hub.active_book_streams(), 0);
    assert_eq!(
        hub.active_trades_streams(),
        1,
        "trades stream must stay alive while collapsed when whale_sound_enabled is ON"
    );

    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    let switches: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Switch))
        .collect();
    h.click(
        switches[3].x + switches[3].width * 0.5,
        switches[3].y + switches[3].height * 0.5,
    );
    h.pump_until_idle(20);
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    h.pump_until(Duration::from_secs(2), |_| {
        hub.active_book_streams() == 1 && hub.active_trades_streams() == 1
    });
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .show_bid_ask_guides
    );

    h.click_a11y(accesskit::Role::Button, "Expand sub-panel");
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Whale trade alert sound");
    h.pump_until_idle(20);
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    let switches2: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Switch))
        .collect();
    h.click(
        switches2[3].x + switches2[3].width * 0.5,
        switches2[3].y + switches2[3].height * 0.5,
    );
    h.pump_until_idle(20);
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::Button, "Collapse sub-panel");
    h.pump_until(Duration::from_secs(2), |_| {
        hub.active_book_streams() == 0 && hub.active_trades_streams() == 0
    });
    assert_eq!(hub.active_book_streams(), 0);
    assert_eq!(hub.active_trades_streams(), 0);

    h.click_a11y(accesskit::Role::Button, "Expand sub-panel");
    h.pump_until_idle(20);
    h.click_text("Rules");
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Event Rules");
    assert_contains_text(h.window(), "Focused Market Rules");
    assert_contains_text(h.window(), "Trading Close");
    assert_contains_text(h.window(), "Resolution Expiry");
    assert_contains_text(h.window(), "Resolved outcome");
    h.assert_rendered_text_integrity();

    let rules_r = h.rect_of(
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.rules())
            .expect("rules")
            .root(),
    );
    for _ in 0..24 {
        let ext = h.dom_nodes().into_iter().find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Open on Polymarket"))
        });
        if let Some(btn) = ext
            && let Some(er) = node_effective_screen_rect(h.window(), btn.id)
            && er.origin.y.0 >= rules_r.origin.y.0
            && er.origin.y.0 + er.size.height.0 <= rules_r.origin.y.0 + rules_r.size.height.0
        {
            break;
        }
        h.wheel_px(
            rules_r.origin.x.0 + rules_r.size.width.0 * 0.5,
            rules_r.origin.y.0 + rules_r.size.height.0 * 0.5,
            0.0,
            240.0,
            Modifiers::empty(),
        );
    }
    h.pump_until_idle(60);
    h.assert_rendered_text_integrity();
    let ext_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Open on Polymarket"))
        })
        .expect("Open on Polymarket button");
    let ext_r = node_effective_screen_rect(h.window(), ext_btn.id).expect("external btn rect");
    h.click(
        ext_r.origin.x.0 + ext_r.size.width.0 * 0.5,
        ext_r.origin.y.0 + ext_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        h.spy
            .open_urls()
            .iter()
            .any(|u| u.as_str() == "https://polymarket.com/event/ev-subpanels"),
        "expected external Polymarket URL in spy.open_urls(), got {:?}",
        h.spy.open_urls()
    );
}

#[test]
fn overround_vig_norm_apy_oracle_and_countdown() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-quant",
        "Quant Overround Event",
        &[
            ("mq-1", "Outcome One", 0.40, "macro"),
            ("mq-2", "Outcome Two", 0.342, "macro"),
            ("mq-3", "Outcome Three", 0.30, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Proposed,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev),
            subpanel_tab: SubPanelTab::Outcomes,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    assert_contains_text(h.window(), "104.2%");
    assert_contains_text(h.window(), "+4.2%");
    assert_contains_text(h.window(), "APY");
    assert_contains_text(h.window(), "Oracle resolution proposed");
    h.assert_rendered_text_integrity();

    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    let switches: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Switch))
        .collect();
    h.click(
        switches[5].x + switches[5].width * 0.5,
        switches[5].y + switches[5].height * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .vig_normalized
    );
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "38.4%");
    h.assert_rendered_text_integrity();

    clock.advance_secs(6 * 86_400 + 3_600);
    h.pump_frames(3, 16.6);
    assert_contains_text(h.window(), "23h");

    clock.advance_secs(2 * 86_400);
    h.pump_frames(3, 16.6);
    assert_contains_text(h.window(), "Ended");

    let hub_none = MockPredictionHub::new();
    let detail_none = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-no-me",
        "Independent Outcomes Event",
        &[
            ("mn-1", "Outcome X", 0.55, "macro"),
            ("mn-2", "Outcome Y", 0.52, "macro"),
        ],
        None,
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev_n, _) = seed_full_event(&hub_none, detail_none, BASE_NOW_MS, false);
    let mut hn = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev_n)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev_n),
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub_none,
        Arc::new(ManualPredictionClock::new(BASE_NOW_MS)),
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut hn);
    assert_not_contains_text(hn.window(), "Σ");
    assert_not_contains_text(hn.window(), "Oracle resolution");
}

#[test]
fn resilience_gap_eof_follow_rejection_timezone_and_ai_translate() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-resilience",
        "Resilience & Localization Event",
        &[("mr-1", "Primary Outcome", 0.60, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, legs) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let mut scan_card = make_scanner_cards(1, BASE_NOW_MS).remove(0);
    scan_card.event = ev.clone();
    scan_card.title = SmolStr::new_static("Resilience & Localization Event");
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: vec![scan_card],
            categories: Vec::new(),
            next_cursor: None,
        },
    );

    let translator = MockTranslator::new(MockTranslatorMode::Available);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev.clone()),
            subpanel_tab: SubPanelTab::Book,
            show_bid_ask_guides: true,
            whale_sound_enabled: true,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        Some(Arc::clone(&translator)),
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |_| {
        hub.active_series_streams() >= 1
            && hub.active_book_streams() >= 1
            && hub.active_trades_streams() >= 1
    });
    h.pump_until_idle(20);

    let before_gap = hub.rpc_counts();
    hub.set_book(
        legs[0].clone(),
        Ok(PredictionOrderBook {
            leg: legs[0].clone(),
            tick_size: Decimal::new(1, 2),
            bids: vec![OrderBookLevel {
                price: dec(0.67),
                quantity: Decimal::new(9_000, 0),
            }],
            asks: vec![OrderBookLevel {
                price: dec(0.69),
                quantity: Decimal::new(9_000, 0),
            }],
            last_trade_price: Some(dec(0.68)),
            timestamp: ts(BASE_NOW_MS + 5_000),
        }),
    );
    hub.set_series_for_range(
        ev.clone(),
        PredictionRange::All,
        Ok(vec![PredictionSeries {
            leg: legs[0].clone(),
            points: vec![
                PredictionPricePoint {
                    timestamp: ts(BASE_NOW_MS - 3_600_000),
                    probability: dec(0.65),
                },
                PredictionPricePoint {
                    timestamp: ts(BASE_NOW_MS + 5_000),
                    probability: dec(0.68),
                },
            ],
            candles: Vec::new(),
        }]),
    );
    hub.set_trades(
        legs[0].clone(),
        Ok(vec![PredictionTrade {
            trade_id: SmolStr::new_static("post-gap-trade"),
            leg: legs[0].clone(),
            price: dec(0.68),
            size: Decimal::new(1_000, 0),
            notional: Decimal::new(680, 0),
            side: TradeSide::Buy,
            timestamp: ts(BASE_NOW_MS + 5_000),
        }]),
    );

    assert!(hub.inject_series_gap() >= 1);
    assert!(hub.inject_book_gap() >= 1);
    assert!(hub.inject_trades_gap() >= 1);
    h.pump_until(Duration::from_secs(3), |_| {
        let c = hub.rpc_counts();
        c.series > before_gap.series && c.book > before_gap.book && c.trades > before_gap.trades
    });
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).book_snapshot().best_bid,
        Some(dec(0.67))
    );

    let subs_before_eof = hub.rpc_counts();
    hub.inject_book_eof();
    hub.inject_trades_eof();
    hub.inject_series_eof();
    h.pump_until(Duration::from_secs(3), |_| {
        let c = hub.rpc_counts();
        c.book_subs > subs_before_eof.book_subs
            && c.trades_subs > subs_before_eof.trades_subs
            && c.series_subs > subs_before_eof.series_subs
    });

    let rpcs_before_reject = hub.rpc_counts();
    let pane_id = h.primary_pane.clone();
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("window");
        let theme = h.host.current_theme(reactive);
        let scope = reactive.create_scope(None);
        let root_node = window.root();
        let mut surface = {
            let mut ui = UiContext::new(window, theme.clone());
            WidgetSurface::mount(&mut ui, root_node)
        };
        let mut outbox = WidgetOutbox::default();
        let mut ctx = WidgetContext {
            ui: UiContext::new(window, theme),
            reactive,
            host: &h.host,
            scope,
            pane_id: pane_id.clone(),
            instance_id: WidgetInstanceId::next(),
            surface: &mut surface,
            outbox: &mut outbox,
            missing_tab_policy: FollowMissingTabPolicy::PreviewSlot,
            detach_sink: DetachDragSink::default(),
            visible: true,
            follow_group: Some(FollowGroup::GROUP_1),
        };
        let w = h
            .manager
            .stage_mut()
            .pane_widget_mut::<PredictionMarketWidget>(&pane_id)
            .expect("widget");
        let spot_btc = InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            SmolStr::new_static("BTC/USDT"),
        ));
        assert_eq!(
            w.on_follow_instrument(&spot_btc, &mut ctx),
            FollowOutcome::RejectedIncompatible
        );
    }
    assert_eq!(
        hub.rpc_counts().event_detail,
        rpcs_before_reject.event_detail
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .event_detail()
            .map(|d| &d.event),
        Some(&ev)
    );

    h.click_text("Trades");
    h.pump_until_idle(20);
    h.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("+08:00"));
    h.pump_until_idle(20);
    let texts_plus8 = h.visible_texts();
    h.set_time_zone(UtcOffset::from_hms(-5, 0, 0).expect("-05:00"));
    h.pump_until_idle(20);
    let texts_minus5 = h.visible_texts();
    assert_ne!(
        texts_plus8, texts_minus5,
        "local timezone switch +08:00 -> -05:00 must update rendered timestamps"
    );

    h.click_a11y(accesskit::Role::Button, "Translate");
    h.pump_until_idle(20);
    assert_eq!(
        translator.call_count(),
        0,
        "AI translate on Locale::En must invoke 0 translator calls"
    );

    h.set_language(Locale::ZhCn);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .translations()
            .is_empty()
            && harness.visible_texts().iter().any(|t| t.contains("译:"))
    });
    h.pump_until_idle(20);
    assert!(translator.call_count() >= 1);
    assert!(translator.translated_items() >= 1);
    assert_contains_text(h.window(), "译:Resilience & Localization Event");
    let zh_tabs = pm_widget(&h, &h.primary_pane).tab_labels(&h.host);
    assert!(zh_tabs[0].starts_with("译:"));

    h.click_text("结果");
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "译:Primary Outcome");

    h.click_text("规则");
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "译:");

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
    assert_contains_text(h.window(), "译:Primary Outcome");
    h.assert_rendered_text_integrity();

    let unavail_translator = MockTranslator::new(MockTranslatorMode::Unavailable);
    let mut h_unavail = mount_single_pane(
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
        Some(Arc::clone(&unavail_translator)),
        None,
        LogicalSize::new(px(1024.0), px(700.0)),
    );
    wait_monitor_ready(&mut h_unavail);
    h_unavail.set_language(Locale::ZhCn);
    h_unavail.pump_until_idle(20);
    h_unavail.click_a11y(accesskit::Role::Button, "翻译");
    h_unavail.pump_until_idle(20);
    let toasts_unavail = h_unavail.spy.toasts().len();
    assert!(
        toasts_unavail >= 1,
        "unavailable translator must push explicit Toast notification"
    );

    unavail_translator.set_mode(MockTranslatorMode::ModelUnset);
    h_unavail.click_a11y(accesskit::Role::Button, "翻译");
    h_unavail.pump_until_idle(20);
    h_unavail.click_a11y(accesskit::Role::Button, "翻译");
    h_unavail.pump_until_idle(20);
    let toasts_unset = h_unavail.spy.toasts().len();
    assert!(
        toasts_unset > toasts_unavail,
        "ModelUnset translator must push explicit Toast notification"
    );

    unavail_translator.set_mode(MockTranslatorMode::Failed(SmolStr::new_static(
        "synthetic failure",
    )));
    h_unavail.click_a11y(accesskit::Role::Button, "翻译");
    h_unavail.pump_until_idle(20);
    h_unavail.click_a11y(accesskit::Role::Button, "翻译");
    h_unavail.pump_until(Duration::from_secs(3), |harness| {
        harness.spy.toasts().len() > toasts_unset
    });
}
