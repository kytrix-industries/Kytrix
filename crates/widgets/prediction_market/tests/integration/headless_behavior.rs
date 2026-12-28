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
    headless::{
        DomDumpNode, RenderedTextSample, effective_opacity, node_effective_screen_rect,
        node_text_style,
    },
    kit::{context::UiContext, icon::IconName},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::{DetachDragSink, Widget, WidgetContext, WidgetOutbox},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    headless::{
        assertions::{
            BarAnchor, ColAlign, assert_column_headers_aligned, assert_column_right_ink_aligned,
            assert_contains_text, assert_edge_anchored_bar, assert_no_zero_size_charts,
            assert_not_blank, assert_not_contains_text, find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    identity::WidgetInstanceId,
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{FollowGroup, TabId},
    services::VenueHostRequest,
    status::WidgetSurface,
};
use widget_prediction_market::{
    clock::ManualPredictionClock,
    config::{
        BookMode, ChartMode, ChartScale, CurveStyle, DetailTab, MAX_PINNED_MARKETS, OddsUnit,
        PredictionMarketTabConfig, PrimarySubpanelTab, SubPanelDock, WidgetMode,
    },
    viewport::DetailHostMode,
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
            primary_tab: PrimarySubpanelTab::Outcomes,
            detail_market_id: Some(SmolStr::new_static("ma-2")),
            detail_tab: DetailTab::Book,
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

    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Select instrument").is_none(),
        "prediction market tab strip must NOT render inline Select instrument button"
    );
    let strip_root = pm_widget(&h, &h.primary_pane).tab_strip().root();
    assert!(
        !subtree_has_icon(h.window(), strip_root, IconName::Coins),
        "prediction market tab strip must NOT render Coins icon"
    );

    let sc_btn = pm_widget(&h, &h.primary_pane).monitor_scanner_button();
    h.click_node(sc_btn);
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Scanner)
    );
    assert!(h.spy.picker_requests().is_empty());

    h.click_a11y(accesskit::Role::Button, "Back to Event");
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
    right_click_point(
        &mut h,
        tab_node.x + tab_node.width * 0.5,
        tab_node.y + tab_node.height * 0.5,
    );
    assert!(h.window().has_open_popups());
    assert_not_contains_text(h.window(), "Select instrument");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let sc_btn2 = pm_widget(&h, &h.primary_pane).monitor_scanner_button();
    h.click_node(sc_btn2);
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
    assert_eq!(active_cfg.detail_market_id.as_deref(), Some("mb-1"));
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
            primary_tab: PrimarySubpanelTab::Outcomes,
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
                    .is_some_and(|l| l.contains("Inspect") || l.contains("Back to Compare"))
        })
        .collect();
    assert!(
        drill_btns.is_empty(),
        "drilldown Inspect / Back to Compare buttons must not exist"
    );

    let (_, row0) = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("outcome row 0");
    let row0_r = h.visual_rect_of(row0);
    h.click(
        row0_r.origin.x.0 + row0_r.size.width.0 * 0.5,
        row0_r.origin.y.0 + row0_r.size.height.0 * 0.5,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_deref()),
        Some("m1")
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).series().visible_legs().len(),
        MAX_PINNED_MARKETS,
        "opening detail panel must preserve all 6 pinned main chart curves"
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .series()
            .detail_visible_legs()
            .len(),
        2
    );

    h.click_a11y(accesskit::Role::Button, "Close detail panel");
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_ref())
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
            primary_tab: PrimarySubpanelTab::Outcomes,
            detail_tab: DetailTab::Book,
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
    assert_eq!(
        pm_widget(&h3, &h3.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_deref()),
        Some("match-final")
    );
    assert_contains_text(h3.window(), "Win");
    assert_contains_text(h3.window(), "Draw");
    assert_contains_text(h3.window(), "Lose");
    let legend_chips_3 = pm_widget(&h3, &h3.primary_pane)
        .chart_surface()
        .expect("chart")
        .legend_chip_nodes();
    let leg_slot_3 = pm_widget(&h3, &h3.primary_pane)
        .subpanel()
        .and_then(|s| s.active_detail())
        .expect("detail")
        .leg_control_slot();
    let leg_radios_3: Vec<_> = h3
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::RadioButton)
                && is_descendant_of(h3.window(), n.id, leg_slot_3)
        })
        .collect();
    assert_eq!(leg_radios_3.len(), 3);
    for r in &leg_radios_3 {
        let lbl = r.a11y_label.as_deref().unwrap_or("");
        assert!(
            lbl != "Yes" && lbl != "No",
            "3-leg market must not display Yes/No in leg switcher, got {lbl:?}"
        );
    }
    for chip in &legend_chips_3 {
        let chip_texts: Vec<_> = h3
            .dom_nodes()
            .into_iter()
            .filter(|n| n.visible && is_descendant_of(h3.window(), n.id, *chip))
            .filter_map(|n| n.text)
            .collect();
        assert!(
            chip_texts.iter().all(|t| t != "Yes" && t != "No"),
            "3-leg market legend chip must not display Yes/No, got {chip_texts:?}"
        );
    }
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
    assert_contains_text(h.window(), "Candlesticks");
    let (_, candles_sw) = find_setting_row_and_switch(h.window(), "Candlesticks");
    assert!(
        effective_opacity(h.window(), candles_sw.id) <= 0.5,
        "Candlesticks switch must be visible in disabled state when no OHLCV data exists"
    );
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

    for lbl in [
        "50% midline",
        "Bid/Ask spread guides",
        "Future-dimming mask",
        "Range ruler",
    ] {
        click_switch_by_label(&mut h, lbl);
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
            primary_tab: PrimarySubpanelTab::Outcomes,
            detail_market_id: Some(SmolStr::new_static("ms-1")),
            detail_tab: DetailTab::Book,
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

    click_exact_text(&mut h, "1.0%");
    h.pump_until_idle(20);
    click_exact_text(&mut h, "5.0%");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .book_grouping_mult,
        5
    );
    click_exact_text(&mut h, "5.0%");
    h.pump_until_idle(20);
    click_exact_text(&mut h, "1.0%");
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
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("med-1")),
                detail_tab: DetailTab::Depth,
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
    click_switch_by_label(&mut h, "Bid/Ask spread guides");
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
    click_switch_by_label(&mut h, "Bid/Ask spread guides");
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
            primary_tab: PrimarySubpanelTab::Outcomes,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_single_pane(
        cfg,
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1400.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    assert_contains_text(h.window(), "Sum:");
    assert_contains_text(h.window(), "104.2%");
    assert_contains_text(h.window(), "+4.2%");
    assert_contains_text(h.window(), "APY:");
    assert_contains_text(h.window(), "Oracle resolution proposed");
    h.assert_rendered_text_integrity();

    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    click_switch_by_label(&mut h, "Normalize (100%)");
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
    assert_not_contains_text(hn.window(), "Sum:");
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
            primary_tab: PrimarySubpanelTab::Outcomes,
            detail_market_id: Some(SmolStr::new_static("mr-1")),
            detail_tab: DetailTab::Book,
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

    h.click_text("全部结果");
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

fn is_descendant_of(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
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

fn subtree_icons(window: &ui::app::Window, root: NodeId) -> Vec<(NodeId, IconName)> {
    ui::headless::dump_dom_nodes(window)
        .into_iter()
        .filter(|n| {
            n.visible
                && n.kind == "Image"
                && effective_opacity(window, n.id) > 0.01
                && is_descendant_of(window, n.id, root)
        })
        .filter_map(|n| {
            let img = window.image_content(n.id)?;
            let icon = IconName::from_resource_id(img.resource_id)?;
            Some((n.id, icon))
        })
        .collect()
}

fn subtree_has_icon(window: &ui::app::Window, root: NodeId, target: IconName) -> bool {
    subtree_icons(window, root)
        .into_iter()
        .any(|(_, icon)| icon == target)
}

fn assert_sample_unclipped_untruncated(sample: &RenderedTextSample, context: &str) {
    assert!(
        !sample.is_truncated,
        "{context}: text {:?} unexpectedly truncated (layout={:?}, glyph={:?})",
        sample.text, sample.layout_rect, sample.glyph_rect
    );
    let clipped = sample.clipped_glyph_rect.unwrap_or_else(|| {
        panic!(
            "{context}: text {:?} was fully clipped out (glyph={:?}, clip={:?})",
            sample.text, sample.glyph_rect, sample.clip_rect
        )
    });
    assert!(
        sample.glyph_rect.origin.x.0 >= sample.clip_rect.origin.x.0 - 0.6
            && sample.glyph_rect.right().0 <= sample.clip_rect.right().0 + 0.6
            && sample.glyph_rect.origin.y.0 >= sample.clip_rect.origin.y.0 - 0.6
            && sample.glyph_rect.bottom().0 <= sample.clip_rect.bottom().0 + 0.6
            && (clipped.size.width.0 - sample.glyph_rect.size.width.0).abs() <= 0.8,
        "{context}: text {:?} clipped by ancestor (glyph={:?}, clip={:?}, clipped={:?})",
        sample.text,
        sample.glyph_rect,
        sample.clip_rect,
        clipped
    );
}

fn find_setting_row_and_switch(
    window: &ui::app::Window,
    label: &str,
) -> (DomDumpNode, DomDumpNode) {
    let nodes = ui::headless::dump_dom_nodes(window);
    let lbl_node = nodes
        .iter()
        .find(|n| n.visible && n.text.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no visible setting row label {label:?}"));
    let left_id = lbl_node.parent.expect("label parent");
    let row_id = window.parent(left_id).expect("setting row");
    let row_dump = nodes
        .iter()
        .find(|n| n.id == row_id)
        .expect("row dump")
        .clone();
    let sw_dump = nodes
        .iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Switch)
                && is_descendant_of(window, n.id, row_id)
        })
        .unwrap_or_else(|| panic!("no visible switch inside setting row {label:?}"))
        .clone();
    (row_dump, sw_dump)
}

fn find_switch_thumb(window: &ui::app::Window, switch_root: NodeId) -> NodeId {
    let track = window.children(switch_root)[0];
    window.children(track)[0]
}

fn click_switch_by_label(h: &mut WidgetHarness, label: &str) {
    let (_, sw) = find_setting_row_and_switch(h.window(), label);
    h.click(sw.x + sw.width * 0.5, sw.y + sw.height * 0.5);
    h.pump_until_idle(60);
}

fn click_outcome_row_by_label(h: &mut WidgetHarness, label: &str) {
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

fn click_exact_text(h: &mut WidgetHarness, label: &str) {
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no visible text node equal to {label:?}"));
    let r = h.visual_rect_of(node.id);
    h.click(
        r.origin.x.0 + r.size.width.0 * 0.5,
        r.origin.y.0 + r.size.height.0 * 0.5,
    );
}

fn hover_and_wait_tooltip(h: &mut WidgetHarness, x: f32, y: f32) {
    h.hover(4.0, 4.0);
    h.pump_frame(16.6);
    h.hover(x, y);
    h.pump_frame(500.0);
    h.pump_frame(16.6);
}

fn right_click_point(h: &mut WidgetHarness, x: f32, y: f32) {
    let pt = LogicalPoint::new(px(x), px(y));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pt,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
}

#[test]
fn dec01_summary_strip_alignment_zero_clipping_progressive_hide_no_rules_btn() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec01",
        "Federal Reserve Interest Rate Decision Summary Strip Alignment Event",
        &[
            ("d1-a", "Cut 25bps", 0.52, "macro"),
            ("d1-b", "Hold", 0.34, "macro"),
            ("d1-c", "Cut 50bps", 0.182, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let title_str = detail.title.to_string();
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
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

    let toolbar_node = pm_widget(&h, &h.primary_pane).toolbar_node();
    let summary_node = pm_widget(&h, &h.primary_pane).summary_root_node();
    let tb_rect = node_effective_screen_rect(h.window(), toolbar_node).expect("toolbar rect");
    let sum_rect = node_effective_screen_rect(h.window(), summary_node).expect("summary rect");
    assert!(
        (tb_rect.size.height.0 - 33.0).abs() <= 0.5,
        "toolbar height {:.2} != 33±0.5",
        tb_rect.size.height.0
    );
    assert!(
        (sum_rect.size.height.0 - 33.0).abs() <= 0.5,
        "summary height {:.2} != 33±0.5",
        sum_rect.size.height.0
    );
    assert!(
        (tb_rect.origin.x.0 - sum_rect.origin.x.0).abs() <= 1.0
            && (tb_rect.right().0 - sum_rect.right().0).abs() <= 1.0,
        "summary edges {:?} must align with toolbar edges {:?}",
        sum_rect,
        tb_rect
    );

    assert!(
        !subtree_has_icon(h.window(), summary_node, IconName::Article),
        "summary strip must NOT contain Article/Rules icon"
    );
    assert!(
        subtree_has_icon(h.window(), summary_node, IconName::ExternalLink),
        "summary strip must retain ExternalLink button when URL exists"
    );
    let summary_buttons: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && is_descendant_of(h.window(), n.id, summary_node)
        })
        .collect();
    assert!(
        summary_buttons.iter().all(|b| {
            b.a11y_label
                .as_deref()
                .is_none_or(|l| !l.contains("Rules") && !l.contains("规则"))
        }),
        "summary strip must contain zero Rules button, got {:?}",
        summary_buttons
    );

    let widths = [
        1400.0f32, 1200.0, 1024.0, 900.0, 760.0, 640.0, 520.0, 420.0, 320.0,
    ];
    let en_keys = [
        "Lead:", "24h:", "Vol:", "Liq:", "Left:", "OI:", "Sum:", "APY:",
    ];
    let zh_keys = [
        "领先概率：",
        "24h：",
        "总成交：",
        "流动性：",
        "剩余：",
        "持仓：",
        "隐含总和：",
        "年化：",
    ];

    for (locale, keys) in [(Locale::En, en_keys), (Locale::ZhCn, zh_keys)] {
        h.set_language(locale);
        for dpr in [1.0f32, 1.75f32] {
            let mut prev_count = usize::MAX;
            for w in widths {
                h.headless.resize_window(
                    h.win,
                    LogicalSize::new(px(w), px(720.0)),
                    ScaleFactor::new(dpr),
                );
                h.pump_until_idle(25);
                h.assert_rendered_text_integrity();

                let samples = h.headless.inspect_rendered_texts(h.win);
                let mut sum_samples: Vec<RenderedTextSample> = samples
                    .into_iter()
                    .filter(|s| is_descendant_of(h.window(), s.id, summary_node))
                    .collect();

                let mut title_w = 0.0f32;
                for s in &sum_samples {
                    if s.text == title_str {
                        title_w = s.layout_rect.size.width.0;
                    } else {
                        assert_sample_unclipped_untruncated(
                            s,
                            &format!("dec01 summary w={w} dpr={dpr} locale={locale:?}"),
                        );
                    }
                }
                assert!(
                    title_w >= 68.0,
                    "title layout width {title_w:.1} shrunk too narrow at w={w} dpr={dpr} locale={locale:?}"
                );

                let mut visible_indices = Vec::new();
                let mut key_xs = Vec::new();
                for (idx, key) in keys.iter().enumerate() {
                    if let Some(s) = sum_samples.iter().find(|s| s.text == *key) {
                        visible_indices.push(idx);
                        key_xs.push(s.layout_rect.origin.x.0);
                    }
                }
                for (pos, &idx) in visible_indices.iter().enumerate() {
                    assert_eq!(
                        idx, pos,
                        "KPI hiding must strictly follow priority prefix 0..k at w={w} dpr={dpr} locale={locale:?}, got {visible_indices:?}"
                    );
                }
                assert!(
                    visible_indices.len() <= prev_count,
                    "visible KPI count must decrease monotonically as width shrinks ({} > {prev_count}) at w={w}",
                    visible_indices.len()
                );
                prev_count = visible_indices.len();

                for pair in key_xs.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "KPI X order broken at w={w} locale={locale:?}: {key_xs:?}"
                    );
                }
                if (w - 1400.0).abs() < 1.0 {
                    assert_eq!(
                        visible_indices.len(),
                        8,
                        "1400px must display all 8 KPI pairs for {locale:?} dpr={dpr}"
                    );
                    let mut slot_rects = Vec::new();
                    for key in keys {
                        let lbl_s = sum_samples
                            .iter()
                            .find(|s| s.text == key)
                            .expect("kpi label");
                        let slot_id = h.window().parent(lbl_s.id).expect("kpi slot");
                        slot_rects.push(
                            node_effective_screen_rect(h.window(), slot_id).expect("slot rect"),
                        );
                    }
                    for pair in slot_rects.windows(2) {
                        let gap = pair[1].origin.x.0 - pair[0].right().0;
                        assert!(
                            (gap - 12.0).abs() <= 2.0,
                            "expected ~12px gap between summary KPI slots, got {gap:.2}"
                        );
                    }
                }
                sum_samples.clear();
            }
        }
    }

    h.set_language(Locale::En);
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1400.0), px(720.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(25);
    let chg_node = {
        let nodes = h.dom_nodes();
        let lbl = nodes
            .iter()
            .find(|n| {
                n.visible
                    && n.text.as_deref() == Some("24h:")
                    && is_descendant_of(h.window(), n.id, summary_node)
            })
            .expect("24h label");
        let slot_id = h.window().parent(lbl.id).expect("24h slot");
        h.window().children(slot_id)[1]
    };
    let intl_col = node_text_style(h.window(), chg_node)
        .expect("intl style")
        .color;
    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(20);
    let asia_col = node_text_style(h.window(), chg_node)
        .expect("asia style")
        .color;
    assert_ne!(
        intl_col, asia_col,
        "MarketColorScheme::Asia must flip 24h KPI color"
    );

    let hub_wide = MockPredictionHub::new();
    let mut wide_detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec01-wide",
        "Wide Spread Summary Strip Test",
        &[("ws-1", "Outcome A", 0.55, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    wide_detail.markets[0].best_bid = Some(dec(0.35));
    wide_detail.markets[0].best_ask = Some(dec(0.65));
    let (ev_w, _) = seed_full_event(&hub_wide, wide_detail, BASE_NOW_MS, false);
    let mut hw = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev_w)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev_w),
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub_wide,
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(720.0)),
    );
    wait_monitor_ready(&mut hw);
    assert_contains_text(hw.window(), "Last trade");
    hw.assert_rendered_text_integrity();
    hw.resize(360.0, 720.0);
    hw.pump_until_idle(20);
    hw.assert_rendered_text_integrity();
    assert_contains_text(hw.window(), "Lead:");
}

#[test]
fn dec02_chart_options_live_switch_refresh_disabled_tooltips_and_cascade_close() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec02",
        "Chart Options Switch Refresh Event",
        &[
            ("o1", "Outcome One", 0.58, "macro"),
            ("o2", "Outcome Two", 0.44, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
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
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    let nodes_closed = h.dom_nodes().len();

    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);

    let visible_switches: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Switch))
        .collect();
    assert_eq!(
        visible_switches.len(),
        8,
        "all 8 chart option switches must always remain mounted"
    );

    let disabled_cases_en = [
        (
            "Candlesticks",
            "Candlesticks are unavailable for this market or timeframe",
        ),
        (
            "Volume bars",
            "Volume bars are unavailable without OHLC candle volume",
        ),
        (
            "Area fill",
            "Area fill is only available for single-outcome line charts",
        ),
    ];
    for (lbl, expected_tip) in disabled_cases_en {
        let (row, sw) = find_setting_row_and_switch(h.window(), lbl);
        assert!(
            effective_opacity(h.window(), sw.id) <= 0.5,
            "{lbl} must render with disabled opacity <= 0.5"
        );
        let cfg_before = pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .clone();
        h.click(sw.x + sw.width * 0.5, sw.y + sw.height * 0.5);
        h.pump_until_idle(15);
        assert_eq!(
            pm_widget(&h, &h.primary_pane).active_tab_config().unwrap(),
            &cfg_before,
            "clicking disabled {lbl} switch must not mutate config"
        );

        hover_and_wait_tooltip(&mut h, row.x + 16.0, row.y + row.height * 0.5);
        assert_contains_text(h.window(), expected_tip);

        hover_and_wait_tooltip(&mut h, sw.x + sw.width * 0.5, sw.y + sw.height * 0.5);
        assert_contains_text(h.window(), expected_tip);
    }

    let enabled_checks: [(&str, fn(&PredictionMarketTabConfig) -> bool); 4] = [
        ("50% midline", |c| c.show_midline_50),
        ("Bid/Ask spread guides", |c| c.show_bid_ask_guides),
        ("Future-dimming mask", |c| c.show_future_dimming),
        ("Range ruler", |c| c.ruler_active),
    ];
    for (lbl, getter) in enabled_checks {
        let (_, sw_before) = find_setting_row_and_switch(h.window(), lbl);
        let val_before = getter(pm_widget(&h, &h.primary_pane).active_tab_config().unwrap());
        let toggled_before = sw_before.a11y_toggled;
        let thumb = find_switch_thumb(h.window(), sw_before.id);
        let tx_before = h.window().node_motion(thumb).translate.x;

        h.click(
            sw_before.x + sw_before.width * 0.5,
            sw_before.y + sw_before.height * 0.5,
        );
        h.pump_until_idle(60);

        assert!(
            h.window().has_open_popups(),
            "toggling {lbl} must keep Chart Options popover open"
        );
        let val_after = getter(pm_widget(&h, &h.primary_pane).active_tab_config().unwrap());
        assert_ne!(val_after, val_before, "{lbl} config must flip live");
        let (_, sw_after) = find_setting_row_and_switch(h.window(), lbl);
        assert_ne!(
            sw_after.a11y_toggled, toggled_before,
            "{lbl} a11y_toggled must refresh live"
        );
        let tx_after = h.window().node_motion(thumb).translate.x;
        assert!(
            (tx_after - tx_before).abs() > 8.0,
            "{lbl} thumb translate.x must slide >8px live ({tx_before:.1} -> {tx_after:.1})"
        );
    }

    h.click_text("Probability (%)");
    h.pump_until_idle(20);
    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::ListBox, "").is_some(),
        "child Odds Unit select dropdown must open inside popover"
    );

    h.click_node(opt_btn);
    h.pump_until_idle(60);
    assert!(
        !h.window().has_open_popups(),
        "dismissing parent Popover must cascade-close child Select dropdown"
    );
    assert_eq!(
        h.dom_nodes().len(),
        nodes_closed,
        "dismissing Popover with open child Select must leak zero DOM nodes"
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    let opt_btn_zh = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn_zh);
    h.pump_until_idle(20);
    for (lbl, expected_tip) in [
        ("K线", "当前市场或周期暂无 K 线数据"),
        ("成交量柱", "当前数据不含成交量，无法显示成交量柱"),
        ("面积填充", "面积填充仅在单结果折线图下可用"),
    ] {
        let (_, sw) = find_setting_row_and_switch(h.window(), lbl);
        hover_and_wait_tooltip(&mut h, sw.x + sw.width * 0.5, sw.y + sw.height * 0.5);
        assert_contains_text(h.window(), expected_tip);
    }
    h.click_node(opt_btn_zh);
    h.pump_until_idle(60);
    h.set_language(Locale::En);
    h.pump_until_idle(20);

    let mut checkboxes: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::CheckBox)
                && effective_opacity(h.window(), n.id) > 0.5
        })
        .map(|n| h.visual_rect_of(n.id))
        .collect();
    checkboxes.sort_by(|a, b| a.origin.y.0.total_cmp(&b.origin.y.0));
    assert!(checkboxes.len() >= 2);
    h.click(
        checkboxes[1].origin.x.0 + checkboxes[1].size.width.0 * 0.5,
        checkboxes[1].origin.y.0 + checkboxes[1].size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).series().visible_legs().len(),
        1
    );

    let opt_btn_single = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn_single);
    h.pump_until_idle(20);
    let (_, area_sw) = find_setting_row_and_switch(h.window(), "Area fill");
    assert!(
        effective_opacity(h.window(), area_sw.id) > 0.9,
        "unpinning down to 1 series must re-enable Area fill"
    );
    let area_before = pm_widget(&h, &h.primary_pane)
        .active_tab_config()
        .unwrap()
        .show_area;
    h.click(
        area_sw.x + area_sw.width * 0.5,
        area_sw.y + area_sw.height * 0.5,
    );
    h.pump_until_idle(60);
    assert_ne!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .unwrap()
            .show_area,
        area_before
    );
    h.click_node(opt_btn_single);
    h.pump_until_idle(60);

    let hub_k = MockPredictionHub::new();
    hub_k.set_venue_loaded(VenueId::Kalshi, true);
    let kalshi_detail = make_kalshi_ohlcv_event("ev-dec02-kalshi", BASE_NOW_MS);
    let (ev_k, _) = seed_full_event(&hub_k, kalshi_detail, BASE_NOW_MS, true);
    let mut hk = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev_k)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev_k),
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub_k,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut hk);
    let k_opt = pm_widget(&hk, &hk.primary_pane).chart_options_button();
    hk.click_node(k_opt);
    hk.pump_until_idle(20);
    let k_cases: [(&str, fn(&PredictionMarketTabConfig) -> bool); 3] = [
        ("Candlesticks", |c| c.show_candles),
        ("Volume bars", |c| c.show_volume),
        ("Area fill", |c| c.show_area),
    ];
    for (lbl, getter) in k_cases {
        let (_, sw) = find_setting_row_and_switch(hk.window(), lbl);
        assert!(
            effective_opacity(hk.window(), sw.id) > 0.9,
            "Kalshi OHLCV single-series must enable {lbl}"
        );
        let before = getter(
            pm_widget(&hk, &hk.primary_pane)
                .active_tab_config()
                .unwrap(),
        );
        hk.click(sw.x + sw.width * 0.5, sw.y + sw.height * 0.5);
        hk.pump_until_idle(60);
        let after = getter(
            pm_widget(&hk, &hk.primary_pane)
                .active_tab_config()
                .unwrap(),
        );
        assert_ne!(after, before, "Kalshi {lbl} switch must toggle live");
    }
}

#[test]
fn dec03_chart_options_popover_340px_and_odds_unit_zero_truncation() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec03",
        "Popover Width & Odds Unit Event",
        &[("u1", "Alpha", 0.55, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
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
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);

    let locales = [
        (
            Locale::En,
            "Chart options",
            [
                "Probability (%)",
                "Price (¢)",
                "Decimal Odds (x)",
                "American Odds (US)",
            ],
        ),
        (
            Locale::ZhCn,
            "图表选项",
            ["概率 (%)", "价格 (¢)", "小数赔率 (x)", "美式赔率 (US)"],
        ),
    ];

    for (locale, dialog_lbl, unit_labels) in locales {
        h.set_language(locale);
        for dpr in [1.0f32, 1.75f32] {
            h.headless.resize_window(
                h.win,
                LogicalSize::new(px(1200.0), px(720.0)),
                ScaleFactor::new(dpr),
            );
            h.pump_until_idle(20);

            let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
            h.click_node(opt_btn);
            h.pump_until_idle(20);

            let popover = find_node_by_a11y(h.window(), accesskit::Role::Dialog, dialog_lbl)
                .expect("chart options popover dialog");
            let pop_r = node_effective_screen_rect(h.window(), popover.id).expect("popover rect");
            assert!(
                (pop_r.size.width.0 - 340.0).abs() <= 1.0,
                "popover width {:.2} != 340±1px for {locale:?} dpr={dpr}",
                pop_r.size.width.0
            );

            let selects: Vec<_> = h
                .dom_nodes()
                .into_iter()
                .filter(|n| {
                    n.visible
                        && n.a11y_role == Some(accesskit::Role::ComboBox)
                        && is_descendant_of(h.window(), n.id, popover.id)
                })
                .collect();
            assert!(selects.len() >= 3);
            for sel in &selects {
                let sr = node_effective_screen_rect(h.window(), sel.id).expect("select rect");
                assert!(
                    (sr.size.width.0 - 172.0).abs() <= 1.0,
                    "popover select width {:.2} != 172±1px for {locale:?} dpr={dpr}",
                    sr.size.width.0
                );
            }

            let mut current_lbl = unit_labels[0];
            for &next_lbl in &unit_labels {
                h.click_text(current_lbl);
                h.pump_until_idle(20);
                let lb = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "")
                    .expect("odds unit listbox");
                let lb_r = node_effective_screen_rect(h.window(), lb.id).expect("listbox rect");
                assert!(
                    lb_r.size.width.0 >= 195.5,
                    "odds unit popup width {:.2} < 195.5px for {locale:?} dpr={dpr}",
                    lb_r.size.width.0
                );

                let samples = h.headless.inspect_rendered_texts(h.win);
                for &opt_lbl in &unit_labels {
                    let s = samples
                        .iter()
                        .find(|s| s.text == opt_lbl && is_descendant_of(h.window(), s.id, lb.id))
                        .unwrap_or_else(|| {
                            panic!("missing dropdown option {opt_lbl:?} in listbox for {locale:?}")
                        });
                    assert_sample_unclipped_untruncated(
                        s,
                        &format!("dec03 dropdown {opt_lbl} {locale:?} dpr={dpr}"),
                    );
                }

                let opt_node = h
                    .dom_nodes()
                    .into_iter()
                    .find(|n| {
                        n.visible
                            && n.text.as_deref() == Some(next_lbl)
                            && is_descendant_of(h.window(), n.id, lb.id)
                    })
                    .expect("option node in listbox");
                h.click(
                    opt_node.x + opt_node.width * 0.5,
                    opt_node.y + opt_node.height * 0.5,
                );
                h.pump_until_idle(20);
                current_lbl = next_lbl;

                let after_samples = h.headless.inspect_rendered_texts(h.win);
                let trig_s = after_samples
                    .iter()
                    .find(|s| {
                        s.text == current_lbl && is_descendant_of(h.window(), s.id, popover.id)
                    })
                    .unwrap_or_else(|| {
                        panic!("missing trigger label {current_lbl:?} for {locale:?}")
                    });
                assert_sample_unclipped_untruncated(
                    trig_s,
                    &format!("dec03 trigger {current_lbl} {locale:?} dpr={dpr}"),
                );
            }

            if current_lbl != unit_labels[0] {
                h.click_text(current_lbl);
                h.pump_until_idle(20);
                let lb = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "")
                    .expect("odds unit listbox reset");
                let opt0 = h
                    .dom_nodes()
                    .into_iter()
                    .find(|n| {
                        n.visible
                            && n.text.as_deref() == Some(unit_labels[0])
                            && is_descendant_of(h.window(), n.id, lb.id)
                    })
                    .expect("option 0");
                h.click(opt0.x + opt0.width * 0.5, opt0.y + opt0.height * 0.5);
                h.pump_until_idle(20);
            }

            h.click_node(opt_btn);
            h.pump_until_idle(60);
        }
    }
}

#[test]
fn dec04_subpanel_fill_icons_effective_dock_toggle_and_tint_only_button() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec04",
        "Subpanel Fill Icons & TintOnly Dock Toggle Event",
        &[
            ("f1", "Alpha", 0.56, "macro"),
            ("f2", "Beta", 0.44, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Right,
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

    let toolbar_node = pm_widget(&h, &h.primary_pane).toolbar_node();
    assert!(
        !subtree_has_icon(
            h.window(),
            toolbar_node,
            IconName::SquareSplitHorizontalFill
        ) && !subtree_has_icon(h.window(), toolbar_node, IconName::SquareSplitVerticalFill),
        "toolbar must NOT contain a separate dock button"
    );

    let collapse_btn = find_node_by_a11y(h.window(), accesskit::Role::Button, "Collapse sub-panel")
        .expect("collapse sub-panel button");
    assert!(
        subtree_has_icon(h.window(), collapse_btn.id, IconName::SquareHalfFill),
        "Right dock must render SquareHalfFill on toolbar collapse button"
    );

    let (hdr_node, dock_toggle_node) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        (sub.primary_tab_header(), sub.dock_toggle_node())
    };
    let hdr_r = node_effective_screen_rect(h.window(), hdr_node).expect("primary header rect");
    assert!(
        (hdr_r.size.height.0 - 33.0).abs() <= 0.5,
        "primary subpanel header height {:.2} != 33±0.5px",
        hdr_r.size.height.0
    );
    let radio_in_hdr = h.dom_nodes().into_iter().any(|n| {
        n.visible
            && n.a11y_role == Some(accesskit::Role::RadioButton)
            && is_descendant_of(h.window(), n.id, hdr_node)
    });
    assert!(
        !radio_in_hdr,
        "primary tab header must NOT contain SegmentedControl RadioButtons"
    );
    let btn_r = node_effective_screen_rect(h.window(), dock_toggle_node).expect("dock button rect");
    assert!(
        (btn_r.size.height.0 - 24.0).abs() <= 1.0,
        "dock TintOnly button height {:.2} != 24±1px",
        btn_r.size.height.0
    );
    assert!(
        btn_r.right().0 >= hdr_r.right().0 - 10.0,
        "dock TintOnly button must be rightmost in primary tab bar"
    );
    assert!(subtree_has_icon(
        h.window(),
        dock_toggle_node,
        IconName::SquareSplitVerticalFill
    ));
    assert!(!subtree_has_icon(
        h.window(),
        dock_toggle_node,
        IconName::SquareSplitHorizontalFill
    ));

    let btn_to_bottom = find_node_by_a11y(
        h.window(),
        accesskit::Role::Button,
        "Switch to top-bottom split",
    )
    .expect("switch to top-bottom split button");
    assert_eq!(btn_to_bottom.id, dock_toggle_node);
    hover_and_wait_tooltip(
        &mut h,
        btn_to_bottom.x + btn_to_bottom.width * 0.5,
        btn_to_bottom.y + btn_to_bottom.height * 0.5,
    );
    assert_contains_text(h.window(), "Switch to top-bottom split");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    let zh_to_bottom = find_node_by_a11y(h.window(), accesskit::Role::Button, "切换为上下分栏")
        .expect("zh switch to bottom button");
    hover_and_wait_tooltip(
        &mut h,
        zh_to_bottom.x + zh_to_bottom.width * 0.5,
        zh_to_bottom.y + zh_to_bottom.height * 0.5,
    );
    assert_contains_text(h.window(), "切换为上下分栏");
    h.set_language(Locale::En);
    h.pump_until_idle(20);

    h.click_a11y(accesskit::Role::Button, "Switch to top-bottom split");
    h.pump_until_idle(25);
    let (chart_r, insp_r) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        (h.rect_of(sub.chart_slot()), h.rect_of(sub.inspector_slot()))
    };
    assert!(
        insp_r.origin.y.0 >= chart_r.bottom().0 - 1.0,
        "Top-bottom split must position subpanel below main chart"
    );
    assert!(subtree_has_icon(
        h.window(),
        dock_toggle_node,
        IconName::SquareSplitHorizontalFill
    ));
    let btn_to_right = find_node_by_a11y(
        h.window(),
        accesskit::Role::Button,
        "Switch to side-by-side split",
    )
    .expect("switch to side-by-side split button");
    hover_and_wait_tooltip(
        &mut h,
        btn_to_right.x + btn_to_right.width * 0.5,
        btn_to_right.y + btn_to_right.height * 0.5,
    );
    assert_contains_text(h.window(), "Switch to side-by-side split");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    let zh_to_right = find_node_by_a11y(h.window(), accesskit::Role::Button, "切换为左右分栏")
        .expect("zh switch to right button");
    hover_and_wait_tooltip(
        &mut h,
        zh_to_right.x + zh_to_right.width * 0.5,
        zh_to_right.y + zh_to_right.height * 0.5,
    );
    assert_contains_text(h.window(), "切换为左右分栏");
    h.set_language(Locale::En);
    h.pump_until_idle(20);

    let collapse_btn_b =
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Collapse sub-panel")
            .expect("collapse button after bottom switch");
    assert!(
        subtree_has_icon(
            h.window(),
            collapse_btn_b.id,
            IconName::SquareHalfBottomFill
        ),
        "Bottom dock must switch toolbar collapse icon to SquareHalfBottomFill"
    );

    h.click_a11y(accesskit::Role::Button, "Switch to side-by-side split");
    h.pump_until_idle(25);
    assert!(subtree_has_icon(
        h.window(),
        collapse_btn_b.id,
        IconName::SquareHalfFill
    ));
    assert!(subtree_has_icon(
        h.window(),
        dock_toggle_node,
        IconName::SquareSplitVerticalFill
    ));

    h.resize(700.0, 700.0);
    h.pump_until_idle(25);
    assert!(
        node_effective_screen_rect(h.window(), dock_toggle_node)
            .is_none_or(|r| r.size.width.0 < 1.0 || r.size.height.0 < 1.0),
        "dock TintOnly button must hide below 840px"
    );
    let (chart_r_m, insp_r_m) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        (h.rect_of(sub.chart_slot()), h.rect_of(sub.inspector_slot()))
    };
    assert!(
        insp_r_m.origin.y.0 >= chart_r_m.bottom().0 - 1.0,
        "<840px must force effective Bottom dock"
    );
    assert!(
        subtree_has_icon(
            h.window(),
            collapse_btn_b.id,
            IconName::SquareHalfBottomFill
        ),
        "<840px forced bottom dock must swap toolbar collapse icon to SquareHalfBottomFill"
    );

    h.resize(1200.0, 700.0);
    h.pump_until_idle(25);
    assert!(subtree_has_icon(
        h.window(),
        collapse_btn_b.id,
        IconName::SquareHalfFill
    ));
    let btn_r2 =
        node_effective_screen_rect(h.window(), dock_toggle_node).expect("dock button restored");
    assert!(btn_r2.size.width.0 >= 20.0);
}

#[test]
fn dec05_06_two_level_subpanel_outcomes_click_pin_stop_propagation_and_no_drilldown() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec05-twolevel",
        "Two-Level Subpanel Architecture Event",
        &[
            ("m1", "Alpha Candidate", 0.35, "east"),
            ("m2", "Beta Candidate", 0.27, "east"),
            ("m3", "Gamma Candidate", 0.18, "west"),
            ("m4", "Delta Candidate", 0.12, "west"),
            ("m5", "Epsilon Candidate", 0.08, "west"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Bottom,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);

    let hdr_node = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .expect("subpanel")
        .primary_tab_header();
    let primary_tabs: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Tab)
                && is_descendant_of(h.window(), n.id, hdr_node)
        })
        .collect();
    assert_eq!(
        primary_tabs.len(),
        2,
        "level-1 primary tab bar must have strictly 2 tabs (Outcomes | Rules), got {:?}",
        primary_tabs
    );
    assert_eq!(primary_tabs[0].a11y_label.as_deref(), Some("Outcomes"));
    assert_eq!(primary_tabs[1].a11y_label.as_deref(), Some("Rules"));

    let toolbar_node = pm_widget(&h, &h.primary_pane).toolbar_node();
    assert!(
        !subtree_has_icon(h.window(), toolbar_node, IconName::ArrowLeft),
        "toolbar must have zero ArrowLeft drilldown button"
    );
    assert!(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Inspect").is_none(),
        "outcomes rows must have zero Inspect drilldown button"
    );

    let mut checkboxes: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::CheckBox)
                && effective_opacity(h.window(), n.id) > 0.5
        })
        .map(|n| h.visual_rect_of(n.id))
        .collect();
    checkboxes.sort_by(|a, b| a.origin.y.0.total_cmp(&b.origin.y.0));
    assert!(checkboxes.len() >= 5);
    h.click(
        checkboxes[4].origin.x.0 + checkboxes[4].size.width.0 * 0.5,
        checkboxes[4].origin.y.0 + checkboxes[4].size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).series().visible_legs().len(),
        5,
        "Pin checkbox click must toggle pin"
    );
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_ref())
            .is_none(),
        "Pin click must stop_propagation and NOT open Detail panel"
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden
    );

    let (_, row0) = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("row 0");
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
    h.pump_until_idle(20);

    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_deref()),
        Some("m1")
    );
    let detail_root = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.active_detail())
        .expect("active detail")
        .root();
    let detail_children = h.window().children(detail_root);
    let det_hdr_r =
        node_effective_screen_rect(h.window(), detail_children[0]).expect("detail header rect");
    let det_tab_r =
        node_effective_screen_rect(h.window(), detail_children[1]).expect("detail tab bar rect");
    assert!((det_hdr_r.size.height.0 - 33.0).abs() <= 0.5);
    assert!((det_tab_r.size.height.0 - 33.0).abs() <= 0.5);

    let detail_tabs: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Tab)
                && is_descendant_of(h.window(), n.id, detail_children[1])
        })
        .collect();
    assert_eq!(detail_tabs.len(), 4);
    assert_eq!(detail_tabs[0].a11y_label.as_deref(), Some("Binary"));
    assert_eq!(detail_tabs[1].a11y_label.as_deref(), Some("Order Book"));
    assert_eq!(detail_tabs[2].a11y_label.as_deref(), Some("Depth"));
    assert_eq!(detail_tabs[3].a11y_label.as_deref(), Some("Trades"));

    let leg_slot = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.active_detail())
        .expect("detail")
        .leg_control_slot();
    assert!(
        node_effective_screen_rect(h.window(), leg_slot)
            .is_none_or(|r| r.size.width.0 < 1.0 || r.size.height.0 < 1.0),
        "leg switcher must be hidden on Binary tab"
    );

    for tab_lbl in ["Order Book", "Depth", "Trades"] {
        h.click_text(tab_lbl);
        h.pump_until_idle(20);
        let lr = node_effective_screen_rect(h.window(), leg_slot)
            .unwrap_or_else(|| panic!("leg switcher must be visible on {tab_lbl}"));
        assert!(
            lr.size.width.0 > 20.0 && lr.right().0 >= det_tab_r.right().0 - 10.0,
            "leg switcher must be right-aligned on {tab_lbl}, got {lr:?} inside {det_tab_r:?}"
        );
    }

    click_outcome_row_by_label(&mut h, "Beta Candidate");
    h.pump_until_idle(20);
    let cfg_after_row2 = pm_widget(&h, &h.primary_pane).active_tab_config().unwrap();
    assert_eq!(cfg_after_row2.detail_market_id.as_deref(), Some("m2"));
    assert_eq!(
        cfg_after_row2.detail_tab,
        DetailTab::Trades,
        "switching outcome row must preserve active secondary detail tab"
    );

    h.click_text("Rules");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden
    );
    h.click_text("Outcomes");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_deref()),
        Some("m2")
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.detail_tab),
        Some(DetailTab::Trades)
    );

    h.click_a11y(accesskit::Role::Button, "Close detail panel");
    h.pump_until(Duration::from_secs(2), |_| {
        hub.active_book_streams() == 0 && hub.active_trades_streams() == 0
    });
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_ref())
            .is_none()
    );
    assert_eq!(hub.active_book_streams(), 0);
    assert_eq!(hub.active_trades_streams(), 0);

    h.resize(420.0, 640.0);
    h.pump_until_idle(25);
    let narrow_tabs: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Tab)
                && matches!(
                    n.a11y_label.as_deref(),
                    Some("Trend" | "Outcomes" | "Rules")
                )
        })
        .collect();
    assert_eq!(
        narrow_tabs.len(),
        3,
        "narrow <520px tab bar must have strictly 3 tabs (Trend | Outcomes | Rules)"
    );
}

#[test]
fn dec05_adaptive_three_tier_dock_modal_fallback_and_auto_promote() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec05-tiers",
        "Three-Tier Adaptive Detail Host Event",
        &[
            ("t1", "Tier Alpha", 0.55, "macro"),
            ("t2", "Tier Beta", 0.45, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Right,
                split_ratio: 0.45,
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

    click_outcome_row_by_label(&mut h, "Tier Alpha");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h.pump_until_idle(20);

    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    let inline_slot = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .expect("subpanel")
        .detail_inline_slot();
    let det_r1 = node_effective_screen_rect(h.window(), inline_slot).expect("tier 1 detail rect");
    assert!(
        det_r1.size.width.0 >= 279.0 && det_r1.size.width.0 <= 481.0,
        "Tier 1 DockRight width {:.1} out of [280, 480]",
        det_r1.size.width.0
    );

    h.click_text("Order Book");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
    });
    h.pump_until_idle(20);

    h.resize(1000.0, 700.0);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom
    );
    let det_r2 = node_effective_screen_rect(h.window(), inline_slot).expect("tier 2 detail rect");
    assert!(
        det_r2.size.height.0 >= 199.0 && det_r2.size.height.0 <= 321.0,
        "Tier 2 DockBottom height {:.1} out of [200, 320]",
        det_r2.size.height.0
    );

    h.resize(1000.0, 460.0);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden,
        "shrinking into Tier 3 must auto-hide inline Detail"
    );
    assert!(
        !h.window().has_open_modal(),
        "shrinking into Tier 3 must NOT spontaneously open Modal"
    );

    click_outcome_row_by_label(&mut h, "Tier Alpha");
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Modal
    );
    assert!(h.window().has_open_modal());

    let modal_panel = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.detail_modal_panel())
        .expect("detail modal panel");
    let modal_dump = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == modal_panel)
        .expect("modal dump");
    assert!(modal_dump.a11y_modal);
    let modal_r = node_effective_screen_rect(h.window(), modal_panel).expect("modal rect");
    assert!(
        modal_r.size.width.0 >= 559.0 && modal_r.size.width.0 <= 641.0,
        "ModalShell width {:.1} out of [560, 640]",
        modal_r.size.width.0
    );
    let active_det = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.active_detail())
        .expect("modal detail");
    assert!(
        active_det.close_button_node().is_none(),
        "Modal Detail body must NOT render a duplicate inline header"
    );
    let det_body_r =
        node_effective_screen_rect(h.window(), active_det.root()).expect("modal detail body rect");
    assert!(
        det_body_r.size.height.0 >= 259.0,
        "Modal Detail body must have concrete non-collapsed height >= 260px, got {:.1}",
        det_body_r.size.height.0
    );
    h.assert_rendered_text_integrity();

    h.click_text("Trades");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.detail_tab),
        Some(DetailTab::Trades)
    );

    h.resize(1200.0, 700.0);
    h.pump_until_idle(25);
    assert!(
        !h.window().has_open_modal(),
        "expanding back to Tier 1 must auto-dismiss Modal"
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight,
        "expanding back to Tier 1 must auto-promote Modal into inline DockRight"
    );
    let promoted_cfg = pm_widget(&h, &h.primary_pane).active_tab_config().unwrap();
    assert_eq!(promoted_cfg.detail_market_id.as_deref(), Some("t1"));
    assert_eq!(promoted_cfg.detail_tab, DetailTab::Trades);
    h.assert_rendered_text_integrity();
}

#[test]
fn dec05_binary_single_market_auto_open_and_close_persistence() {
    let hub = MockPredictionHub::new();
    let bin1 = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-bin-1",
        "Binary Single Market Event One",
        &[("bin-1", "Will It Happen?", 0.62, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let bin2 = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-bin-2",
        "Binary Single Market Event Two",
        &[("bin-2", "Second Binary Market?", 0.41, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev1, legs1) = seed_full_event(&hub, bin1, BASE_NOW_MS, false);
    let (ev2, _) = seed_full_event(&hub, bin2, BASE_NOW_MS, false);
    let mut card2 = make_scanner_cards(1, BASE_NOW_MS).remove(0);
    card2.event = ev2.clone();
    card2.title = SmolStr::new_static("Binary Single Market Event Two");
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: vec![card2],
            categories: Vec::new(),
            next_cursor: None,
        },
    );

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev1)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev1.clone()),
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_deref()),
        Some("bin-1"),
        "single-market binary event must auto-open Detail in Tier 1/2"
    );
    assert_ne!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden
    );

    h.click_a11y(accesskit::Role::Button, "Close detail panel");
    h.pump_until_idle(20);
    {
        let cfg = pm_widget(&h, &h.primary_pane).active_tab_config().unwrap();
        assert!(cfg.detail_market_id.is_none());
        assert!(cfg.detail_dismissed_by_user);
    }

    h.resize(1000.0, 700.0);
    h.pump_until_idle(20);
    h.resize(1200.0, 700.0);
    h.pump_until_idle(20);
    h.click_text("Rules");
    h.pump_until_idle(20);
    h.click_text("Outcomes");
    h.pump_until_idle(20);
    hub.push_series_live(vec![PredictionSeries {
        leg: legs1[0].clone(),
        points: vec![PredictionPricePoint {
            timestamp: ts(BASE_NOW_MS + 60_000),
            probability: dec(0.64),
        }],
        candles: Vec::new(),
    }]);
    h.pump_frames(6, 16.6);
    {
        let cfg = pm_widget(&h, &h.primary_pane).active_tab_config().unwrap();
        assert!(
            cfg.detail_market_id.is_none() && cfg.detail_dismissed_by_user,
            "user dismissal must persist across resizes, tab toggles, and live ticks"
        );
    }

    let sc_btn = pm_widget(&h, &h.primary_pane).monitor_scanner_button();
    h.click_node(sc_btn);
    wait_scanner_ready(&mut h, 1);
    let row = pm_widget(&h, &h.primary_pane)
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("scanner row");
    h.click_node(row);
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some_and(|d| d.event == ev2)
            && pm_widget(harness, &harness.primary_pane)
                .viewport()
                .has_data
    });
    h.pump_until_idle(25);
    {
        let cfg = pm_widget(&h, &h.primary_pane).active_tab_config().unwrap();
        assert!(!cfg.detail_dismissed_by_user);
        assert_eq!(cfg.detail_market_id.as_deref(), Some("bin-2"));
    }

    let mut h_t3 = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev1)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev1),
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(420.0), px(340.0)),
    );
    wait_monitor_ready(&mut h_t3);
    h_t3.click_text("Outcomes");
    h_t3.pump_until_idle(25);
    assert!(
        !h_t3.window().has_open_modal(),
        "direct mount in Tier 3 must NEVER auto-open Detail Modal"
    );
    assert_eq!(
        pm_widget(&h_t3, &h_t3.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden
    );
}

#[test]
fn dec05_concurrent_dual_chart_isolation_and_toolbar_sync() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec05-dual",
        "Concurrent Dual Chart Isolation Event",
        &[
            ("m1", "Alpha", 0.42, "macro"),
            ("m2", "Beta", 0.28, "macro"),
            ("m3", "Gamma", 0.18, "macro"),
            ("m4", "Delta", 0.12, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, legs) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Bottom,
                detail_market_id: Some(SmolStr::new_static("m1")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
            && hub.active_series_streams() >= 1
    });
    h.pump_until_idle(25);

    let (main_plot_r, detail_plot_r) = {
        let w = pm_widget(&h, &h.primary_pane);
        (
            h.rect_of(w.chart_surface().expect("main chart").plot_host()),
            h.rect_of(w.detail_chart_surface().expect("detail chart").plot_host()),
        )
    };

    let det_hu0 = pm_widget(&h, &h.primary_pane).detail_hover_updates();
    h.hover(
        main_plot_r.origin.x.0 + main_plot_r.size.width.0 * 0.5,
        main_plot_r.origin.y.0 + main_plot_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_some()
    );
    assert!(
        pm_widget(&h, &h.primary_pane)
            .detail_chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_none()
    );
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_hover_updates() - det_hu0,
        0
    );

    let main_hu0 = pm_widget(&h, &h.primary_pane).hover_updates();
    h.hover(
        detail_plot_r.origin.x.0 + detail_plot_r.size.width.0 * 0.5,
        detail_plot_r.origin.y.0 + detail_plot_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .detail_chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_some()
    );
    assert!(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_none()
    );
    assert_eq!(pm_widget(&h, &h.primary_pane).hover_updates() - main_hu0, 0);

    let main_span0 = pm_widget(&h, &h.primary_pane).viewport().span_ms();
    let det_span0 = pm_widget(&h, &h.primary_pane).detail_viewport().span_ms();
    h.wheel_px(
        main_plot_r.origin.x.0 + main_plot_r.size.width.0 * 0.5,
        main_plot_r.origin.y.0 + main_plot_r.size.height.0 * 0.5,
        0.0,
        -280.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(20);
    let main_span_zoomed = pm_widget(&h, &h.primary_pane).viewport().span_ms();
    assert!(main_span_zoomed < main_span0);
    assert!(
        (pm_widget(&h, &h.primary_pane).detail_viewport().span_ms() - det_span0).abs() < 1.0,
        "zooming Main chart must NOT alter Detail chart viewport"
    );

    h.wheel_px(
        detail_plot_r.origin.x.0 + detail_plot_r.size.width.0 * 0.5,
        detail_plot_r.origin.y.0 + detail_plot_r.size.height.0 * 0.5,
        0.0,
        -240.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(20);
    assert!(pm_widget(&h, &h.primary_pane).detail_viewport().span_ms() < det_span0);
    assert!(
        (pm_widget(&h, &h.primary_pane).viewport().span_ms() - main_span_zoomed).abs() < 1.0,
        "zooming Detail chart must NOT alter Main chart viewport"
    );

    let main_chips = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("main")
        .legend_chip_nodes();
    let det_chips = pm_widget(&h, &h.primary_pane)
        .detail_chart_surface()
        .expect("detail")
        .legend_chip_nodes();
    assert_eq!(det_chips.len(), 2);
    h.click_node(det_chips[0]);
    h.pump_until_idle(20);
    assert!(effective_opacity(h.window(), det_chips[0]) < 0.6);
    assert!(
        effective_opacity(h.window(), main_chips[0]) > 0.9,
        "toggling Detail legend must NOT dim Main legend"
    );
    h.click_node(det_chips[0]);
    h.pump_until_idle(20);

    h.click_text("1H");
    h.pump_until(Duration::from_secs(3), |harness| {
        let w = pm_widget(harness, &harness.primary_pane);
        w.viewport().span_ms() <= 3_600_000.0 && w.detail_viewport().span_ms() <= 3_600_000.0
    });
    h.pump_until_idle(20);
    h.click_text("ALL");
    h.pump_until_idle(20);

    let main_base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    let det_base0 = pm_widget(&h, &h.primary_pane).detail_base_chart_builds();
    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    h.click_text("Auto");
    h.pump_until_idle(20);
    h.click_text("Logit");
    h.pump_until_idle(20);
    h.click_text("Probability (%)");
    h.pump_until_idle(20);
    h.click_text("Price (¢)");
    h.pump_until_idle(20);
    click_switch_by_label(&mut h, "50% midline");
    h.click_node(opt_btn);
    h.pump_until_idle(20);

    assert!(pm_widget(&h, &h.primary_pane).base_chart_builds() > main_base0);
    assert!(pm_widget(&h, &h.primary_pane).detail_base_chart_builds() > det_base0);
    let main_chip_val = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == main_chips[0])
        .and_then(|n| n.a11y_value)
        .unwrap_or_default();
    let det_chip_val = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == det_chips[0])
        .and_then(|n| n.a11y_value)
        .unwrap_or_default();
    assert!(
        main_chip_val.contains('¢') && det_chip_val.contains('¢'),
        "OddsUnit must sync to BOTH Main ({main_chip_val}) and Detail ({det_chip_val})"
    );

    let main_leg = legs[2].clone();
    let det_no_leg = legs[1].clone();
    let len_main_before = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&main_leg, PredictionRange::All)
        .map_or(0, |b| b.len());
    let len_det_before = pm_widget(&h, &h.primary_pane)
        .series()
        .get(&det_no_leg, PredictionRange::All)
        .map_or(0, |b| b.len());
    hub.push_series_live(vec![
        PredictionSeries {
            leg: main_leg.clone(),
            points: vec![PredictionPricePoint {
                timestamp: ts(BASE_NOW_MS + 60_000),
                probability: dec(0.31),
            }],
            candles: Vec::new(),
        },
        PredictionSeries {
            leg: det_no_leg.clone(),
            points: vec![PredictionPricePoint {
                timestamp: ts(BASE_NOW_MS + 60_000),
                probability: dec(0.57),
            }],
            candles: Vec::new(),
        },
    ]);
    h.pump_until(Duration::from_secs(3), |harness| {
        let s = pm_widget(harness, &harness.primary_pane).series();
        s.get(&main_leg, PredictionRange::All)
            .is_some_and(|b| b.len() > len_main_before)
            && s.get(&det_no_leg, PredictionRange::All)
                .is_some_and(|b| b.len() > len_det_before)
    });
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
}

#[test]
fn dec07_pm_hides_tab_inline_coins_and_context_menu_pick() {
    let hub = MockPredictionHub::new();
    let detail_a = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec07-a",
        "Tab Pick Hidden Alpha",
        &[("a1", "Alpha Yes", 0.52, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let detail_b = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec07-b",
        "Tab Pick Hidden Beta",
        &[("b1", "Beta Yes", 0.48, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev_a, _) = seed_full_event(&hub, detail_a, BASE_NOW_MS, false);
    let (ev_b, _) = seed_full_event(&hub, detail_b, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(event_selection(&ev_a)),
                pinned: false,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(ev_a),
                    ..PredictionMarketTabConfig::default()
                },
            },
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(event_selection(&ev_b)),
                pinned: false,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(ev_b),
                    ..PredictionMarketTabConfig::default()
                },
            },
        ],
        0,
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

    let strip_root = pm_widget(&h, &h.primary_pane).tab_strip().root();
    assert!(!subtree_has_icon(h.window(), strip_root, IconName::Coins));
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "Select instrument").is_none());

    let active_tab = find_node_by_a11y(h.window(), accesskit::Role::Tab, "Tab Pick Hidden Alpha")
        .expect("tab a");
    right_click_point(
        &mut h,
        active_tab.x + active_tab.width * 0.5,
        active_tab.y + active_tab.height * 0.5,
    );
    assert!(h.window().has_open_popups());
    assert_not_contains_text(h.window(), "Select instrument");
    assert_contains_text(h.window(), "Close");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let inactive_tab =
        find_node_by_a11y(h.window(), accesskit::Role::Tab, "ev-dec07-b").expect("tab b");
    right_click_point(
        &mut h,
        inactive_tab.x + inactive_tab.width * 0.5,
        inactive_tab.y + inactive_tab.height * 0.5,
    );
    assert!(h.window().has_open_popups());
    assert_not_contains_text(h.window(), "Select instrument");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    assert!(find_node_by_a11y(h.window(), accesskit::Role::Button, "选择标的").is_none());
    right_click_point(
        &mut h,
        active_tab.x + active_tab.width * 0.5,
        active_tab.y + active_tab.height * 0.5,
    );
    assert_not_contains_text(h.window(), "选择标的");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let single_pinned_cfg = InstrumentTabsConfig::from_tabs(
        vec![InstrumentTabEntry {
            id: TabId::generate(),
            selection: None,
            pinned: true,
            config: PredictionMarketTabConfig::default(),
        }],
        0,
    );
    let mut hs = mount_single_pane(
        single_pinned_cfg,
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1024.0), px(640.0)),
    );
    hs.pump_until_idle(25);
    let solo_tab =
        find_node_by_a11y(hs.window(), accesskit::Role::Tab, "Market Overview").expect("tab");
    right_click_point(
        &mut hs,
        solo_tab.x + solo_tab.width * 0.5,
        solo_tab.y + solo_tab.height * 0.5,
    );
    assert!(
        !hs.window().has_open_popups(),
        "single pinned non-closable empty tab must not open an empty context menu"
    );
}

#[test]
fn dec08_scanner_venue_select_and_overflow_brand_logos() {
    let hub = MockPredictionHub::new();
    seed_scanner_100(&hub, BASE_NOW_MS);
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

    let brand_icons = [
        IconName::BrandPolymarket,
        IconName::BrandKalshi,
        IconName::BrandHyperliquid,
    ];
    let find_venue_trigger = |win: &ui::app::Window, label: &str| {
        ui::headless::dump_dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::ComboBox)
                    && ui::headless::dump_dom_nodes(win).iter().any(|c| {
                        c.visible
                            && c.text.as_deref() == Some(label)
                            && is_descendant_of(win, c.id, n.id)
                    })
            })
            .unwrap_or_else(|| panic!("no visible venue combobox showing {label:?}"))
    };

    let trig_all = find_venue_trigger(h.window(), "All Venues");
    for icon in brand_icons {
        assert!(
            !subtree_has_icon(h.window(), trig_all.id, icon),
            "All Venues trigger must NOT display brand icon {icon:?}"
        );
    }

    let venue_cases = [
        ("Polymarket", IconName::BrandPolymarket),
        ("Kalshi", IconName::BrandKalshi),
        ("Hyperliquid", IconName::BrandHyperliquid),
    ];
    let mut cur_lbl = "All Venues";
    for (name, expected_icon) in venue_cases {
        let trig = find_venue_trigger(h.window(), cur_lbl);
        h.click(trig.x + trig.width * 0.5, trig.y + trig.height * 0.5);
        h.pump_until_idle(20);
        let lb = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "")
            .expect("venue dropdown listbox");
        for (_, b_icon) in venue_cases {
            assert!(
                subtree_has_icon(h.window(), lb.id, b_icon),
                "venue dropdown must display {b_icon:?}"
            );
        }
        let all_opt = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                    && n.a11y_label.as_deref() == Some("All Venues")
                    && is_descendant_of(h.window(), n.id, lb.id)
            })
            .expect("All Venues option");
        for icon in brand_icons {
            assert!(
                !subtree_has_icon(h.window(), all_opt.id, icon),
                "All Venues option row must NOT have brand icon"
            );
        }
        let opt = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                    && n.a11y_label.as_deref() == Some(name)
                    && is_descendant_of(h.window(), n.id, lb.id)
            })
            .unwrap_or_else(|| panic!("missing venue option {name}"));
        h.click(opt.x + opt.width * 0.5, opt.y + opt.height * 0.5);
        h.pump_until_idle(20);
        cur_lbl = name;

        let trig_after = find_venue_trigger(h.window(), cur_lbl);
        assert!(
            subtree_has_icon(h.window(), trig_after.id, expected_icon),
            "selecting {name} must show {expected_icon:?} in trigger"
        );
    }

    let trig_last = find_venue_trigger(h.window(), cur_lbl);
    h.click(
        trig_last.x + trig_last.width * 0.5,
        trig_last.y + trig_last.height * 0.5,
    );
    h.pump_until_idle(20);
    let lb = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "").expect("listbox");
    let opt_all = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some("All Venues")
                && is_descendant_of(h.window(), n.id, lb.id)
        })
        .expect("All Venues reset");
    h.click(
        opt_all.x + opt_all.width * 0.5,
        opt_all.y + opt_all.height * 0.5,
    );
    h.pump_until_idle(20);
    let trig_reset = find_venue_trigger(h.window(), "All Venues");
    for icon in brand_icons {
        assert!(!subtree_has_icon(h.window(), trig_reset.id, icon));
    }

    h.resize(400.0, 420.0);
    h.pump_until_idle(25);
    h.click_a11y(accesskit::Role::Button, "More");
    h.pump_until_idle(20);
    let ov_dialog = find_node_by_a11y(h.window(), accesskit::Role::Dialog, "More")
        .expect("scanner overflow popover");
    let ov_venue_trig = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ComboBox)
                && is_descendant_of(h.window(), n.id, ov_dialog.id)
                && h.dom_nodes().iter().any(|c| {
                    c.visible
                        && c.text.as_deref() == Some("All Venues")
                        && is_descendant_of(h.window(), c.id, n.id)
                })
        })
        .expect("overflow venue trigger");
    for icon in brand_icons {
        assert!(!subtree_has_icon(h.window(), ov_venue_trig.id, icon));
    }
    h.click(
        ov_venue_trig.x + ov_venue_trig.width * 0.5,
        ov_venue_trig.y + ov_venue_trig.height * 0.5,
    );
    h.pump_until_idle(20);
    let ov_lb = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "").expect("ov listbox");
    for (_, b_icon) in venue_cases {
        assert!(subtree_has_icon(h.window(), ov_lb.id, b_icon));
    }
    let ov_kalshi = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some("Kalshi")
                && is_descendant_of(h.window(), n.id, ov_lb.id)
        })
        .expect("ov kalshi");
    h.click(
        ov_kalshi.x + ov_kalshi.width * 0.5,
        ov_kalshi.y + ov_kalshi.height * 0.5,
    );
    h.pump_until_idle(20);
    assert!(
        subtree_has_icon(h.window(), ov_venue_trig.id, IconName::BrandKalshi),
        "overflow venue trigger must show BrandKalshi after selection"
    );
}

#[test]
fn dec09_scanner_return_to_event_button_icon_label_and_narrow_collapse() {
    let hub = MockPredictionHub::new();
    seed_scanner_100(&hub, BASE_NOW_MS);
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec09",
        "Return To Event Button Test",
        &[("r1", "Yes", 0.50, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h_no_sel = mount_single_pane(
        InstrumentTabsConfig::empty(),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(700.0), px(600.0)),
    );
    wait_scanner_ready(&mut h_no_sel, 100);
    assert!(
        find_node_by_a11y(h_no_sel.window(), accesskit::Role::Button, "Back to Event").is_none(),
        "return button must be hidden when no event is selected"
    );
    let tb_no_sel = pm_widget(&h_no_sel, &h_no_sel.primary_pane).toolbar_node();
    assert!(!subtree_has_icon(
        h_no_sel.window(),
        tb_no_sel,
        IconName::ArrowUUpLeft
    ));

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
        LogicalSize::new(px(700.0), px(600.0)),
    );
    wait_monitor_ready(&mut h);
    let sc_btn = pm_widget(&h, &h.primary_pane).monitor_scanner_button();
    h.click_node(sc_btn);
    wait_scanner_ready(&mut h, 100);

    let back_btn = find_node_by_a11y(h.window(), accesskit::Role::Button, "Back to Event")
        .expect("Back to Event button");
    assert!(subtree_has_icon(
        h.window(),
        back_btn.id,
        IconName::ArrowUUpLeft
    ));
    let samples_en = h.headless.inspect_rendered_texts(h.win);
    let lbl_en = samples_en
        .iter()
        .find(|s| s.text == "Back to Event" && is_descendant_of(h.window(), s.id, back_btn.id))
        .expect("inline Back to Event text at 700px");
    assert_sample_unclipped_untruncated(lbl_en, "dec09 EN >= 560px");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    let back_btn_zh = find_node_by_a11y(h.window(), accesskit::Role::Button, "返回事件")
        .expect("ZH back to event button");
    let samples_zh = h.headless.inspect_rendered_texts(h.win);
    let lbl_zh = samples_zh
        .iter()
        .find(|s| s.text == "返回事件" && is_descendant_of(h.window(), s.id, back_btn_zh.id))
        .expect("inline 返回事件 text at 700px");
    assert_sample_unclipped_untruncated(lbl_zh, "dec09 ZH >= 560px");

    h.resize(559.0, 600.0);
    h.pump_until_idle(25);
    let back_narrow_zh = find_node_by_a11y(h.window(), accesskit::Role::Button, "返回事件")
        .expect("narrow icon-only back btn ZH");
    assert!(subtree_has_icon(
        h.window(),
        back_narrow_zh.id,
        IconName::ArrowUUpLeft
    ));
    assert!(
        !h.visible_texts().iter().any(|t| t == "返回事件"),
        "<560px must collapse inline label to icon-only"
    );
    hover_and_wait_tooltip(
        &mut h,
        back_narrow_zh.x + back_narrow_zh.width * 0.5,
        back_narrow_zh.y + back_narrow_zh.height * 0.5,
    );
    assert_contains_text(h.window(), "返回事件");

    h.hover(4.0, 4.0);
    h.pump_until_idle(20);
    h.set_language(Locale::En);
    h.pump_until_idle(20);
    let back_narrow_en = find_node_by_a11y(h.window(), accesskit::Role::Button, "Back to Event")
        .expect("narrow icon-only back btn EN");
    assert!(!h.visible_texts().iter().any(|t| t == "Back to Event"));
    hover_and_wait_tooltip(
        &mut h,
        back_narrow_en.x + back_narrow_en.width * 0.5,
        back_narrow_en.y + back_narrow_en.height * 0.5,
    );
    assert_contains_text(h.window(), "Back to Event");

    h.resize(560.0, 600.0);
    h.pump_until_idle(25);
    assert_contains_text(h.window(), "Back to Event");

    h.click_a11y(accesskit::Role::Button, "Back to Event");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Monitor)
    );
}

#[test]
fn dec10_monitor_toolbar_x_order_elastic_category_and_group_sig_sync() {
    let hub = MockPredictionHub::new();
    let ladder_1 = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec10-a",
        "BTC Price Ladder Alpha",
        &[
            ("s-80k", "> $80K", 0.88, "macro"),
            ("s-90k", "> $90K", 0.74, "macro"),
            ("s-100k", "> $100K", 0.56, "macro"),
            ("s-110k", "> $110K", 0.38, "crypto"),
            ("s-120k", "> $120K", 0.21, "crypto"),
            ("s-130k", "> $130K", 0.09, "crypto"),
        ],
        Some(false),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ladder_2 = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-dec10-b",
        "ETH Price Ladder Beta",
        &[
            ("e-2k", "> $2K", 0.85, "macro"),
            ("e-3k", "> $3K", 0.65, "macro"),
            ("e-4k", "> $4K", 0.45, "macro"),
            ("e-5k", "> $5K", 0.28, "crypto"),
            ("e-6k", "> $6K", 0.14, "crypto"),
            ("e-7k", "> $7K", 0.06, "crypto"),
        ],
        Some(false),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev_a, _) = seed_full_event(&hub, ladder_1, BASE_NOW_MS, false);
    let (ev_b, _) = seed_full_event(&hub, ladder_2, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let cfg = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(event_selection(&ev_a)),
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(ev_a.clone()),
                    active_group: Some(SmolStr::new_static("crypto")),
                    ..PredictionMarketTabConfig::default()
                },
            },
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(event_selection(&ev_b)),
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(ev_b.clone()),
                    active_group: None,
                    ..PredictionMarketTabConfig::default()
                },
            },
        ],
        0,
    );
    let mut h = mount_single_pane(
        cfg,
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);

    let toolbar_node = pm_widget(&h, &h.primary_pane).toolbar_node();
    let scanner_r = h.rect_of(pm_widget(&h, &h.primary_pane).monitor_scanner_button());
    let range_r = h.rect_of(pm_widget(&h, &h.primary_pane).range_seg_node());
    let mode_r = h.rect_of(pm_widget(&h, &h.primary_pane).chart_mode_seg_node());
    let group_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ComboBox)
                && is_descendant_of(h.window(), n.id, toolbar_node)
        })
        .expect("category group select in monitor toolbar");
    let group_r = h.rect_of(group_node.id);
    let options_r = h.rect_of(pm_widget(&h, &h.primary_pane).chart_options_button());
    let translate_r = h.rect_of(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Translate")
            .expect("translate btn")
            .id,
    );
    let subpanel_r = h.rect_of(
        find_node_by_a11y(h.window(), accesskit::Role::Button, "Collapse sub-panel")
            .expect("subpanel toggle btn")
            .id,
    );

    assert!(
        scanner_r.origin.x.0 < range_r.origin.x.0
            && range_r.origin.x.0 < mode_r.origin.x.0
            && mode_r.origin.x.0 < group_r.origin.x.0
            && group_r.origin.x.0 < options_r.origin.x.0
            && options_r.origin.x.0 < translate_r.origin.x.0
            && translate_r.origin.x.0 < subpanel_r.origin.x.0,
        "Monitor toolbar X order violated: scanner={:.1} range={:.1} mode={:.1} group={:.1} options={:.1} translate={:.1} subpanel={:.1}",
        scanner_r.origin.x.0,
        range_r.origin.x.0,
        mode_r.origin.x.0,
        group_r.origin.x.0,
        options_r.origin.x.0,
        translate_r.origin.x.0,
        subpanel_r.origin.x.0
    );
    let gap_to_options = options_r.origin.x.0 - group_r.right().0;
    assert!(
        (-0.5..=12.0).contains(&gap_to_options),
        "elastic category select must fill gap to options button (<= 12px), got {gap_to_options:.2}"
    );

    h.resize(660.0, 700.0);
    h.pump_until_idle(25);
    let range_seg_id = pm_widget(&h, &h.primary_pane).range_seg_node();
    assert!(
        node_effective_screen_rect(h.window(), range_seg_id)
            .is_none_or(|r| r.size.width.0 < 1.0 || r.size.height.0 < 1.0),
        "<680px must replace range segmented control with compact select"
    );
    h.assert_rendered_text_integrity();

    h.resize(490.0, 700.0);
    h.pump_until_idle(25);
    let mode_seg_id = pm_widget(&h, &h.primary_pane).chart_mode_seg_node();
    assert!(
        node_effective_screen_rect(h.window(), mode_seg_id)
            .is_none_or(|r| r.size.width.0 < 1.0 || r.size.height.0 < 1.0),
        "<500px must hide inline chart mode toggle"
    );
    h.assert_rendered_text_integrity();

    h.resize(450.0, 700.0);
    h.pump_until_idle(25);
    assert!(
        node_effective_screen_rect(h.window(), group_node.id)
            .is_none_or(|r| r.size.width.0 < 1.0 || r.size.height.0 < 1.0),
        "<460px must hide category group select"
    );
    let opt_narrow_r = h.rect_of(pm_widget(&h, &h.primary_pane).chart_options_button());
    let tb_narrow_r = h.rect_of(toolbar_node);
    assert!(opt_narrow_r.right().0 <= tb_narrow_r.right().0 + 1.0);
    h.assert_rendered_text_integrity();

    h.resize(1200.0, 720.0);
    h.pump_until_idle(25);

    let group_trigger_text = |win: &ui::app::Window| -> String {
        let cb = ui::headless::dump_dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::ComboBox)
                    && is_descendant_of(win, n.id, toolbar_node)
            })
            .expect("group select");
        ui::headless::dump_dom_nodes(win)
            .into_iter()
            .filter(|n| n.visible && is_descendant_of(win, n.id, cb.id))
            .filter_map(|n| n.text)
            .find(|t| !t.trim().is_empty())
            .unwrap_or_default()
    };

    assert_eq!(group_trigger_text(h.window()), "crypto");

    h.click_a11y(accesskit::Role::Tab, "ev-dec10-b");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some_and(|d| d.event == ev_b)
    });
    h.pump_until_idle(25);
    assert_eq!(
        group_trigger_text(h.window()),
        "All categories",
        "switching to tab with identical group_sig but active_group=None must sync trigger label"
    );

    h.click_a11y(accesskit::Role::Tab, "BTC Price Ladder Alpha");
    h.pump_until_idle(25);
    assert_eq!(
        group_trigger_text(h.window()),
        "crypto",
        "switching back to tab with identical group_sig and active_group=Some(\"crypto\") must sync trigger label"
    );

    h.run_standard_ui_gates();
}
