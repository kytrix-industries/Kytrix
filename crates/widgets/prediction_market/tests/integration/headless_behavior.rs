use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentSelection, ListingKey},
    market::{OrderBookLevel, TradeSide},
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCategory, PredictionEventRef, PredictionEventsPage, PredictionEventsSort,
        PredictionLegRef, PredictionOracleStatus, PredictionOrderBook, PredictionOrderBookUpdate,
        PredictionPricePoint, PredictionRange, PredictionSeries, PredictionTrade,
    },
    venue::{BINANCE_SPOT, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    color::Color,
    context::UiContext,
    controls::{icon::IconName, scroll_area::ScrollbarMetrics},
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{
        DomDumpNode, HeadlessBackend, RenderedTextSample, effective_opacity,
        node_effective_screen_rect, node_text_style,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, clamp_f32, px},
    theme::{MarketColorScheme, Theme},
    tree::NodeId,
};
use widget::{
    contract::{DetachDragSink, Widget, WidgetContext, WidgetOutbox},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    headless::{
        assertions::{
            BarAnchor, ColAlign, assert_column_headers_aligned, assert_column_right_ink_aligned,
            assert_contains_text, assert_edge_anchored_bar, assert_no_zero_size_canvases,
            assert_not_blank, assert_not_contains_text, find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    identity::WidgetInstanceId,
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::VenueHostRequest,
    status::WidgetSurface,
};
use widget_prediction_market::{
    clock::{ManualPredictionClock, PredictionClock},
    config::{
        BookMode, ChartMode, ChartScale, CurveStyle, DetailTab, MAX_PINNED_MARKETS, OddsUnit,
        PredictionMarketTabConfig, PrimarySubpanelTab, SubPanelDock, WidgetMode,
    },
    service::TRANSLATION_BATCH_TIMEOUT,
    viewport::DetailHostMode,
    widget::{CUE_WHALE_TRADE, PredictionMarketWidget, WIDGET_ID},
};

use crate::fixtures::{
    BASE_NOW_MS, MockPredictionHub, MockTranslator, MockTranslatorMode, all_visible_brand_loaders,
    assert_pure_brand_loader_in, dec, event_selection, make_book, make_kalshi_ohlcv_event,
    make_multi_outcome_event, make_scanner_cards, make_series_for_range, make_test_audio,
    make_three_leg_event, make_threshold_ladder_event, make_trades, mount_follow_pair,
    mount_single_pane, pm_widget, ts, wait_monitor_ready, wait_scanner_ready,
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

    let (sb_x, sb_y, scroll_before_drag) = {
        let sv = pm_widget(&h, &h.primary_pane)
            .scanner_view()
            .expect("scanner view");
        assert!(sv.is_scrollbar_visible());
        let vp_r = h.rect_of(sv.list_slot());
        let vp_h = vp_r.size.height.0;
        let total_h = sv.total_height();
        let scroll_y = sv.scroll_y();
        let track = (vp_h - ScrollbarMetrics::EDGE_INSET_PX * 2.0).max(1.0);
        let min_len = 20.0f32.min(track);
        let rest_len = clamp_f32((vp_h / total_h.max(vp_h)) * track, min_len, track);
        let max_off = (total_h - vp_h).max(1.0);
        let frac = clamp_f32(scroll_y / max_off, 0.0, 1.0);
        let thumb_cy = vp_r.origin.y.0
            + ScrollbarMetrics::EDGE_INSET_PX
            + frac * (track - rest_len).max(0.0)
            + rest_len * 0.5;
        let thumb_cx =
            vp_r.origin.x.0 + vp_r.size.width.0 - ScrollbarMetrics::HIT_TARGET_THICKNESS_PX * 0.5;
        (thumb_cx, thumb_cy, scroll_y)
    };
    h.drag((sb_x, sb_y), (sb_x, sb_y + 80.0), 6);
    h.hover(4.0, 4.0);
    h.pump_until_idle(60);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .scanner_view()
            .expect("scanner view")
            .scroll_y()
            > scroll_before_drag,
        "dragging scanner scrollbar thumb must advance scroll_y"
    );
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
                assert_no_zero_size_canvases(h.window());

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
    assert_no_zero_size_canvases(hd.window());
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
    assert_no_zero_size_canvases(h.window());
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

    let translator = MockTranslator::new(MockTranslatorMode::Ready);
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
    assert!(
        !pm_widget(&h_unavail, &h_unavail.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled,
        "unavailable translator must auto-revert translate toggle to false"
    );

    unavail_translator.set_mode(MockTranslatorMode::ModelUnset);
    h_unavail.pump_until_idle(10);
    h_unavail.click_a11y(accesskit::Role::Button, "翻译");
    h_unavail.pump_until_idle(20);
    let toasts_unset = h_unavail.spy.toasts().len();
    assert!(
        toasts_unset > toasts_unavail,
        "ModelUnset translator must push explicit Toast notification on single click"
    );
    assert!(
        !pm_widget(&h_unavail, &h_unavail.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled,
        "ModelUnset translator must auto-revert translate toggle to false"
    );

    unavail_translator.set_mode(MockTranslatorMode::Failed(SmolStr::new_static(
        "synthetic failure",
    )));
    h_unavail.pump_until_idle(10);
    h_unavail.click_a11y(accesskit::Role::Button, "翻译");
    h_unavail.pump_until(Duration::from_secs(3), |harness| {
        harness.spy.toasts().len() > toasts_unset
    });
    h_unavail.pump_until_idle(20);
    assert!(
        !pm_widget(&h_unavail, &h_unavail.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled,
        "runtime translate failure must auto-revert translate toggle to false"
    );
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
        Arc::clone(&hub),
        Arc::clone(&clock),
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

    h.click_a11y(accesskit::Role::Button, "Switch to top-bottom split");
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .subpanel_dock,
        SubPanelDock::Bottom
    );
    let saved_raw = VersionedWidgetConfig::encode(&Widget::config(pm_widget(&h, &h.primary_pane)))
        .expect("encode config");
    let decoded_cfg: InstrumentTabsConfig<PredictionMarketTabConfig> =
        saved_raw.decode().expect("decode config");
    let mut h_reload = mount_single_pane(
        decoded_cfg,
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h_reload);
    assert_eq!(
        pm_widget(&h_reload, &h_reload.primary_pane)
            .active_tab_config()
            .expect("reloaded cfg")
            .subpanel_dock,
        SubPanelDock::Bottom,
        "subpanel_dock must persist across reload"
    );
    let (cr_rel, ir_rel) = {
        let sub = pm_widget(&h_reload, &h_reload.primary_pane)
            .subpanel()
            .expect("subpanel");
        (
            h_reload.rect_of(sub.chart_slot()),
            h_reload.rect_of(sub.inspector_slot()),
        )
    };
    assert!(ir_rel.origin.y.0 >= cr_rel.bottom().0 - 1.0);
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

fn assert_node_hidden(window: &ui::app::Window, node: NodeId, name: &str) {
    let rect = node_effective_screen_rect(window, node);
    assert!(
        rect.is_none_or(|r| r.size.width.0 < 1.0 || r.size.height.0 < 1.0),
        "{name} expected hidden, got visible rect {rect:?}"
    );
}

fn assert_bar_geometry(
    window: &ui::app::Window,
    bar_root: NodeId,
    expected_h: f32,
    expected_pad_x: f32,
    has_bottom_divider: bool,
    label: &str,
) {
    let bar_r = node_effective_screen_rect(window, bar_root)
        .unwrap_or_else(|| panic!("{label}: bar_root not visible"));
    assert!(
        (bar_r.size.height.0 - expected_h).abs() <= 0.5,
        "{label}: bar height {:.2} != {expected_h:.1}±0.5",
        bar_r.size.height.0
    );
    let children = window.children(bar_root);
    assert!(
        !children.is_empty(),
        "{label}: bar_root must have inner row child"
    );
    let row_node = children[0];
    let row_r = node_effective_screen_rect(window, row_node)
        .unwrap_or_else(|| panic!("{label}: inner row not visible"));
    let expected_row_h = if has_bottom_divider {
        expected_h - 1.0
    } else {
        expected_h
    };
    assert!(
        (row_r.size.height.0 - expected_row_h).abs() <= 0.5,
        "{label}: inner row height {:.2} != {expected_row_h:.1}±0.5",
        row_r.size.height.0
    );
    let first_vis_child = window.children(row_node).into_iter().find_map(|c| {
        node_effective_screen_rect(window, c)
            .filter(|r| r.size.width.0 >= 1.0 && r.size.height.0 >= 1.0)
    });
    if let Some(first_r) = first_vis_child {
        let left_pad = first_r.origin.x.0 - row_r.origin.x.0;
        assert!(
            (left_pad - expected_pad_x).abs() <= 0.6,
            "{label}: left pad_x {left_pad:.2} != {expected_pad_x:.1}±0.6"
        );
    }
    if has_bottom_divider {
        assert!(
            children.len() >= 2,
            "{label}: expected bottom 1px divider child"
        );
        let div_node = *children.last().expect("divider");
        let div_r = node_effective_screen_rect(window, div_node)
            .unwrap_or_else(|| panic!("{label}: bottom divider not visible"));
        assert!(
            (div_r.size.height.0 - 1.0).abs() <= 0.5,
            "{label}: divider height {:.2} != 1.0±0.5",
            div_r.size.height.0
        );
        assert!(
            (div_r.bottom().0 - bar_r.bottom().0).abs() <= 0.6,
            "{label}: divider bottom {:.2} != bar bottom {:.2}",
            div_r.bottom().0,
            bar_r.bottom().0
        );
        assert!(
            (div_r.size.width.0 - bar_r.size.width.0).abs() <= 0.6,
            "{label}: divider width {:.2} != bar width {:.2}",
            div_r.size.width.0,
            bar_r.size.width.0
        );
    }
}

fn subtree_texts(window: &ui::app::Window, root: NodeId) -> Vec<String> {
    ui::headless::dump_dom_nodes(window)
        .into_iter()
        .filter(|n| {
            n.visible
                && effective_opacity(window, n.id) > 0.05
                && is_descendant_of(window, n.id, root)
        })
        .filter_map(|n| n.text)
        .filter(|t| !t.trim().is_empty())
        .collect()
}

fn max_visible_row_bottom(h: &WidgetHarness, rows: &[NodeId]) -> f32 {
    rows.iter()
        .map(|&n| h.visual_rect_of(n).bottom().0)
        .fold(f32::NEG_INFINITY, f32::max)
}

#[test]
fn d1_staggered_hover_peek_parity_and_ruler_vig_norm() {
    let hub = MockPredictionHub::new();
    let day_ms: i64 = 86_400_000;
    let dec13_ms = BASE_NOW_MS - 15 * day_ms;
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d1-thunder",
        "Thunder vs. Rockets",
        &[
            ("m-ou1", "O/U 220.5", 0.20, "totals"),
            ("m-thunder", "Thunder", 0.55, "winner"),
            ("m-ou2", "O/U 225.5", 0.18, "totals"),
            ("m-ou3", "O/U 230.5", 0.17, "totals"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let ou1_leg = detail.markets[0].default_leg.clone().expect("ou1 leg");
    let thunder_leg = detail.markets[1].default_leg.clone().expect("thunder leg");
    let ou2_leg = detail.markets[2].default_leg.clone().expect("ou2 leg");
    let ou3_leg = detail.markets[3].default_leg.clone().expect("ou3 leg");
    hub.set_event_detail(detail);

    let thunder_pts: Vec<PredictionPricePoint> = (0..=15)
        .map(|d| {
            let p = if d <= 9 {
                0.44 + (d as f64) * (0.11 / 9.0)
            } else {
                0.55 + ((d - 9) as f64) * 0.005
            };
            PredictionPricePoint {
                timestamp: ts(dec13_ms + d * day_ms),
                probability: dec(p),
            }
        })
        .collect();
    let late_pts = |val: f64| -> Vec<PredictionPricePoint> {
        (13..=15)
            .map(|d| PredictionPricePoint {
                timestamp: ts(dec13_ms + d * day_ms),
                probability: dec(val),
            })
            .collect()
    };
    let series = vec![
        PredictionSeries {
            leg: ou1_leg,
            points: late_pts(0.92),
            candles: Vec::new(),
        },
        PredictionSeries {
            leg: thunder_leg,
            points: thunder_pts,
            candles: Vec::new(),
        },
        PredictionSeries {
            leg: ou2_leg,
            points: late_pts(0.55),
            candles: Vec::new(),
        },
        PredictionSeries {
            leg: ou3_leg,
            points: late_pts(0.55),
            candles: Vec::new(),
        },
    ];
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                pinned_market_ids: vec![
                    SmolStr::new_static("m-ou1"),
                    SmolStr::new_static("m-thunder"),
                    SmolStr::new_static("m-ou2"),
                    SmolStr::new_static("m-ou3"),
                ],
                vig_normalized: true,
                curve_style: CurveStyle::Linear,
                chart_scale: ChartScale::Auto,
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
    let dec22_x = plot_r.origin.x.0 + 6.0 + (plot_r.size.width.0 - 12.0) * (9.0 / 15.0);
    let mid_y = plot_r.origin.y.0 + plot_r.size.height.0 * 0.45;
    h.hover(dec22_x, mid_y);
    h.pump_until_idle(20);

    let card_dec22 = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .and_then(|c| c.hover_card_node())
        .expect("HoverCard must show on Dec 22 for Thunder");
    let card_texts_dec22 = subtree_texts(h.window(), card_dec22);
    assert!(
        card_texts_dec22.iter().any(|t| t == "Thunder"),
        "Dec 22 HoverCard must include Thunder, got {card_texts_dec22:?}"
    );
    assert!(
        card_texts_dec22.iter().any(|t| t == "50.0%"),
        "Dec 22 Thunder vig-normalized value must be 50.0% (0.55/1.10), got {card_texts_dec22:?}"
    );
    for absent in ["O/U 220.5", "O/U 225.5", "O/U 230.5"] {
        assert!(
            !card_texts_dec22.iter().any(|t| t == absent),
            "not-yet-started series {absent} must be omitted on Dec 22, got {card_texts_dec22:?}"
        );
    }
    let y_pill = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .hover_y_pill();
    assert!(effective_opacity(h.window(), y_pill) > 0.5);

    let br0 = h.headless.batch_rebuilds(h.win);
    let base0 = pm_widget(&h, &h.primary_pane).base_chart_builds();
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(dec22_x),
                px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.72),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    let y_out = h.pump_frame(16.6);
    assert!(
        !y_out.did_layout && !y_out.did_paint && y_out.motion_only_update,
        "Y move in staggered zone must hit pure motion_only_update (peek_snapped_ts parity), got {y_out:?}"
    );
    assert_eq!(h.headless.batch_rebuilds(h.win) - br0, 0);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).base_chart_builds() - base0,
        0
    );

    let dec27_x = plot_r.origin.x.0 + 6.0 + (plot_r.size.width.0 - 12.0) * (14.0 / 15.0);
    h.hover(dec27_x, mid_y);
    h.pump_until_idle(20);
    let card_dec27 = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .and_then(|c| c.hover_card_node())
        .expect("HoverCard must show on Dec 27");
    let card_texts_dec27 = subtree_texts(h.window(), card_dec27);
    for expected in ["Thunder", "O/U 220.5", "O/U 225.5", "O/U 230.5"] {
        assert!(
            card_texts_dec27.iter().any(|t| t == expected),
            "Dec 27 HoverCard must include {expected}, got {card_texts_dec27:?}"
        );
    }

    let legend_chips = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .legend_chip_nodes();
    assert_eq!(legend_chips.len(), 4);
    h.click_node(legend_chips[1]);
    h.pump_until_idle(20);

    h.hover(dec22_x, mid_y);
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_none(),
        "out-of-range hover must suppress HoverCard when zero visible series cover timestamp"
    );
    assert!(
        effective_opacity(h.window(), y_pill) < 0.05,
        "out-of-range hover must hide hover_y_pill"
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(dec22_x),
                px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.25),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .and_then(|c| c.hover_card_node())
            .is_none(),
        "vertical Y move in out-of-range zone must NOT resurrect empty HoverCard"
    );

    h.click_node(legend_chips[1]);
    h.pump_until_idle(20);

    let dec13_x = plot_r.origin.x.0 + 6.0;
    let p_start = LogicalPoint::new(px(dec13_x), px(mid_y));
    let p_end = LogicalPoint::new(px(dec22_x), px(mid_y));
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: p_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: p_end,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_until_idle(20);
    let ruler_txt = h
        .visible_texts()
        .into_iter()
        .find(|t| t.contains("pp") && t.contains('·'))
        .expect("ruler delta pill text");
    let delta_str = ruler_txt
        .trim_start_matches('Δ')
        .trim()
        .split("pp")
        .next()
        .expect("pp prefix")
        .trim();
    let delta_pp: f64 = delta_str
        .parse()
        .unwrap_or_else(|e| panic!("failed to parse ruler delta from {ruler_txt:?}: {e}"));
    assert!(
        (delta_pp - 10.0).abs() < 0.1,
        "ruler must skip out-of-range O/U leg and apply vig_scale_factor (expected +10.0pp, got {delta_pp:.2}pp from {ruler_txt:?})"
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: p_end,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);

    let left_anchor_x = plot_r.origin.x.0 + 6.0 + (plot_r.size.width.0 - 12.0) * 0.25;
    for _ in 0..8 {
        h.wheel_px(left_anchor_x, mid_y, 0.0, -240.0, Modifiers::empty());
    }
    h.pump_until_idle(20);
    let vp_zoomed = *pm_widget(&h, &h.primary_pane).viewport();
    assert!(
        vp_zoomed.x_max_ms < (dec13_ms + 12 * day_ms) as f64,
        "expected zoomed viewport strictly left of Dec 26, got x_max_ms={}",
        vp_zoomed.x_max_ms
    );
    let right_axis_node = pm_widget(&h, &h.primary_pane)
        .chart_surface()
        .expect("chart")
        .right_axis_col();
    let right_axis_texts = subtree_texts(h.window(), right_axis_node);
    assert!(
        !right_axis_texts
            .iter()
            .any(|t| t == "83.6%" || t == "92.0%"),
        "zooming strictly left of Dec 26 must hide out-of-view O/U end pill and keep Auto Y bounds clean: {right_axis_texts:?}"
    );
    for t in &right_axis_texts {
        if let Some(pct_s) = t.strip_suffix('%')
            && let Ok(v) = pct_s.parse::<f64>()
        {
            assert!(
                v < 70.0,
                "Auto Y tick {t} was polluted by off-screen Dec 26 92% O/U series: {right_axis_texts:?}"
            );
        }
    }
    h.assert_rendered_text_integrity();
}

#[test]
fn d2_clean_full_area_empty_states_all_five_surfaces_and_ok_empty_no_loop() {
    let hub = MockPredictionHub::new();
    let main_empty_detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d2-main-empty",
        "Main Empty Series Event",
        &[("me-1", "Empty Outcome", 0.50, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev_main_empty = main_empty_detail.event.clone();
    hub.set_event_detail(main_empty_detail);
    hub.queue_series_response(160, Err(MarketError::RateLimited));
    hub.queue_series_response(0, Ok(Vec::new()));

    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut h_main = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev_main_empty)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev_main_empty),
                detail_dismissed_by_user: true,
                subpanel_open: false,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1024.0), px(640.0)),
    );
    h_main.pump_until(Duration::from_secs(2), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some()
    });
    {
        let cs = pm_widget(&h_main, &h_main.primary_pane)
            .chart_surface()
            .expect("main chart");
        assert_pure_brand_loader_in(h_main.window(), cs.root(), 32.0, "main chart loading");
        assert!(
            !h_main
                .visible_texts()
                .iter()
                .any(|t| t.contains("Loading probability history")),
            "main chart loading must render pure BrandLoader without text"
        );
        assert_node_hidden(h_main.window(), cs.legend_bar_node(), "main loading legend");
        assert_node_hidden(h_main.window(), cs.right_axis_col(), "main loading y-axis");
        assert_node_hidden(h_main.window(), cs.x_bar_node(), "main loading x-bar");
    }

    h_main.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "Retry")
    });
    h_main.pump_until_idle(20);
    {
        let cs = pm_widget(&h_main, &h_main.primary_pane)
            .chart_surface()
            .expect("main chart");
        assert_node_hidden(h_main.window(), cs.legend_bar_node(), "main error legend");
        assert_node_hidden(h_main.window(), cs.right_axis_col(), "main error y-axis");
        assert_node_hidden(h_main.window(), cs.x_bar_node(), "main error x-bar");
    }

    h_main.click_text("Retry");
    h_main.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No probability history available"))
    });
    h_main.pump_until_idle(20);
    let main_empty_rpcs = hub.rpc_counts().series;
    {
        let cs = pm_widget(&h_main, &h_main.primary_pane)
            .chart_surface()
            .expect("main chart");
        assert_node_hidden(h_main.window(), cs.legend_bar_node(), "main empty legend");
        assert_node_hidden(h_main.window(), cs.right_axis_col(), "main empty y-axis");
        assert_node_hidden(h_main.window(), cs.x_bar_node(), "main empty x-bar");
        let root_r = h_main.rect_of(cs.root());
        let plot_r = h_main.rect_of(cs.plot_host());
        assert!(
            (plot_r.size.width.0 - root_r.size.width.0).abs() <= 2.0
                && (plot_r.size.height.0 - root_r.size.height.0).abs() <= 2.0,
            "main empty plot_host must span full chart area: plot={plot_r:?} root={root_r:?}"
        );
    }
    h_main.pump_frames(60, 16.6);
    assert_eq!(
        hub.rpc_counts().series,
        main_empty_rpcs,
        "Main Ok(vec![]) must fire zero extra series RPCs across 60 frames"
    );
    drop(h_main);

    let hub2 = MockPredictionHub::new();
    let detail2 = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d2-detail-surfaces",
        "Detail Empty Surfaces Event",
        &[
            ("m-pop", "Populated Outcome", 0.60, "macro"),
            ("m-empty", "Empty Series NoBook", 0.25, "macro"),
            ("m-zero", "Zero Levels Empty", 0.15, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev2 = detail2.event.clone();
    let pop_yes = detail2.markets[0].legs[0].leg.clone();
    let pop_no = detail2.markets[0].legs[1].leg.clone();
    let empty_yes = detail2.markets[1].legs[0].leg.clone();
    let zero_yes = detail2.markets[2].legs[0].leg.clone();
    hub2.set_event_detail(detail2);

    let pop_series = make_series_for_range(
        &[pop_yes.clone(), pop_no],
        PredictionRange::All,
        48,
        BASE_NOW_MS,
        false,
    );
    hub2.set_series_default(ev2.clone(), pop_series.clone());
    hub2.set_series_for_range(ev2.clone(), PredictionRange::All, Ok(pop_series));

    hub2.set_book(
        pop_yes.clone(),
        Ok(make_book(
            pop_yes.clone(),
            24,
            Decimal::new(1, 2),
            BASE_NOW_MS,
        )),
    );
    hub2.set_book(empty_yes.clone(), Err(MarketError::NoOrderBook));
    hub2.set_book(
        zero_yes.clone(),
        Ok(PredictionOrderBook {
            leg: zero_yes.clone(),
            tick_size: Decimal::new(1, 2),
            bids: Vec::new(),
            asks: Vec::new(),
            last_trade_price: None,
            timestamp: ts(BASE_NOW_MS),
        }),
    );

    hub2.set_trades(
        pop_yes.clone(),
        Ok(make_trades(&pop_yes, 16, BASE_NOW_MS, 0)),
    );
    hub2.set_trades(empty_yes.clone(), Ok(Vec::new()));
    hub2.set_trades(zero_yes, Ok(Vec::new()));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev2)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev2),
                pinned_market_ids: vec![SmolStr::new_static("m-pop")],
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-empty")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub2),
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No probability history available"))
    });
    h.pump_until_idle(25);
    let det_empty_rpcs = hub2.rpc_counts().series;
    {
        let w = pm_widget(&h, &h.primary_pane);
        let main_cs = w.chart_surface().expect("main chart");
        assert!(node_effective_screen_rect(h.window(), main_cs.legend_bar_node()).is_some());
        let det_cs = w.detail_chart_surface().expect("detail chart");
        assert_node_hidden(h.window(), det_cs.legend_bar_node(), "detail empty legend");
        assert_node_hidden(h.window(), det_cs.right_axis_col(), "detail empty y-axis");
        assert_node_hidden(h.window(), det_cs.x_bar_node(), "detail empty x-bar");
    }
    h.pump_frames(60, 16.6);
    assert_eq!(
        hub2.rpc_counts().series,
        det_empty_rpcs,
        "Detail Ok(vec![]) must fire zero refetch RPCs across 60 frames"
    );

    h.click_text("Order Book");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No order book available for this market"))
    });
    h.pump_until_idle(20);
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        assert_node_hidden(h.window(), bv.ctrl_bar_root(), "book NoOrderBook ctrl");
        assert_node_hidden(h.window(), bv.slip_bar_root(), "book NoOrderBook slip");
        assert_node_hidden(h.window(), bv.hdr_row(), "book NoOrderBook hdr");
        assert_node_hidden(h.window(), bv.mid_bar(), "book NoOrderBook mid");
    }

    click_outcome_row_by_label(&mut h, "Zero Levels Empty");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .active_tab_config()
            .and_then(|c| c.detail_market_id.as_deref())
            == Some("m-zero")
            && harness
                .visible_texts()
                .iter()
                .any(|t| t.contains("Order book is empty"))
    });
    h.pump_until_idle(20);
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        assert_node_hidden(h.window(), bv.ctrl_bar_root(), "book 0-levels ctrl");
        assert_node_hidden(h.window(), bv.slip_bar_root(), "book 0-levels slip");
        assert_node_hidden(h.window(), bv.hdr_row(), "book 0-levels hdr");
        assert_node_hidden(h.window(), bv.mid_bar(), "book 0-levels mid");
    }

    h.click_text("Depth");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Depth is empty"))
    });
    h.pump_until_idle(20);
    {
        let dv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.depth())
            .expect("depth view");
        assert_node_hidden(h.window(), dv.kpi_bar_root(), "depth empty kpi");
        assert_node_hidden(h.window(), dv.y_axis_col(), "depth empty y-axis");
        assert_node_hidden(h.window(), dv.x_axis_row(), "depth empty x-axis");
    }

    h.click_text("Order Book");
    h.pump_until_idle(20);
    hub2.set_book(empty_yes.clone(), Err(MarketError::RateLimited));
    click_outcome_row_by_label(&mut h, "Empty Series NoBook");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "Retry")
    });
    h.pump_until_idle(20);
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        assert_node_hidden(h.window(), bv.ctrl_bar_root(), "book error ctrl");
        assert_node_hidden(h.window(), bv.slip_bar_root(), "book error slip");
        assert_node_hidden(h.window(), bv.hdr_row(), "book error hdr");
        assert_node_hidden(h.window(), bv.mid_bar(), "book error mid");
    }
    hub2.set_book(
        empty_yes.clone(),
        Ok(make_book(empty_yes, 24, Decimal::new(1, 2), BASE_NOW_MS)),
    );
    h.click_text("Retry");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
    });
    h.pump_until_idle(20);
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        assert!(node_effective_screen_rect(h.window(), bv.ctrl_bar_root()).is_some());
        assert!(node_effective_screen_rect(h.window(), bv.slip_bar_root()).is_some());
        assert!(node_effective_screen_rect(h.window(), bv.hdr_row()).is_some());
        assert!(node_effective_screen_rect(h.window(), bv.mid_bar()).is_some());
    }

    h.click_text("Trades");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No recent trades"))
    });
    h.pump_until_idle(20);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert_node_hidden(h.window(), tv.ctrl_bar_root(), "trades raw-empty ctrl");
        assert_node_hidden(h.window(), tv.flow_bar_root(), "trades raw-empty flow");
        assert_node_hidden(h.window(), tv.hdr_bar_root(), "trades raw-empty hdr");
    }

    click_outcome_row_by_label(&mut h, "Populated Outcome");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
    });
    h.pump_until_idle(20);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert!(node_effective_screen_rect(h.window(), tv.ctrl_bar_root()).is_some());
        assert!(node_effective_screen_rect(h.window(), tv.flow_bar_root()).is_some());
        assert!(node_effective_screen_rect(h.window(), tv.hdr_bar_root()).is_some());
    }

    let trades_root = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.trades())
        .expect("trades")
        .ctrl_bar_root();
    let min_filter_cb = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ComboBox)
                && is_descendant_of(h.window(), n.id, trades_root)
                && subtree_texts(h.window(), n.id).iter().any(|t| t == "All")
        })
        .expect("trades min-notional combobox");
    h.click(
        min_filter_cb.x + min_filter_cb.width * 0.5,
        min_filter_cb.y + min_filter_cb.height * 0.5,
    );
    h.pump_until_idle(20);
    let lb = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "").expect("filter listbox");
    let opt_10k = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some("≥$10K")
                && is_descendant_of(h.window(), n.id, lb.id)
        })
        .expect("≥$10K option");
    h.click(
        opt_10k.x + opt_10k.width * 0.5,
        opt_10k.y + opt_10k.height * 0.5,
    );
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "No trades match the current filter");
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert!(
            node_effective_screen_rect(h.window(), tv.ctrl_bar_root()).is_some(),
            "filtered-empty trades MUST keep ctrl_bar_root visible so user can reset filter"
        );
        assert_node_hidden(h.window(), tv.flow_bar_root(), "trades filtered-empty flow");
        assert_node_hidden(h.window(), tv.hdr_bar_root(), "trades filtered-empty hdr");
    }

    let min_filter_10k = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ComboBox)
                && is_descendant_of(h.window(), n.id, trades_root)
                && subtree_texts(h.window(), n.id).iter().any(|t| t == "≥$10K")
        })
        .expect("trades ≥$10K combobox");
    h.click(
        min_filter_10k.x + min_filter_10k.width * 0.5,
        min_filter_10k.y + min_filter_10k.height * 0.5,
    );
    h.pump_until_idle(20);
    let lb2 = find_node_by_a11y(h.window(), accesskit::Role::ListBox, "").expect("filter listbox");
    let opt_all = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListBoxOption)
                && n.a11y_label.as_deref() == Some("All")
                && is_descendant_of(h.window(), n.id, lb2.id)
        })
        .expect("All option");
    h.click(
        opt_all.x + opt_all.width * 0.5,
        opt_all.y + opt_all.height * 0.5,
    );
    h.pump_until_idle(20);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert!(node_effective_screen_rect(h.window(), tv.flow_bar_root()).is_some());
        assert!(node_effective_screen_rect(h.window(), tv.hdr_bar_root()).is_some());
        assert!(!tv.visible_row_nodes().is_empty());
    }
    h.assert_rendered_text_integrity();
}

#[test]
fn d3_all_bars_match_pane_toolbar_33px_pad_x_4px_and_1px_dividers() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d3-bars",
        "PaneToolbar Geometry Alignment Event",
        &[
            ("b-1", "Outcome Alpha", 0.58, "macro"),
            ("b-2", "Outcome Beta", 0.42, "macro"),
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
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("b-1")),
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
    });
    h.pump_until_idle(25);

    {
        let w = pm_widget(&h, &h.primary_pane);
        let sub = w.subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        let main_cs = w.chart_surface().expect("main chart");
        let det_cs = w.detail_chart_surface().expect("detail chart");

        assert_bar_geometry(h.window(), w.toolbar_node(), 33.0, 4.0, true, "PaneToolbar");
        assert_bar_geometry(
            h.window(),
            w.summary_root_node(),
            33.0,
            4.0,
            true,
            "SummaryStrip",
        );
        assert_bar_geometry(
            h.window(),
            sub.primary_tab_header(),
            33.0,
            4.0,
            true,
            "Primary tab bar",
        );
        assert_bar_geometry(
            h.window(),
            main_cs.legend_bar_node(),
            33.0,
            4.0,
            true,
            "Main legend",
        );
        let detail_hdr = det.header_root().expect("detail header");
        assert_bar_geometry(h.window(), detail_hdr, 33.0, 8.0, true, "Detail header");
        let hdr_row = h.window().children(detail_hdr)[0];
        let hdr_row_r = node_effective_screen_rect(h.window(), hdr_row).expect("detail hdr row");
        let close_r = node_effective_screen_rect(
            h.window(),
            det.close_button_node().expect("detail close button"),
        )
        .expect("detail close rect");
        let right_pad = hdr_row_r.right().0 - close_r.right().0;
        assert!(
            (right_pad - 4.0).abs() <= 0.6,
            "Detail header right pad {right_pad:.2} != 4.0±0.6"
        );
        assert_bar_geometry(
            h.window(),
            det.tab_bar_root(),
            33.0,
            4.0,
            true,
            "Detail tab bar",
        );
        assert_bar_geometry(
            h.window(),
            det_cs.legend_bar_node(),
            33.0,
            4.0,
            true,
            "Detail Binary legend",
        );
    }

    h.click_text("Order Book");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
    });
    h.pump_until_idle(20);
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        assert_bar_geometry(
            h.window(),
            bv.ctrl_bar_root(),
            33.0,
            4.0,
            true,
            "Book ctrl_row",
        );
        assert_bar_geometry(
            h.window(),
            bv.slip_bar_root(),
            25.0,
            4.0,
            true,
            "Book slip_row",
        );
        let hdr_r = node_effective_screen_rect(h.window(), bv.hdr_row()).expect("book hdr");
        assert!((hdr_r.size.height.0 - 24.0).abs() <= 0.5);
    }

    h.click_text("Depth");
    h.pump_until_idle(20);
    {
        let dv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.depth())
            .expect("depth view");
        assert_bar_geometry(
            h.window(),
            dv.kpi_bar_root(),
            33.0,
            8.0,
            true,
            "Depth kpi_row",
        );
    }

    h.click_text("Trades");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
    });
    h.pump_until_idle(20);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert_bar_geometry(
            h.window(),
            tv.ctrl_bar_root(),
            33.0,
            4.0,
            true,
            "Trades ctrl_row",
        );
        assert_bar_geometry(
            h.window(),
            tv.flow_bar_root(),
            23.0,
            8.0,
            true,
            "Trades flow_row",
        );
    }

    h.resize(420.0, 480.0);
    h.pump_until_idle(25);
    {
        let narrow_slot = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .expect("subpanel")
            .narrow_bar_slot();
        assert_bar_geometry(
            h.window(),
            narrow_slot,
            33.0,
            4.0,
            true,
            "Narrow bar 420x480",
        );
    }

    for dpr in [1.0f32, 1.75f32] {
        h.headless.resize_window(
            h.win,
            LogicalSize::new(px(320.0), px(260.0)),
            ScaleFactor::new(dpr),
        );
        h.pump_until_idle(25);
        let w = pm_widget(&h, &h.primary_pane);
        let narrow_slot = w.subpanel().expect("subpanel").narrow_bar_slot();
        assert_bar_geometry(
            h.window(),
            narrow_slot,
            33.0,
            4.0,
            true,
            "Narrow bar 320x260",
        );
        let plot_r = h.rect_of(w.chart_surface().expect("main chart").plot_host());
        let plot_h = plot_r.size.height.0 - 8.0;
        assert!(
            plot_h >= 80.0,
            "320x260 @ {dpr}x DPR must preserve plot_h >= 80px (got {plot_h:.2})"
        );
        h.assert_rendered_text_integrity();
    }
}

#[test]
fn d5_detail_dock_button_visibility_runtime_priority_and_single_frame_flip() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d5-dock",
        "Detail Dock Runtime Priority Event",
        &[
            ("d5-1", "Candidate One", 0.54, "macro"),
            ("d5-2", "Candidate Two", 0.31, "macro"),
            ("d5-3", "Candidate Three", 0.15, "macro"),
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
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("d5-1")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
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

    let (det_dock_btn, det_close_btn) = {
        let det = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.inline_detail())
            .expect("inline detail");
        (
            det.dock_toggle_button_node().expect("detail dock btn"),
            det.close_button_node().expect("detail close btn"),
        )
    };
    let dock_r = node_effective_screen_rect(h.window(), det_dock_btn).expect("dock btn visible");
    let close_r = node_effective_screen_rect(h.window(), det_close_btn).expect("close btn visible");
    assert!(
        dock_r.right().0 <= close_r.origin.x.0 + 0.5,
        "detail dock toggle button must sit strictly left of close button: dock={dock_r:?} close={close_r:?}"
    );
    assert!(subtree_has_icon(
        h.window(),
        det_dock_btn,
        IconName::SquareSplitVerticalFill
    ));

    let cx = dock_r.origin.x.0 + dock_r.size.width.0 * 0.5;
    let cy = dock_r.origin.y.0 + dock_r.size.height.0 * 0.5;
    h.headless.click(h.win, cx, cy);
    let _ = h.pump_frame(16.6);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom,
        "clicking detail dock button must flip DockRight -> DockBottom in 1 single frame"
    );
    assert!(subtree_has_icon(
        h.window(),
        det_dock_btn,
        IconName::SquareSplitHorizontalFill
    ));
    h.pump_until_idle(20);

    let dock_r_b = node_effective_screen_rect(h.window(), det_dock_btn).expect("dock btn bottom");
    h.headless.click(
        h.win,
        dock_r_b.origin.x.0 + dock_r_b.size.width.0 * 0.5,
        dock_r_b.origin.y.0 + dock_r_b.size.height.0 * 0.5,
    );
    let _ = h.pump_frame(16.6);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight,
        "clicking detail dock button again must flip DockBottom -> DockRight in 1 single frame"
    );
    h.pump_until_idle(20);

    let dock_r_r = node_effective_screen_rect(h.window(), det_dock_btn).expect("dock btn right");
    h.click(
        dock_r_r.origin.x.0 + dock_r_r.size.width.0 * 0.5,
        dock_r_r.origin.y.0 + dock_r_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom
    );

    h.resize(1400.0, 560.0);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight,
        "when sub_h < 380 but sub_w >= 620, Bottom preference must fall back to DockRight"
    );
    assert_node_hidden(
        h.window(),
        det_dock_btn,
        "detail dock button when only Right fits",
    );

    h.resize(1400.0, 900.0);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom,
        "when sub_h >= 380 returns, runtime Bottom preference must auto-restore"
    );
    assert!(node_effective_screen_rect(h.window(), det_dock_btn).is_some());

    let saved_raw = VersionedWidgetConfig::encode(&Widget::config(pm_widget(&h, &h.primary_pane)))
        .expect("encode config");
    let decoded_cfg: InstrumentTabsConfig<PredictionMarketTabConfig> =
        saved_raw.decode().expect("decode config");

    let sub_dock_btn = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .expect("subpanel")
        .dock_toggle_node();
    h.click_node(sub_dock_btn);
    h.resize(1000.0, 720.0);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom,
        "when only Bottom fits (sub_w < 620, sub_h >= 380), mode must be DockBottom"
    );
    assert_node_hidden(
        h.window(),
        det_dock_btn,
        "detail dock button when only Bottom fits",
    );

    h.resize(1000.0, 440.0);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden
    );
    click_outcome_row_by_label(&mut h, "Candidate One");
    h.pump_until_idle(25);
    assert!(h.window().has_open_modal());
    let modal_dock_btn = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.active_detail())
        .and_then(|d| d.dock_toggle_button_node());
    assert!(
        modal_dock_btn.is_none(),
        "Modal detail host must NOT render inline dock toggle button"
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let mut h_reload = mount_single_pane(
        decoded_cfg,
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    wait_monitor_ready(&mut h_reload);
    h_reload.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h_reload.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h_reload, &h_reload.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight,
        "runtime detail_dock_pref must NOT persist across reload (must start at default DockRight)"
    );
}

#[test]
fn d6_detail_splitter_drag_dual_axis_memory_clamping_and_accent_highlight() {
    let hub = MockPredictionHub::new();
    let owned: Vec<(String, String)> = (0..12)
        .map(|i| (format!("s-{i:02}"), format!("Outcome {i:02}")))
        .collect();
    let specs: Vec<(&str, &str, f64, &str)> = owned
        .iter()
        .enumerate()
        .map(|(i, (id, lbl))| (id.as_str(), lbl.as_str(), 0.50 - (i as f64) * 0.03, "macro"))
        .collect();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d6-drag",
        "Detail Splitter Drag & Dual-Axis Memory Event",
        &specs,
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
                split_ratio: 0.30,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("s-00")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1400.0), px(1200.0)),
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
    let (main_spl, main_hl, det_spl, det_hl, det_slot, bodies_host, det_dock_btn) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        (
            sub.splitter(),
            sub.splitter_hairline(),
            sub.detail_splitter(),
            sub.detail_divider_hairline(),
            sub.detail_inline_slot(),
            sub.bodies_host(),
            det.dock_toggle_button_node().expect("det dock btn"),
        )
    };

    let main_spl_r =
        node_effective_screen_rect(h.window(), main_spl).expect("main splitter overlay rect");
    let main_hl_r = h.rect_of(main_hl);
    assert!((main_spl_r.size.height.0 - 6.0).abs() <= 0.5);
    assert!((main_hl_r.size.height.0 - 1.0).abs() <= 0.5);

    let det_spl_r =
        node_effective_screen_rect(h.window(), det_spl).expect("detail splitter overlay rect");
    let det_hl_r = h.rect_of(det_hl);
    assert!((det_spl_r.size.width.0 - 6.0).abs() <= 0.5);
    assert!((det_hl_r.size.width.0 - 1.0).abs() <= 0.5);

    assert!(colors_close(
        effective_node_fill(h.window(), main_hl),
        theme.palette.divider
    ));
    assert!(colors_close(
        effective_node_fill(h.window(), det_hl),
        theme.palette.divider
    ));

    h.hover(
        main_spl_r.origin.x.0 + main_spl_r.size.width.0 * 0.5,
        main_spl_r.origin.y.0 + main_spl_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(30);
    assert!(
        colors_close(
            effective_node_fill(h.window(), main_hl),
            theme.palette.accent
        ),
        "hovering main splitter must highlight hairline with palette.accent"
    );

    h.hover(
        det_spl_r.origin.x.0 + det_spl_r.size.width.0 * 0.5,
        det_spl_r.origin.y.0 + det_spl_r.size.height.0 * 0.5,
    );
    h.pump_until_idle(30);
    assert!(
        colors_close(
            effective_node_fill(h.window(), det_hl),
            theme.palette.accent
        ),
        "hovering detail splitter must highlight hairline with palette.accent"
    );
    assert!(
        colors_close(
            effective_node_fill(h.window(), main_hl),
            theme.palette.divider
        ),
        "leaving main splitter must restore palette.divider"
    );

    let body_r = h.rect_of(bodies_host);
    let right_edge = body_r.origin.x.0 + body_r.size.width.0;
    let cy = det_spl_r.origin.y.0 + det_spl_r.size.height.0 * 0.5;
    let default_right_w = h.rect_of(det_slot).size.width.0;

    let sp_start = LogicalPoint::new(
        px(det_spl_r.origin.x.0 + det_spl_r.size.width.0 * 0.5),
        px(cy),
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
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(right_edge - 950.0), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(30);
    assert!(
        colors_close(
            effective_node_fill(h.window(), det_hl),
            theme.palette.accent
        ),
        "dragging detail splitter must keep hairline accent-highlighted"
    );
    let max_right_expected = 720.0f32.min(body_r.size.width.0 - 1.0 - 280.0);
    assert!(
        (h.rect_of(det_slot).size.width.0 - max_right_expected).abs() <= 1.5,
        "right drag max clamp expected {max_right_expected:.1}, got {:.1}",
        h.rect_of(det_slot).size.width.0
    );

    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(right_edge - 80.0), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(25);
    assert!(
        (h.rect_of(det_slot).size.width.0 - 280.0).abs() <= 1.5,
        "right drag min clamp expected 280.0, got {:.1}",
        h.rect_of(det_slot).size.width.0
    );

    let target_right_x = right_edge - 560.0 - 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(target_right_x), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(target_right_x), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    let remembered_right_w = h.rect_of(det_slot).size.width.0;
    assert!(
        (remembered_right_w - 560.0).abs() <= 2.0,
        "expected dragged right width ~560px, got {remembered_right_w:.1}"
    );
    assert!(
        (remembered_right_w - default_right_w).abs() > 40.0,
        "dragged width {remembered_right_w:.1} must differ clearly from default {default_right_w:.1}"
    );
    assert!(colors_close(
        effective_node_fill(h.window(), det_hl),
        theme.palette.divider
    ));

    h.click_node(det_dock_btn);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom
    );
    let det_spl_b = node_effective_screen_rect(h.window(), det_spl)
        .expect("detail splitter bottom overlay rect");
    let det_hl_b = h.rect_of(det_hl);
    assert!((det_spl_b.size.height.0 - 6.0).abs() <= 0.5);
    assert!((det_hl_b.size.height.0 - 1.0).abs() <= 0.5);

    let body_rb = h.rect_of(bodies_host);
    let bottom_edge = body_rb.origin.y.0 + body_rb.size.height.0;
    let bx = det_spl_b.origin.x.0 + det_spl_b.size.width.0 * 0.5;
    let b_start = LogicalPoint::new(
        px(bx),
        px(det_spl_b.origin.y.0 + det_spl_b.size.height.0 * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: b_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(bx), px(bottom_edge - 700.0)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(25);
    let max_bottom_expected = 560.0f32.min(body_rb.size.height.0 - 1.0 - 140.0);
    assert!(
        (h.rect_of(det_slot).size.height.0 - max_bottom_expected).abs() <= 1.5,
        "bottom drag max clamp expected {max_bottom_expected:.1}, got {:.1}",
        h.rect_of(det_slot).size.height.0
    );

    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(bx), px(bottom_edge - 60.0)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(25);
    assert!(
        (h.rect_of(det_slot).size.height.0 - 200.0).abs() <= 1.5,
        "bottom drag min clamp expected 200.0, got {:.1}",
        h.rect_of(det_slot).size.height.0
    );

    let target_bottom_y = bottom_edge - 410.0 - 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(bx), px(target_bottom_y)),
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(bx), px(target_bottom_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.hover(4.0, 4.0);
    h.pump_until_idle(25);
    let remembered_bottom_h = h.rect_of(det_slot).size.height.0;
    assert!(
        (remembered_bottom_h - 410.0).abs() <= 2.0,
        "expected dragged bottom height ~410px, got {remembered_bottom_h:.1}"
    );

    h.click_node(det_dock_btn);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    assert!(
        (h.rect_of(det_slot).size.width.0 - remembered_right_w).abs() <= 1.5,
        "flipping back to DockRight must restore remembered right width {remembered_right_w:.1}, got {:.1}",
        h.rect_of(det_slot).size.width.0
    );

    h.click_node(det_dock_btn);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::DockBottom
    );
    assert!(
        (h.rect_of(det_slot).size.height.0 - remembered_bottom_h).abs() <= 1.5,
        "flipping back to DockBottom must restore remembered bottom height {remembered_bottom_h:.1}, got {:.1}",
        h.rect_of(det_slot).size.height.0
    );

    let saved_raw = VersionedWidgetConfig::encode(&Widget::config(pm_widget(&h, &h.primary_pane)))
        .expect("encode config");
    let decoded_cfg: InstrumentTabsConfig<PredictionMarketTabConfig> =
        saved_raw.decode().expect("decode config");
    let mut h_reload = mount_single_pane(
        decoded_cfg,
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(1200.0)),
    );
    wait_monitor_ready(&mut h_reload);
    h_reload.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
    });
    h_reload.pump_until_idle(25);
    let reloaded_det_slot = pm_widget(&h_reload, &h_reload.primary_pane)
        .subpanel()
        .expect("subpanel")
        .detail_inline_slot();
    assert_eq!(
        pm_widget(&h_reload, &h_reload.primary_pane).detail_host_mode(),
        DetailHostMode::DockRight
    );
    assert!(
        (h_reload.rect_of(reloaded_det_slot).size.width.0 - default_right_w).abs() <= 2.0,
        "detail splitter extents must NOT persist across reload: got {:.1}, expected default {default_right_w:.1}",
        h_reload.rect_of(reloaded_det_slot).size.width.0
    );
}

#[test]
fn d7_d8_d9_locales_binary_overview_decoupled_column_logit_and_dock_tooltips() {
    let hub = MockPredictionHub::new();
    seed_scanner_100(&hub, BASE_NOW_MS);
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d789",
        "Locale Verification Event",
        &[
            ("l-1", "Outcome One", 0.62, "macro"),
            ("l-2", "Outcome Two", 0.38, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h_scan = mount_single_pane(
        InstrumentTabsConfig::empty(),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_scanner_ready(&mut h_scan, 100);
    assert!(
        find_node_by_a11y(h_scan.window(), accesskit::Role::Tab, "Market Overview").is_some(),
        "EN empty scanner tab must be titled Market Overview"
    );
    let col0_en = pm_widget(&h_scan, &h_scan.primary_pane)
        .scanner_view()
        .expect("scanner")
        .visible_headers()[0];
    assert_eq!(
        h_scan.window().text(col0_en),
        Some("Market"),
        "EN scanner col 0 header must be decoupled to Market"
    );
    h_scan.assert_rendered_text_integrity();

    h_scan.set_language(Locale::ZhCn);
    h_scan.pump_until_idle(20);
    assert!(
        find_node_by_a11y(h_scan.window(), accesskit::Role::Tab, "市场总览").is_some(),
        "ZH empty scanner tab must be titled 市场总览"
    );
    assert_eq!(
        h_scan.window().text(col0_en),
        Some("市场"),
        "ZH scanner col 0 header must be decoupled to 市场"
    );
    h_scan.assert_rendered_text_integrity();
    drop(h_scan);

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("l-1")),
                detail_tab: DetailTab::YesNoChart,
                chart_scale: ChartScale::Auto,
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
    });
    h.pump_until_idle(25);

    let sc_btn = pm_widget(&h, &h.primary_pane).monitor_scanner_button();
    assert!(
        subtree_texts(h.window(), sc_btn)
            .iter()
            .any(|t| t == "Markets"),
        "EN monitor toolbar back-to-scanner button must display Markets"
    );
    assert_contains_text(h.window(), "Binary");
    assert_not_contains_text(h.window(), "Yes/No Chart");

    let (sub_dock_btn, det_dock_btn) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        (
            sub.dock_toggle_node(),
            det.dock_toggle_button_node().expect("det dock btn"),
        )
    };
    let sdr = h.rect_of(sub_dock_btn);
    hover_and_wait_tooltip(
        &mut h,
        sdr.origin.x.0 + sdr.size.width.0 * 0.5,
        sdr.origin.y.0 + sdr.size.height.0 * 0.5,
    );
    assert_contains_text(h.window(), "Switch to side-by-side split");
    let ddr = h.rect_of(det_dock_btn);
    hover_and_wait_tooltip(
        &mut h,
        ddr.origin.x.0 + ddr.size.width.0 * 0.5,
        ddr.origin.y.0 + ddr.size.height.0 * 0.5,
    );
    assert_contains_text(h.window(), "Switch to top-bottom split");
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);

    let opt_btn = pm_widget(&h, &h.primary_pane).chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    h.click_text("Auto");
    h.pump_until_idle(20);
    h.click_text("Logit");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .chart_scale,
        ChartScale::Logit
    );
    h.click_text("Logit");
    h.pump_until_idle(20);
    h.click_text("Auto");
    h.pump_until_idle(20);
    h.click_node(opt_btn);
    h.pump_until_idle(30);
    h.assert_rendered_text_integrity();

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(25);
    assert!(
        subtree_texts(h.window(), sc_btn)
            .iter()
            .any(|t| t == "市场总览"),
        "ZH monitor toolbar back-to-scanner button must display 市场总览"
    );
    assert_contains_text(h.window(), "二元概率");
    assert_not_contains_text(h.window(), "Yes/No 图表");

    let sdr_zh = h.rect_of(sub_dock_btn);
    hover_and_wait_tooltip(
        &mut h,
        sdr_zh.origin.x.0 + sdr_zh.size.width.0 * 0.5,
        sdr_zh.origin.y.0 + sdr_zh.size.height.0 * 0.5,
    );
    assert_contains_text(h.window(), "切换为左右分栏");
    let ddr_zh = h.rect_of(det_dock_btn);
    hover_and_wait_tooltip(
        &mut h,
        ddr_zh.origin.x.0 + ddr_zh.size.width.0 * 0.5,
        ddr_zh.origin.y.0 + ddr_zh.size.height.0 * 0.5,
    );
    assert_contains_text(h.window(), "切换为上下分栏");
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);

    h.click_node(opt_btn);
    h.pump_until_idle(20);
    h.click_text("自动");
    h.pump_until_idle(20);
    h.click_text("对数");
    h.pump_until_idle(20);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .chart_scale,
        ChartScale::Logit,
        "selecting 对数 in ZH locale must set ChartScale::Logit"
    );
    h.click_node(opt_btn);
    h.pump_until_idle(30);
    h.assert_rendered_text_integrity();
}

#[test]
fn d10_tall_4k_and_maximized_all_four_virtual_lists_fill_to_bottom_zero_gap() {
    let hub_scan = MockPredictionHub::new();
    hub_scan.set_venue_loaded(VenueId::Polymarket, true);
    hub_scan.set_venue_loaded(VenueId::Kalshi, true);
    hub_scan.set_venue_loaded(VenueId::Hyperliquid, true);
    let cards_120 = make_scanner_cards(120, BASE_NOW_MS);
    for venue in [VenueId::Polymarket, VenueId::Kalshi, VenueId::Hyperliquid] {
        let vc: Vec<_> = cards_120
            .iter()
            .filter(|c| c.event.route.venue == venue)
            .cloned()
            .collect();
        hub_scan.set_scanner_page(
            venue,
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
        Arc::clone(&hub_scan),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1280.0), px(860.0)),
    );
    wait_scanner_ready(&mut h_scan, 120);

    for dpr in [1.0f32, 1.25f32, 1.75f32] {
        h_scan.headless.resize_window(
            h_scan.win,
            LogicalSize::new(px(2560.0), px(1440.0)),
            ScaleFactor::new(dpr),
        );
        h_scan.pump_until_idle(25);
        let sv = pm_widget(&h_scan, &h_scan.primary_pane)
            .scanner_view()
            .expect("scanner view");
        let rows = sv.visible_row_nodes();
        let slot_r = h_scan.rect_of(sv.list_slot());
        assert!(
            rows.len() > 26,
            "4K scanner @ {dpr}x must exceed legacy 26-row cap, got {}",
            rows.len()
        );
        let max_b = max_visible_row_bottom(&h_scan, &rows);
        assert!(
            max_b >= slot_r.bottom().0 - 1.5,
            "4K scanner @ {dpr}x has bottom gap: max_row_bottom={max_b:.1} < list_slot.bottom={:.1}",
            slot_r.bottom().0
        );
        h_scan.assert_rendered_text_integrity();
    }

    h_scan.headless.resize_window(
        h_scan.win,
        LogicalSize::new(px(2560.0), px(1440.0)),
        ScaleFactor::ONE,
    );
    h_scan.pump_until_idle(20);
    let slot_h_no_cta = h_scan
        .rect_of(
            pm_widget(&h_scan, &h_scan.primary_pane)
                .scanner_view()
                .expect("sv")
                .list_slot(),
        )
        .size
        .height
        .0;

    hub_scan.set_venue_needs_credentials(VenueId::Kalshi, true);
    hub_scan.set_venue_loaded(VenueId::Kalshi, false);
    h_scan.set_venue_needs_credentials(VenueId::Kalshi, true);
    h_scan.set_venue_state(VenueId::Kalshi, VenueLoadState::Unloaded);
    h_scan.pump_frames(4, 16.6);
    assert_contains_text(h_scan.window(), "Configure Credentials");
    {
        let sv = pm_widget(&h_scan, &h_scan.primary_pane)
            .scanner_view()
            .expect("sv");
        let slot_r = h_scan.rect_of(sv.list_slot());
        assert!(
            slot_r.size.height.0 < slot_h_no_cta - 10.0,
            "showing Kalshi CTA banner must immediately shrink list_slot"
        );
        let max_b = max_visible_row_bottom(&h_scan, &sv.visible_row_nodes());
        assert!(max_b >= slot_r.bottom().0 - 1.5);
    }

    hub_scan.set_venue_needs_credentials(VenueId::Kalshi, false);
    hub_scan.set_venue_loaded(VenueId::Kalshi, true);
    h_scan.set_venue_needs_credentials(VenueId::Kalshi, false);
    h_scan.set_venue_state(VenueId::Kalshi, VenueLoadState::Loaded);
    h_scan.pump_frames(4, 16.6);
    assert_not_contains_text(h_scan.window(), "Configure Credentials");
    {
        let sv = pm_widget(&h_scan, &h_scan.primary_pane)
            .scanner_view()
            .expect("sv");
        let slot_r = h_scan.rect_of(sv.list_slot());
        assert!(
            (slot_r.size.height.0 - slot_h_no_cta).abs() <= 1.5,
            "hiding Kalshi CTA banner must immediately expand list_slot without 1s timer"
        );
        let max_b = max_visible_row_bottom(&h_scan, &sv.visible_row_nodes());
        assert!(
            max_b >= slot_r.bottom().0 - 1.5,
            "hiding Kalshi CTA banner must immediately refill scanner to bottom edge (max_b={max_b:.1}, bottom={:.1})",
            slot_r.bottom().0
        );
    }
    drop(h_scan);

    let hub_mon = MockPredictionHub::new();
    let owned: Vec<(String, String)> = (0..80)
        .map(|i| (format!("out-{i:02}"), format!("Outcome Row #{i:02}")))
        .collect();
    let specs: Vec<(&str, &str, f64, &str)> = owned
        .iter()
        .enumerate()
        .map(|(i, (id, lbl))| {
            let p = (0.85 - (i as f64) * 0.009).max(0.05);
            (id.as_str(), lbl.as_str(), p, "macro")
        })
        .collect();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d10-4k",
        "4K Virtual Lists Stress Event",
        &specs,
        Some(false),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let first_leg = detail.markets[0].default_leg.clone().expect("leg 0");
    let series_legs: Vec<_> = detail
        .markets
        .iter()
        .take(4)
        .filter_map(|m| m.default_leg.clone())
        .collect();
    hub_mon.set_event_detail(detail);
    let series = make_series_for_range(&series_legs, PredictionRange::All, 48, BASE_NOW_MS, false);
    hub_mon.set_series_default(ev.clone(), series.clone());
    hub_mon.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));
    hub_mon.set_book(
        first_leg.clone(),
        Ok(make_book(
            first_leg.clone(),
            100,
            Decimal::new(1, 3),
            BASE_NOW_MS,
        )),
    );
    hub_mon.set_trades(
        first_leg.clone(),
        Ok(make_trades(&first_leg, 150, BASE_NOW_MS, 10)),
    );

    let mut h_mon = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                subpanel_dock: SubPanelDock::Right,
                split_ratio: 0.35,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("out-00")),
                detail_tab: DetailTab::Trades,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub_mon),
        clock,
        None,
        None,
        LogicalSize::new(px(1280.0), px(860.0)),
    );
    wait_monitor_ready(&mut h_mon);
    h_mon.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane).trades().len() >= 120
            && hub_mon.active_trades_streams() >= 1
    });
    hub_mon.push_trades_live(make_trades(&first_leg, 30, BASE_NOW_MS + 60_000, 10));
    h_mon.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane).trades().len() >= 150
    });
    h_mon.pump_until_idle(25);

    for dpr in [1.0f32, 1.25f32, 1.75f32] {
        h_mon.headless.resize_window(
            h_mon.win,
            LogicalSize::new(px(2560.0), px(1440.0)),
            ScaleFactor::new(dpr),
        );
        h_mon.pump_until_idle(25);
        let sub = pm_widget(&h_mon, &h_mon.primary_pane)
            .subpanel()
            .expect("subpanel");
        let ov = sub.outcomes().expect("outcomes");
        let ov_rows = ov.visible_row_nodes();
        let ov_slot = h_mon.rect_of(ov.list_slot());
        assert!(
            ov_rows.len() > 24,
            "4K outcomes @ {dpr}x must exceed legacy 24-row cap, got {}",
            ov_rows.len()
        );
        let ov_max_b = max_visible_row_bottom(&h_mon, &ov_rows);
        assert!(
            ov_max_b >= ov_slot.bottom().0 - 1.5,
            "4K outcomes @ {dpr}x bottom gap: {ov_max_b:.1} < {:.1}",
            ov_slot.bottom().0
        );

        let tv = sub.trades().expect("trades");
        let tv_rows = tv.visible_row_nodes();
        let tv_slot = h_mon.rect_of(tv.list_slot());
        assert!(
            tv_rows.len() > 26,
            "4K trades @ {dpr}x must exceed legacy 26-row cap, got {}",
            tv_rows.len()
        );
        let tv_max_b = max_visible_row_bottom(&h_mon, &tv_rows);
        assert!(
            tv_max_b >= tv_slot.bottom().0 - 1.5,
            "4K trades @ {dpr}x bottom gap: {tv_max_b:.1} < {:.1}",
            tv_slot.bottom().0
        );
        h_mon.assert_rendered_text_integrity();
    }

    h_mon.click_text("Order Book");
    h_mon.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .len()
            >= 24
    });
    h_mon.pump_until_idle(25);

    for dpr in [1.0f32, 1.25f32, 1.75f32] {
        h_mon.headless.resize_window(
            h_mon.win,
            LogicalSize::new(px(2560.0), px(1440.0)),
            ScaleFactor::new(dpr),
        );
        h_mon.pump_until_idle(25);
        {
            let bv = pm_widget(&h_mon, &h_mon.primary_pane)
                .subpanel()
                .and_then(|s| s.book())
                .expect("book");
            let asks_n = bv.visible_side_rows(true).len();
            let bids_n = bv.visible_side_rows(false).len();
            assert!(
                asks_n > 16 && bids_n > 16,
                "4K Book Both @ {dpr}x must exceed legacy 16-row cap: asks={asks_n} bids={bids_n}"
            );
            let bids_slot_r = h_mon.rect_of(bv.bids_slot());
            let (_, last_bid_row) = bv
                .side_bar_and_row(false, bids_n - 1)
                .expect("last visible bid");
            let last_bid_b = h_mon.visual_rect_of(last_bid_row).bottom().0;
            assert!(
                bids_slot_r.bottom().0 - last_bid_b <= 24.0,
                "4K Book Both bids @ {dpr}x must fill to within 1 row of bottom: last={last_bid_b:.1} slot_bottom={:.1}",
                bids_slot_r.bottom().0
            );
        }

        h_mon.click_a11y(accesskit::Role::RadioButton, "Bids");
        h_mon.pump_until_idle(25);
        {
            let bv = pm_widget(&h_mon, &h_mon.primary_pane)
                .subpanel()
                .and_then(|s| s.book())
                .expect("book");
            let bids_n = bv.visible_side_rows(false).len();
            assert!(
                bids_n >= 50,
                "4K Book BidsOnly @ {dpr}x must render >= 50 rows, got {bids_n}"
            );
            let bids_slot_r = h_mon.rect_of(bv.bids_slot());
            let (_, last_bid_row) = bv
                .side_bar_and_row(false, bids_n - 1)
                .expect("last bid row");
            let last_bid_b = h_mon.visual_rect_of(last_bid_row).bottom().0;
            assert!(
                bids_slot_r.bottom().0 - last_bid_b <= 24.0,
                "4K Book BidsOnly @ {dpr}x gap: last={last_bid_b:.1} bottom={:.1}",
                bids_slot_r.bottom().0
            );
        }

        h_mon.click_a11y(accesskit::Role::RadioButton, "Asks");
        h_mon.pump_until_idle(25);
        {
            let bv = pm_widget(&h_mon, &h_mon.primary_pane)
                .subpanel()
                .and_then(|s| s.book())
                .expect("book");
            let asks_n = bv.visible_side_rows(true).len();
            assert!(
                asks_n >= 50,
                "4K Book AsksOnly @ {dpr}x must render >= 50 rows, got {asks_n}"
            );
            let asks_slot_r = h_mon.rect_of(bv.asks_slot());
            let (_, top_ask_row) = bv.side_bar_and_row(true, asks_n - 1).expect("top ask row");
            let top_ask_y = h_mon.visual_rect_of(top_ask_row).origin.y.0;
            assert!(
                top_ask_y - asks_slot_r.origin.y.0 <= 24.0,
                "4K Book AsksOnly @ {dpr}x top gap: top_ask_y={top_ask_y:.1} slot_y={:.1}",
                asks_slot_r.origin.y.0
            );
        }

        h_mon.click_a11y(accesskit::Role::RadioButton, "All");
        h_mon.pump_until_idle(20);
        h_mon.assert_rendered_text_integrity();
    }
}

#[test]
fn d10_split_pane_toggle_maximize_immediately_fills_scanner_and_monitor_lists() {
    let hub = MockPredictionHub::new();
    hub.set_venue_loaded(VenueId::Polymarket, true);
    hub.set_venue_loaded(VenueId::Kalshi, true);
    hub.set_venue_loaded(VenueId::Hyperliquid, true);
    let cards = make_scanner_cards(120, BASE_NOW_MS);
    for venue in [VenueId::Polymarket, VenueId::Kalshi, VenueId::Hyperliquid] {
        let vc: Vec<_> = cards
            .iter()
            .filter(|c| c.event.route.venue == venue)
            .cloned()
            .collect();
        hub.set_scanner_page(
            venue,
            PredictionEventsPage {
                events: vc,
                categories: Vec::new(),
                next_cursor: None,
            },
        );
    }

    let owned: Vec<(String, String)> = (0..80)
        .map(|i| (format!("sm-{i:02}"), format!("Split Outcome #{i:02}")))
        .collect();
    let specs: Vec<(&str, &str, f64, &str)> = owned
        .iter()
        .enumerate()
        .map(|(i, (id, lbl))| {
            let p = (0.85 - (i as f64) * 0.009).max(0.05);
            (id.as_str(), lbl.as_str(), p, "macro")
        })
        .collect();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-d10-split",
        "Split Maximize Event",
        &specs,
        Some(false),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let series_legs: Vec<_> = detail
        .markets
        .iter()
        .take(4)
        .filter_map(|m| m.default_leg.clone())
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&series_legs, PredictionRange::All, 48, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

    let scanner_cfg = InstrumentTabsConfig::<PredictionMarketTabConfig>::empty();
    let monitor_cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&ev)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(ev),
            subpanel_dock: SubPanelDock::Right,
            split_ratio: 0.45,
            primary_tab: PrimarySubpanelTab::Outcomes,
            detail_dismissed_by_user: true,
            ..PredictionMarketTabConfig::default()
        },
    );

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register prediction market widget");
    let scan_pane_id = PaneId::generate();
    let mon_pane_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PM-SplitMax"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Vertical,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: scan_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(WIDGET_ID.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&scanner_cfg).expect("encode scan"),
                            ),
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: mon_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(WIDGET_ID.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&monitor_cfg).expect("encode mon"),
                            ),
                        },
                        follow_group: None,
                    },
                }),
            },
        }],
        widget_defaults: Default::default(),
    };
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let hub_c = Arc::clone(&hub);
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(2560.0), px(1440.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.venue_states.sync_from_directory(hub_c.as_ref());
            services.insert::<dyn PredictionClock>(clock as Arc<dyn PredictionClock>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_c) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_c) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(hub_c as Arc<dyn VenueDirectory>);
        },
    );

    h.pump_until(Duration::from_secs(4), |harness| {
        pm_widget(harness, &scan_pane_id).scanner().visible_len() >= 120
            && pm_widget(harness, &mon_pane_id).viewport().has_data
    });
    h.pump_until_idle(30);

    let scan_split_h = h
        .rect_of(
            pm_widget(&h, &scan_pane_id)
                .scanner_view()
                .expect("sv")
                .list_slot(),
        )
        .size
        .height
        .0;
    let mon_split_h = h
        .rect_of(
            pm_widget(&h, &mon_pane_id)
                .subpanel()
                .and_then(|s| s.outcomes())
                .expect("ov")
                .list_slot(),
        )
        .size
        .height
        .0;

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("window");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&scan_pane_id, window, reactive, &h.host)
        );
    }
    h.pump_frames(3, 16.6);
    {
        let sv = pm_widget(&h, &scan_pane_id).scanner_view().expect("sv");
        let slot_r = h.rect_of(sv.list_slot());
        let rows = sv.visible_row_nodes();
        assert!(
            slot_r.size.height.0 > scan_split_h * 1.6,
            "maximizing scanner pane must expand list_slot height ({:.1} vs split {scan_split_h:.1})",
            slot_r.size.height.0
        );
        assert!(
            rows.len() > 35,
            "maximized 4K scanner must immediately render > 35 rows, got {}",
            rows.len()
        );
        let max_b = max_visible_row_bottom(&h, &rows);
        assert!(
            max_b >= slot_r.bottom().0 - 1.5,
            "maximized scanner must immediately fill to bottom without 1s timer: {max_b:.1} < {:.1}",
            slot_r.bottom().0
        );
    }

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("window");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&scan_pane_id, window, reactive, &h.host)
        );
    }
    h.pump_frames(3, 16.6);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("window");
        assert!(
            h.manager
                .stage_mut()
                .toggle_maximize(&mon_pane_id, window, reactive, &h.host)
        );
    }
    h.pump_frames(3, 16.6);
    {
        let ov = pm_widget(&h, &mon_pane_id)
            .subpanel()
            .and_then(|s| s.outcomes())
            .expect("ov");
        let slot_r = h.rect_of(ov.list_slot());
        let rows = ov.visible_row_nodes();
        assert!(
            slot_r.size.height.0 > mon_split_h * 1.6,
            "maximizing monitor pane must expand outcomes list_slot ({:.1} vs split {mon_split_h:.1})",
            slot_r.size.height.0
        );
        assert!(
            rows.len() > 40,
            "maximized 4K outcomes must immediately render > 40 rows, got {}",
            rows.len()
        );
        let max_b = max_visible_row_bottom(&h, &rows);
        assert!(
            max_b >= slot_r.bottom().0 - 1.5,
            "maximized monitor outcomes must immediately fill to bottom without 1s timer: {max_b:.1} < {:.1}",
            slot_r.bottom().0
        );
    }
    h.assert_rendered_text_integrity();
}

fn assert_tab_items_have_8px_padding(
    window: &ui::app::Window,
    tab_bar_ancestor: NodeId,
    label: &str,
) {
    let nodes = ui::headless::dump_dom_nodes(window);
    let tabs: Vec<&DomDumpNode> = nodes
        .iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Tab)
                && is_descendant_of(window, n.id, tab_bar_ancestor)
        })
        .collect();
    assert!(
        !tabs.is_empty(),
        "{label}: expected at least one visible Tab node"
    );
    for tab in tabs {
        let tab_r = node_effective_screen_rect(window, tab.id).expect("tab rect");
        let text_node = nodes
            .iter()
            .find(|n| {
                n.visible
                    && n.kind == "Text"
                    && n.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                    && is_descendant_of(window, n.id, tab.id)
            })
            .unwrap_or_else(|| {
                panic!(
                    "{label}: tab {:?} missing visible text node",
                    tab.a11y_label
                )
            });
        let txt_r = node_effective_screen_rect(window, text_node.id).expect("tab text rect");
        let left_pad = txt_r.origin.x.0 - tab_r.origin.x.0;
        let right_pad = tab_r.right().0 - txt_r.right().0;
        assert!(
            (left_pad - 8.0).abs() <= 0.8 && (right_pad - 8.0).abs() <= 0.8,
            "{label}: tab {:?} inner pad ({left_pad:.2}, {right_pad:.2}) != (8.0, 8.0)",
            tab.a11y_label
        );
    }
}

#[test]
fn r3_d1_splitters_zero_trench_1px_hairline_6px_overlay_and_t_junction() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-d1-splitters",
        "Zero Trench Splitters Event",
        &[
            ("s1", "Alpha Candidate", 0.52, "macro"),
            ("s2", "Beta Candidate", 0.30, "macro"),
            ("s3", "Gamma Candidate", 0.18, "macro"),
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
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("s1")),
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

    let theme = Theme::dark();
    {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let chart_r = h.rect_of(sub.chart_slot());
        let insp_r = h.rect_of(sub.inspector_slot());
        let main_hl_r = h.rect_of(sub.splitter_hairline());
        let main_spl_r =
            node_effective_screen_rect(h.window(), sub.splitter()).expect("main splitter overlay");
        let out_r = h.rect_of(sub.outcomes_list_slot());
        let det_r = h.rect_of(sub.detail_inline_slot());
        let det_hl_r = h.rect_of(sub.detail_divider_hairline());
        let det_spl_r = node_effective_screen_rect(h.window(), sub.detail_splitter())
            .expect("detail splitter overlay");
        let bodies_r = h.rect_of(sub.bodies_host());

        assert!((main_hl_r.size.height.0 - 1.0).abs() <= 0.5);
        assert!((main_spl_r.size.height.0 - 6.0).abs() <= 0.5);
        assert!(
            ((main_spl_r.origin.y.0 + main_spl_r.size.height.0 * 0.5)
                - (main_hl_r.origin.y.0 + main_hl_r.size.height.0 * 0.5))
                .abs()
                <= 0.6
        );
        assert!(
            ((chart_r.bottom().0 + 1.0) - insp_r.origin.y.0).abs() <= 0.6,
            "main bottom splitter trench detected: chart.bottom={:.2} insp.top={:.2}",
            chart_r.bottom().0,
            insp_r.origin.y.0
        );

        assert!((det_hl_r.size.width.0 - 1.0).abs() <= 0.5);
        assert!((det_spl_r.size.width.0 - 6.0).abs() <= 0.5);
        assert!(
            ((det_spl_r.origin.x.0 + det_spl_r.size.width.0 * 0.5)
                - (det_hl_r.origin.x.0 + det_hl_r.size.width.0 * 0.5))
                .abs()
                <= 0.6
        );
        assert!(
            ((out_r.right().0 + 1.0) - det_r.origin.x.0).abs() <= 0.6,
            "detail right splitter trench detected: outcomes.right={:.2} detail.left={:.2}",
            out_r.right().0,
            det_r.origin.x.0
        );
        assert!(
            (det_hl_r.origin.y.0 - bodies_r.origin.y.0).abs() <= 0.6,
            "detail vertical hairline must form flush T-junction with tab divider: det_hl.top={:.2} bodies.top={:.2}",
            det_hl_r.origin.y.0,
            bodies_r.origin.y.0
        );
    }

    let dock_btn = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .expect("subpanel")
        .dock_toggle_node();
    h.click_node(dock_btn);
    h.pump_until_idle(25);
    {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let chart_r = h.rect_of(sub.chart_slot());
        let insp_r = h.rect_of(sub.inspector_slot());
        let main_hl_r = h.rect_of(sub.splitter_hairline());
        let main_spl_r = node_effective_screen_rect(h.window(), sub.splitter())
            .expect("main right splitter overlay");
        let det_hl_r = h.rect_of(sub.detail_divider_hairline());
        let out_r = h.rect_of(sub.outcomes_list_slot());
        let det_r = h.rect_of(sub.detail_inline_slot());

        assert!((main_hl_r.size.width.0 - 1.0).abs() <= 0.5);
        assert!((main_spl_r.size.width.0 - 6.0).abs() <= 0.5);
        assert!(
            ((chart_r.right().0 + 1.0) - insp_r.origin.x.0).abs() <= 0.6,
            "main right splitter trench detected: chart.right={:.2} insp.left={:.2}",
            chart_r.right().0,
            insp_r.origin.x.0
        );
        assert!(
            (main_hl_r.right().0 - det_hl_r.origin.x.0).abs() <= 0.6
                || ((out_r.right().0 + 1.0) - det_r.origin.x.0).abs() <= 0.6,
            "T-junction between main vertical hairline and detail hairline must be flush"
        );
        h.hover(
            main_spl_r.origin.x.0 + main_spl_r.size.width.0 * 0.5,
            main_spl_r.origin.y.0 + main_spl_r.size.height.0 * 0.5,
        );
    }
    h.pump_until_idle(25);
    assert!(colors_close(
        effective_node_fill(
            h.window(),
            pm_widget(&h, &h.primary_pane)
                .subpanel()
                .expect("sub")
                .splitter_hairline()
        ),
        theme.palette.accent
    ));

    h.click_text("Rules");
    h.pump_until_idle(25);
    assert_node_hidden(
        h.window(),
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .expect("sub")
            .detail_splitter(),
        "detail splitter on Rules tab",
    );
    h.click_a11y(accesskit::Role::Button, "Collapse sub-panel");
    h.pump_until_idle(25);
    assert_node_hidden(
        h.window(),
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .expect("sub")
            .splitter(),
        "main splitter when subpanel collapsed",
    );
    h.click_a11y(accesskit::Role::Button, "Expand sub-panel");
    h.pump_until_idle(20);
    h.click_text("Outcomes");
    h.pump_until_idle(20);

    h.resize(1000.0, 440.0);
    h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&h, &h.primary_pane).detail_host_mode(),
        DetailHostMode::Hidden
    );
    click_outcome_row_by_label(&mut h, "Alpha Candidate");
    h.pump_until_idle(25);
    assert!(h.window().has_open_modal());
    {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let panel_r =
            node_effective_screen_rect(h.window(), sub.detail_modal_panel().expect("modal panel"))
                .expect("modal panel rect");
        let modal_det = sub.active_detail().expect("modal detail");
        let tab_bar_r = node_effective_screen_rect(h.window(), modal_det.tab_bar_root())
            .expect("modal tab bar rect");
        let det_root_r =
            node_effective_screen_rect(h.window(), modal_det.root()).expect("modal detail root");
        assert!(
            (tab_bar_r.origin.x.0 - panel_r.origin.x.0).abs() <= 2.0
                && (panel_r.right().0 - tab_bar_r.right().0).abs() <= 2.0,
            "ModalShell::flush_body must eliminate 12px horizontal double padding: tab_bar={tab_bar_r:?} panel={panel_r:?}"
        );
        assert!(
            (panel_r.bottom().0 - det_root_r.bottom().0).abs() <= 2.5,
            "ModalDetailDom must eliminate 24px bottom dead gap: det_bottom={:.1} panel_bottom={:.1}",
            det_root_r.bottom().0,
            panel_r.bottom().0
        );
    }
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(30);
    h.assert_rendered_text_integrity();
}

#[test]
fn r3_d1_bars_8px_bare_text_and_unified_tabbar_scroll() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-d1-bars",
        "Unified TabBar And 8px Bare Text Event",
        &[
            ("tb-1", "Outcome Alpha", 0.56, "macro"),
            ("tb-2", "Outcome Beta", 0.44, "macro"),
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
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("tb-1")),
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

    {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        assert_tab_items_have_8px_padding(h.window(), sub.primary_tab_header(), "Primary TabBar");
        assert_tab_items_have_8px_padding(h.window(), det.tab_bar_root(), "Detail TabBar");
        assert_bar_geometry(
            h.window(),
            sub.primary_tab_header(),
            33.0,
            4.0,
            true,
            "Primary tab bar outer",
        );
        assert_bar_geometry(
            h.window(),
            det.tab_bar_root(),
            33.0,
            4.0,
            true,
            "Detail tab bar outer",
        );
        let det_hdr = det.header_root().expect("detail header");
        assert_bar_geometry(h.window(), det_hdr, 33.0, 8.0, true, "Detail header");
        let bv = det.book().expect("book view");
        assert_bar_geometry(h.window(), bv.ctrl_bar_root(), 33.0, 4.0, true, "Book ctrl");
        assert_bar_geometry(h.window(), bv.slip_bar_root(), 25.0, 4.0, true, "Book slip");
    }

    h.click_text("Depth");
    h.pump_until_idle(20);
    assert_bar_geometry(
        h.window(),
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.depth())
            .expect("depth")
            .kpi_bar_root(),
        33.0,
        8.0,
        true,
        "Depth kpi_row",
    );

    h.click_text("Trades");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
    });
    h.pump_until_idle(20);
    assert_bar_geometry(
        h.window(),
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades")
            .flow_bar_root(),
        23.0,
        8.0,
        true,
        "Trades flow_row",
    );

    h.click_text("Order Book");
    h.pump_until_idle(20);
    let (det_spl, bodies_host, det_slot, leg_slot, tab_bar_root) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        (
            sub.detail_splitter(),
            sub.bodies_host(),
            sub.detail_inline_slot(),
            det.leg_control_slot(),
            det.tab_bar_root(),
        )
    };
    let spl_r = node_effective_screen_rect(h.window(), det_spl).expect("det_spl overlay");
    let body_r = h.rect_of(bodies_host);
    let right_edge = body_r.origin.x.0 + body_r.size.width.0;
    let cy = spl_r.origin.y.0 + spl_r.size.height.0 * 0.5;
    let target_x = right_edge - 280.0 - 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(spl_r.origin.x.0 + spl_r.size.width.0 * 0.5), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(target_x), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(target_x), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(25);
    assert!((h.rect_of(det_slot).size.width.0 - 280.0).abs() <= 2.0);

    let samples = h.headless.inspect_rendered_texts(h.win);
    for leg_lbl in ["Yes", "No"] {
        let s = samples
            .iter()
            .find(|s| s.text == leg_lbl && is_descendant_of(h.window(), s.id, leg_slot))
            .unwrap_or_else(|| panic!("missing {leg_lbl} sample inside leg_control_slot at 280px"));
        assert_sample_unclipped_untruncated(s, "280px detail Yes/No segmented control");
    }

    let tab_bar_row = h.window().children(tab_bar_root)[0];
    let tab_bar_wrap = h.window().children(tab_bar_row)[0];
    let wrap_r = node_effective_screen_rect(h.window(), tab_bar_wrap).expect("tab_bar_wrap rect");
    let tab_list = h.window().children(tab_bar_wrap)[0];
    let tab_list_r = h.rect_of(tab_list);
    assert!(
        tab_list_r.size.width.0 > wrap_r.size.width.0 + 4.0,
        "at 280px width, fit_content Detail TabBar must overflow horizontally for scroll rather than squashing tabs: list={:.1} wrap={:.1}",
        tab_list_r.size.width.0,
        wrap_r.size.width.0
    );
    h.wheel_px(
        wrap_r.origin.x.0 + wrap_r.size.width.0 * 0.5,
        wrap_r.origin.y.0 + wrap_r.size.height.0 * 0.5,
        160.0,
        0.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(20);
    let trades_tab = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Tab)
                && n.a11y_label.as_deref() == Some("Trades")
                && is_descendant_of(h.window(), n.id, tab_bar_root)
        })
        .expect("Trades tab");
    let trades_tab_r =
        node_effective_screen_rect(h.window(), trades_tab.id).expect("Trades tab visible");
    assert!(
        trades_tab_r.right().0 <= wrap_r.right().0 + 1.5,
        "scrolling Detail TabBar horizontally must bring Trades tab cleanly into view: tab={trades_tab_r:?} wrap={wrap_r:?}"
    );

    h.resize(420.0, 480.0);
    h.pump_until_idle(25);
    assert_tab_items_have_8px_padding(
        h.window(),
        pm_widget(&h, &h.primary_pane)
            .subpanel()
            .expect("sub")
            .narrow_bar_slot(),
        "Narrow TabBar",
    );
}

#[test]
fn r3_d2_main_legend_33px_148px_chip_tight_truncation_and_tooltip() {
    let hub = MockPredictionHub::new();
    let long_name = "Federal Reserve Hike 25 bps or No Change Before December Meeting";
    let short_name = "Cut";
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-d2-legend",
        "Legend 33px Tight Truncation Event",
        &[
            ("lg-long", long_name, 0.62, "macro"),
            ("lg-short", short_name, 0.38, "macro"),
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
                split_ratio: 0.62,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1280.0), px(720.0)),
    );
    wait_monitor_ready(&mut h);

    let (legend_bar, chips, prim_hdr) = {
        let w = pm_widget(&h, &h.primary_pane);
        let cs = w.chart_surface().expect("main chart");
        let sub = w.subpanel().expect("subpanel");
        (
            cs.legend_bar_node(),
            cs.legend_chip_nodes(),
            sub.primary_tab_header(),
        )
    };
    assert_eq!(chips.len(), 2);
    assert_bar_geometry(h.window(), legend_bar, 33.0, 4.0, true, "Main legend 33px");

    let legend_r = h.rect_of(legend_bar);
    let prim_r = h.rect_of(prim_hdr);
    assert!(
        (legend_r.bottom().0 - prim_r.bottom().0).abs() <= 0.6,
        "Main legend bottom divider must align flush with right SubPanel primary tab divider: legend={:.2} prim={:.2}",
        legend_r.bottom().0,
        prim_r.bottom().0
    );

    let long_chip = chips[0];
    let short_chip = chips[1];
    let long_chip_r = h.rect_of(long_chip);
    assert!(
        (long_chip_r.size.height.0 - 24.0).abs() <= 0.5,
        "Main legend chip height must be 24px, got {:.2}",
        long_chip_r.size.height.0
    );
    let top_gap = long_chip_r.origin.y.0 - legend_r.origin.y.0;
    let bot_gap = (legend_r.bottom().0 - 1.0) - long_chip_r.bottom().0;
    assert!(
        (top_gap - 4.0).abs() <= 0.8 && (bot_gap - 4.0).abs() <= 0.8,
        "Main legend chip must be vertically centered 4px/4px inside 32px row: top={top_gap:.2} bot={bot_gap:.2}"
    );

    let long_children = h.window().children(long_chip);
    assert_eq!(long_children.len(), 3);
    let long_lbl_r = h.rect_of(long_children[1]);
    let long_val_r = h.rect_of(long_children[2]);
    assert!(
        long_lbl_r.size.width.0 > 115.0 && long_lbl_r.size.width.0 <= 148.6,
        "long legend label width {:.2} must use widened 148px cap without Taffy inflation",
        long_lbl_r.size.width.0
    );
    assert!(
        (long_val_r.origin.x.0 - long_lbl_r.right().0) <= 6.0,
        "long legend chip must have zero dead trailing gap before value: lbl_right={:.2} val_left={:.2}",
        long_lbl_r.right().0,
        long_val_r.origin.x.0
    );
    assert!(
        long_chip_r.size.width.0 <= 220.0,
        "long legend chip must not suffer ~224px tail inflation: got {:.1}",
        long_chip_r.size.width.0
    );

    let short_children = h.window().children(short_chip);
    let short_lbl_r = h.rect_of(short_children[1]);
    assert!(
        short_lbl_r.size.width.0 < 40.0,
        "short legend label must stay tight to glyph width, got {:.2}",
        short_lbl_r.size.width.0
    );

    let long_tip = h
        .window()
        .resolve_tooltip(long_chip)
        .expect("truncated long chip must resolve full-name tooltip");
    assert_eq!(long_tip.text.as_str(), long_name);
    assert!(
        h.window().resolve_tooltip(short_chip).is_none(),
        "untruncated short chip must not resolve truncation tooltip"
    );

    h.hover_node(long_chip);
    h.pump_frames(45, 16.6);
    assert!(
        h.window()
            .active_tooltip()
            .is_some_and(|(anchor, _)| anchor == long_chip),
        "hovering truncated legend chip must show live tooltip anchored to chip"
    );
    h.hover(4.0, 4.0);
    h.pump_until_idle(20);

    for dpr in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
        h.headless.resize_window(
            h.win,
            LogicalSize::new(px(320.0), px(260.0)),
            ScaleFactor::new(dpr),
        );
        h.pump_until_idle(25);
        let cs = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("main chart");
        let compact_leg_r = h.rect_of(cs.legend_bar_node());
        assert!(
            (compact_leg_r.size.height.0 - 23.0).abs() <= 1.0,
            "320x260 @ {dpr}x DPR must adapt Main legend to 23px (22+1), got {:.2}",
            compact_leg_r.size.height.0
        );
        let plot_h = h.rect_of(cs.plot_host()).size.height.0 - 8.0;
        assert!(
            plot_h >= 80.0,
            "320x260 @ {dpr}x DPR must preserve plot_h >= 80.0 (got {plot_h:.2})"
        );
        h.assert_rendered_text_integrity();
    }
}

#[test]
fn r3_d3_ai_translate_lazy_load_defer_revert_cancel_and_generation() {
    assert_eq!(TRANSLATION_BATCH_TIMEOUT, Duration::from_secs(20));

    let hub = MockPredictionHub::new();
    let mut cards = make_scanner_cards(36, BASE_NOW_MS);
    for (i, c) in cards.iter_mut().enumerate() {
        c.event.route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
        c.event.event_id = format_smolstr!("r3-tr-{i:02}");
        c.title = format_smolstr!("Scanner Lazy Row {i:02}");
        c.volume_24h = Some(Decimal::new((100_000 - i * 1_000) as i64, 0));
    }
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: cards,
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "r3-tr-mon",
        "Lazy AI Monitor Event",
        &[
            ("m-1", "Outcome Alpha", 0.55, "macro"),
            ("m-2", "Outcome Beta", 0.45, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let (ev, _) = seed_full_event(&hub, detail, BASE_NOW_MS, false);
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
        Arc::clone(&hub),
        Arc::clone(&clock),
        Some(Arc::clone(&translator)),
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    wait_monitor_ready(&mut h);

    assert_eq!(
        translator.ensure_model_loaded_calls(),
        0,
        "idle startup in Standby must never eagerly load GGUF model"
    );
    assert_eq!(translator.call_count(), 0);

    h.click_a11y(accesskit::Role::Button, "Translate");
    h.pump_until_idle(20);
    assert_eq!(
        translator.ensure_model_loaded_calls(),
        0,
        "Locale::En must not trigger ensure_model_loaded"
    );
    assert_eq!(translator.call_count(), 0);
    assert!(h.spy.toasts().is_empty());
    h.click_a11y(accesskit::Role::Button, "Translate");
    h.pump_until_idle(20);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    assert_eq!(translator.ensure_model_loaded_calls(), 0);

    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_frames(6, 16.6);
    assert_eq!(
        translator.ensure_model_loaded_calls(),
        1,
        "Standby first user click must trigger lazy ensure_model_loaded"
    );
    assert_eq!(translator.call_count(), 0);
    assert!(
        h.spy.toasts().is_empty(),
        "Standby -> Loading must NOT pop false 'select a translation model' toast"
    );
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled,
        "toggle must remain ON while model is loading"
    );
    assert!(
        h.window().has_active_animations(),
        "translate button must display active spinner while model is loading"
    );

    let (mut items_rx, res_tx) = translator.gate_next_batch();
    translator.set_mode(MockTranslatorMode::Ready);
    h.pump_until(Duration::from_secs(3), |_| items_rx.try_recv().is_ok());
    assert_eq!(translator.call_count(), 1);

    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_until(Duration::from_secs(2), |_| res_tx.is_closed());
    h.pump_until_idle(25);
    assert!(
        !pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled
    );
    assert!(
        pm_widget(&h, &h.primary_pane).translations().is_empty(),
        "cancelling in-flight translation must leave zero stale translated entries"
    );

    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("译:Lazy AI Monitor Event"))
    });
    h.pump_until_idle(20);

    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_until_idle(20);

    translator.set_mode(MockTranslatorMode::ModelFileMissing);
    h.pump_until_idle(15);
    let toasts_before_missing = h.spy.toasts().len();
    let ensure_before_missing = translator.ensure_model_loaded_calls();
    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_until_idle(20);
    assert_eq!(
        translator.ensure_model_loaded_calls(),
        ensure_before_missing + 1,
        "user click on ModelFileMissing must retry ensure_model_loaded"
    );
    assert_eq!(h.spy.toasts().len(), toasts_before_missing + 1);
    assert!(
        !pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled
    );

    translator.set_mode(MockTranslatorMode::Standby);
    h.pump_until_idle(15);
    let toasts_before_fail = h.spy.toasts().len();
    h.click_a11y(accesskit::Role::Button, "翻译");
    h.pump_frames(4, 16.6);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled
    );
    translator.set_mode(MockTranslatorMode::LoadFailed);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.spy.toasts().len() > toasts_before_fail
    });
    h.pump_until_idle(20);
    assert!(
        !pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .ai_translate_enabled,
        "async LoadFailed while waiting must auto-revert toggle and notify once"
    );
    let toasts_after_fail = h.spy.toasts().len();
    h.pump_frames(20, 16.6);
    assert_eq!(
        h.spy.toasts().len(),
        toasts_after_fail,
        "failed state must not spam repeated toasts"
    );

    let timeout_translator = MockTranslator::new(MockTranslatorMode::Failed(SmolStr::new_static(
        "translation timed out",
    )));
    let mut h_scan = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            None,
            PredictionMarketTabConfig {
                mode: WidgetMode::Scanner,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        Some(Arc::clone(&timeout_translator)),
        None,
        LogicalSize::new(px(1200.0), px(420.0)),
    );
    wait_scanner_ready(&mut h_scan, 36);
    h_scan.set_language(Locale::ZhCn);
    h_scan.pump_until_idle(20);
    h_scan.click_a11y(accesskit::Role::Button, "翻译");
    h_scan.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    h_scan.pump_until_idle(20);
    assert!(
        !pm_widget(&h_scan, &h_scan.primary_pane)
            .active_tab_config()
            .expect("cfg")
            .scanner
            .ai_translate_enabled,
        "translation timeout error must auto-revert scanner toggle"
    );

    let scan_translator = MockTranslator::new(MockTranslatorMode::Ready);
    let mut h_vis = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            None,
            PredictionMarketTabConfig {
                mode: WidgetMode::Scanner,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
        clock,
        Some(Arc::clone(&scan_translator)),
        None,
        LogicalSize::new(px(1200.0), px(420.0)),
    );
    wait_scanner_ready(&mut h_vis, 36);
    h_vis.set_language(Locale::ZhCn);
    h_vis.pump_until_idle(20);

    let list_r = h_vis.rect_of(
        pm_widget(&h_vis, &h_vis.primary_pane)
            .scanner_view()
            .expect("sv")
            .list_slot(),
    );
    for _ in 0..8 {
        h_vis.wheel_px(
            list_r.origin.x.0 + list_r.size.width.0 * 0.5,
            list_r.origin.y.0 + list_r.size.height.0 * 0.5,
            0.0,
            160.0,
            Modifiers::empty(),
        );
    }
    h_vis.pump_until_idle(60);
    let vis_range = pm_widget(&h_vis, &h_vis.primary_pane)
        .scanner_view()
        .expect("sv")
        .visible_row_range(h_vis.window(), 36);
    assert!(
        vis_range.start >= 5,
        "expected scrolled scanner visible start >= 5, got {vis_range:?}"
    );
    let expected_first_key = format_smolstr!(
        "ev:{}",
        pm_widget(&h_vis, &h_vis.primary_pane)
            .scanner()
            .visible_entry(vis_range.start)
            .expect("visible start entry")
            .card
            .event
            .event_id
    );

    h_vis.click_a11y(accesskit::Role::Button, "翻译");
    h_vis.pump_until(Duration::from_secs(3), |_| {
        !scan_translator.recorded_batches().is_empty()
    });
    let first_batch = &scan_translator.recorded_batches()[0];
    assert_eq!(
        first_batch.first(),
        Some(&expected_first_key),
        "scanner translation must prioritize visible_row_range first: got {first_batch:?}"
    );
}

#[test]
fn r3_d4_book_horizontal_splitter_drag_zero_frame_sync_column_reverse_snap_bar() {
    let hub = MockPredictionHub::new();
    let specs: Vec<(String, String)> = (0..12)
        .map(|i| (format!("bk-{i:02}"), format!("Outcome {i:02}")))
        .collect();
    let spec_refs: Vec<(&str, &str, f64, &str)> = specs
        .iter()
        .enumerate()
        .map(|(i, (id, lbl))| (id.as_str(), lbl.as_str(), 0.55 - (i as f64) * 0.03, "macro"))
        .collect();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-d4-book-drag",
        "Zero-Frame Book Drag Sync Event",
        &spec_refs,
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
                split_ratio: 0.36,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("bk-00")),
                detail_tab: DetailTab::Book,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub,
        clock,
        None,
        None,
        LogicalSize::new(px(1400.0), px(960.0)),
    );
    wait_monitor_ready(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .asks
            .is_empty()
            && pm_widget(harness, &harness.primary_pane).detail_host_mode()
                == DetailHostMode::DockRight
    });
    h.pump_until_idle(30);

    let (det_spl, main_spl, bodies_host, det_dock_btn) = {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        (
            sub.detail_splitter(),
            sub.splitter(),
            sub.bodies_host(),
            det.dock_toggle_button_node().expect("det dock btn"),
        )
    };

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

    for (step, target_w) in [
        310.0f32, 360.0, 420.0, 500.0, 590.0, 640.0, 520.0, 400.0, 340.0, 460.0,
    ]
    .into_iter()
    .enumerate()
    {
        let x = right_edge - target_w - 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
        let w = pm_widget(&h, &h.primary_pane);
        let bv = w.subpanel().and_then(|s| s.book()).expect("book view");
        let bid_slot_r = h.rect_of(bv.bids_slot());
        let ask_slot_r = h.rect_of(bv.asks_slot());
        let (bid_bar, _) = bv.side_bar_and_row(false, 0).expect("bid 0");
        let (ask_bar, _) = bv.side_bar_and_row(true, 0).expect("ask 0");
        let bid_bar_r = node_effective_screen_rect(h.window(), bid_bar).expect("bid bar rect");
        let ask_bar_r = node_effective_screen_rect(h.window(), ask_bar).expect("ask bar rect");
        assert!(
            (bid_bar_r.right().0 - bid_slot_r.right().0).abs() <= 1.5
                && (ask_bar_r.right().0 - ask_slot_r.right().0).abs() <= 1.5,
            "step {step} width={target_w}: depth bars must align on the EXACT SAME frame (0-frame lag): bid_bar={bid_bar_r:?} slot={bid_slot_r:?}"
        );
        let expected_bid_w =
            (bid_slot_r.size.width.0 * w.book_snapshot().bids[0].depth_ratio).max(2.0);
        assert!(
            (bid_bar_r.size.width.0 - expected_bid_w).abs() <= 2.5,
            "step {step}: snap_bar width {:.2} != expected {expected_bid_w:.2} on same frame",
            bid_bar_r.size.width.0
        );
        assert!(
            !h.window().has_active_animations_for(bid_bar)
                && !h.window().has_active_animations_for(ask_bar),
            "step {step}: snap_bar must cancel 300ms depth spring during splitter drag"
        );
    }
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(right_edge - 460.0 - 0.5), px(cy)),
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
    for (step, target_h) in [240.0f32, 340.0, 420.0, 260.0, 380.0, 220.0]
        .into_iter()
        .enumerate()
    {
        let y = bottom_edge - target_h - 0.5;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(bx), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        let mid_r = h.rect_of(bv.mid_bar());
        let (_, ask0_row) = bv.side_bar_and_row(true, 0).expect("ask 0 row");
        let (_, bid0_row) = bv.side_bar_and_row(false, 0).expect("bid 0 row");
        let ask0_r = h.visual_rect_of(ask0_row);
        let bid0_r = h.visual_rect_of(bid0_row);
        assert!(
            (mid_r.origin.y.0 - ask0_r.bottom().0).abs() <= 2.5,
            "vertical drag step {step} (h={target_h}): column_reverse ask0 must stay glued above mid_bar: ask0_bot={:.2} mid_top={:.2}",
            ask0_r.bottom().0,
            mid_r.origin.y.0
        );
        assert!(
            (bid0_r.origin.y.0 - mid_r.bottom().0).abs() <= 2.5,
            "vertical drag step {step} (h={target_h}): bid0 must stay glued below mid_bar: bid0_top={:.2} mid_bot={:.2}",
            bid0_r.origin.y.0,
            mid_r.bottom().0
        );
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

    let main_spl_r = node_effective_screen_rect(h.window(), main_spl).expect("main splitter");
    let mx = main_spl_r.origin.x.0 + main_spl_r.size.width.0 * 0.5;
    let my = main_spl_r.origin.y.0 + main_spl_r.size.height.0 * 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(mx), px(my)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(mx), px(my + 60.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(mx), px(my + 60.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    {
        let sub = pm_widget(&h, &h.primary_pane).subpanel().expect("subpanel");
        let (out_bar, out_row) = sub
            .outcomes()
            .and_then(|o| o.first_bar_and_row())
            .expect("outcome row 0");
        let out_bar_r = node_effective_screen_rect(h.window(), out_bar).expect("out bar rect");
        let out_row_r = h.visual_rect_of(out_row);
        assert!(
            (out_bar_r.origin.y.0 - out_row_r.origin.y.0).abs() <= 2.5,
            "main splitter translation must sync Outcomes bar prev_rect: bar={out_bar_r:?} row={out_row_r:?}"
        );
        let bv = sub.book().expect("book");
        let (bid_bar, bid_row) = bv.side_bar_and_row(false, 0).expect("bid 0");
        let bid_bar_r = node_effective_screen_rect(h.window(), bid_bar).expect("bid bar rect");
        let bid_row_r = h.visual_rect_of(bid_row);
        assert!(
            (bid_bar_r.origin.y.0 - bid_row_r.origin.y.0).abs() <= 2.5,
            "main splitter translation must sync Book bar prev_rect: bar={bid_bar_r:?} row={bid_row_r:?}"
        );
    }

    h.click_text("Trades");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
    });
    h.pump_until_idle(20);
    let main_spl_r2 = node_effective_screen_rect(h.window(), main_spl).expect("main splitter 2");
    let my2 = main_spl_r2.origin.y.0 + main_spl_r2.size.height.0 * 0.5;
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(mx), px(my2)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(mx), px(my2 - 48.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(mx), px(my2 - 48.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    if let Some((w_bar, w_row)) = pm_widget(&h, &h.primary_pane)
        .subpanel()
        .and_then(|s| s.trades())
        .and_then(|t| t.first_whale_bar_and_row())
    {
        let wb_r = node_effective_screen_rect(h.window(), w_bar).expect("whale bar rect");
        let wr_r = h.visual_rect_of(w_row);
        assert!(
            (wb_r.origin.y.0 - wr_r.origin.y.0).abs() <= 2.5,
            "main splitter translation must sync Trades whale bar prev_rect: bar={wb_r:?} row={wr_r:?}"
        );
    }
    h.assert_rendered_text_integrity();
}

#[test]
fn r3_d5_d6_pane_connecting_loading_failed_and_pane_header_clickable() {
    let hub = MockPredictionHub::new();
    hub.set_venue_state(VenueId::Polymarket, VenueLoadState::Loading);
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: make_scanner_cards(6, BASE_NOW_MS),
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-d5-pane",
        "Pane Lifecycle States Event",
        &[("p1", "Primary Option", 0.54, "macro")],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let legs: Vec<_> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    let series = make_series_for_range(&legs, PredictionRange::All, 32, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev.clone()),
                detail_dismissed_by_user: true,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    h.pump_frames(6, 16.6);
    {
        let loaders = all_visible_brand_loaders(h.window());
        assert_eq!(
            loaders.len(),
            1,
            "VenueLoadState::Loading must show 36px Connecting BrandLoader"
        );
        assert!(
            (loaders[0].width - 36.0).abs() <= 0.6 && (loaders[0].height - 36.0).abs() <= 0.6,
            "Connecting loader must be 36px, got {:.1}x{:.1}",
            loaders[0].width,
            loaders[0].height
        );
        assert_contains_text(h.window(), "Connecting");
        assert_node_hidden(
            h.window(),
            pm_widget(&h, &h.primary_pane).toolbar_node(),
            "toolbar during Connecting",
        );
    }

    let detail_tx = hub.gate_event_detail_response();
    hub.set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    h.host.venue_states.sync_from_directory(hub.as_ref());
    h.pump_frames(6, 16.6);
    {
        let loaders = all_visible_brand_loaders(h.window());
        assert_eq!(
            loaders.len(),
            1,
            "event_detail == None must show pure 36px Pane BrandLoader"
        );
        assert!((loaders[0].width - 36.0).abs() <= 0.6 && (loaders[0].height - 36.0).abs() <= 0.6);
        assert_not_contains_text(h.window(), "Connecting");
        assert_node_hidden(
            h.window(),
            pm_widget(&h, &h.primary_pane).toolbar_node(),
            "toolbar during Pane Loading",
        );
    }

    h.click_a11y(accesskit::Role::Button, "Add instrument tab");
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane).tabs().tab_count() == 2
            && pm_widget(harness, &harness.primary_pane)
                .active_tab_config()
                .map(|c| c.mode)
                == Some(WidgetMode::Scanner)
    });
    let detail_tx2 = hub.gate_event_detail_response();
    let labels = pm_widget(&h, &h.primary_pane).tab_labels(&h.host);
    h.click_a11y(accesskit::Role::Tab, labels[0].as_str());
    h.pump_frames(6, 16.6);
    assert_eq!(
        pm_widget(&h, &h.primary_pane)
            .active_tab_config()
            .map(|c| c.mode),
        Some(WidgetMode::Monitor)
    );
    assert_eq!(all_visible_brand_loaders(h.window()).len(), 1);

    let _ = detail_tx.send(Err(MarketError::RateLimited));
    let _ = detail_tx2.send(Err(MarketError::RateLimited));
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t == "Retry")
    });
    h.pump_until_idle(20);
    assert!(all_visible_brand_loaders(h.window()).is_empty());

    hub.set_event_detail(detail.clone());
    h.click_text("Retry");
    wait_monitor_ready(&mut h);
    assert!(all_visible_brand_loaders(h.window()).is_empty());
    assert!(
        node_effective_screen_rect(h.window(), pm_widget(&h, &h.primary_pane).toolbar_node())
            .is_some()
    );
    drop(h);

    let hub2 = MockPredictionHub::new();
    hub2.set_event_detail(detail);
    hub2.queue_series_response(0, Err(MarketError::RateLimited));
    hub2.queue_series_response(
        0,
        Ok(make_series_for_range(
            &legs,
            PredictionRange::All,
            32,
            BASE_NOW_MS,
            false,
        )),
    );
    let mut h2 = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev),
                detail_dismissed_by_user: true,
                subpanel_open: false,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub2),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    h2.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some()
            && harness.visible_texts().iter().any(|t| t == "Retry")
    });
    h2.pump_until_idle(20);
    let detail_rpcs_before = hub2.rpc_counts().event_detail;
    assert!(
        node_effective_screen_rect(h2.window(), pm_widget(&h2, &h2.primary_pane).toolbar_node())
            .is_some()
    );
    h2.click_text("Retry");
    h2.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .viewport()
            .has_data
    });
    assert_eq!(
        hub2.rpc_counts().event_detail,
        detail_rpcs_before,
        "ChartRetry(Main) when event_detail exists must only refetch series, not blank pane or refetch EventDetail"
    );
    assert!(
        node_effective_screen_rect(h2.window(), pm_widget(&h2, &h2.primary_pane).toolbar_node())
            .is_some()
    );
}

#[test]
fn r3_d6_scanner_loading_32px_manual_refresh_spinner_and_all_failed_retry() {
    let hub = MockPredictionHub::new();
    let ev_tx1 = hub.gate_events_response(Some(VenueId::Polymarket));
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
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    h.pump_frames(6, 16.6);
    {
        let sv = pm_widget(&h, &h.primary_pane)
            .scanner_view()
            .expect("scanner view");
        assert_pure_brand_loader_in(h.window(), sv.root(), 32.0, "scanner cold loading");
        assert_not_contains_text(h.window(), "Loading prediction events");
    }

    let _ = ev_tx1.send(Err(MarketError::RateLimited));
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Failed to load prediction events"))
            && harness.visible_texts().iter().any(|t| t == "Retry")
    });
    h.pump_until_idle(20);
    assert!(all_visible_brand_loaders(h.window()).is_empty());

    let ev_tx2 = hub.gate_events_response(Some(VenueId::Polymarket));
    h.click_text("Retry");
    h.pump_frames(4, 16.6);
    {
        let sv = pm_widget(&h, &h.primary_pane)
            .scanner_view()
            .expect("scanner view");
        assert_pure_brand_loader_in(h.window(), sv.root(), 32.0, "scanner retry loading");
    }

    let mut cards = make_scanner_cards(18, BASE_NOW_MS);
    for (i, c) in cards.iter_mut().enumerate() {
        c.event.route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
        c.event.event_id = format_smolstr!("sc-r3-{i:02}");
    }
    let page = PredictionEventsPage {
        events: cards,
        categories: Vec::new(),
        next_cursor: None,
    };
    hub.set_scanner_page(VenueId::Polymarket, page.clone());
    let _ = ev_tx2.send(Ok(page.clone()));
    wait_scanner_ready(&mut h, 18);
    assert!(all_visible_brand_loaders(h.window()).is_empty());
    assert!(!h.window().has_active_animations());

    let ev_tx3 = hub.gate_events_response(Some(VenueId::Polymarket));
    h.click_a11y(accesskit::Role::Button, "Refresh now");
    h.pump_frames(5, 16.6);
    assert!(
        all_visible_brand_loaders(h.window()).is_empty(),
        "manual refresh with existing rows must NOT replace rows with full-area BrandLoader"
    );
    assert!(
        pm_widget(&h, &h.primary_pane).scanner().visible_len() == 18,
        "existing scanner rows must stay visible during manual refresh"
    );
    assert!(
        h.window().has_active_animations(),
        "manual refresh with existing rows must spin refresh button 12px Spinner"
    );

    let _ = ev_tx3.send(Ok(page));
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.window().has_active_animations()
    });
    h.pump_until_idle(25);
    h.assert_rendered_text_integrity();
}

#[test]
fn r3_d6_charts_range_guard_frame1_zero_size_distribution_and_dual_leg_gating() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-d6-charts",
        "Charts Guard And Dual-Leg Gating Event",
        &[
            ("c1", "Option Alpha", 0.56, "macro"),
            ("c2", "Option Beta", 0.44, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let c1_yes = detail.markets[0].legs[0].leg.clone();
    let c1_no = detail.markets[0].legs[1].leg.clone();
    let c2_yes = detail.markets[1].legs[0].leg.clone();
    let c2_no = detail.markets[1].legs[1].leg.clone();
    hub.set_event_detail(detail);

    let all_main_series = make_series_for_range(
        &[c1_yes.clone(), c2_yes.clone()],
        PredictionRange::All,
        48,
        BASE_NOW_MS,
        false,
    );
    let tx_main_all = hub.gate_series_response(Some(PredictionRange::All));
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let mut h = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(ev.clone()),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_dismissed_by_user: true,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some()
    });
    {
        let cs = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("main chart");
        assert_pure_brand_loader_in(
            h.window(),
            cs.root(),
            32.0,
            "frame-1 main chart zero-size loading guard",
        );
        assert_node_hidden(
            h.window(),
            cs.right_axis_col(),
            "frame-1 main y-axis hidden",
        );
        assert_node_hidden(h.window(), cs.x_bar_node(), "frame-1 main x-bar hidden");
    }

    let _ = tx_main_all.send(Ok(all_main_series));
    wait_monitor_ready(&mut h);
    assert!(all_visible_brand_loaders(h.window()).is_empty());

    let tx_1d = hub.gate_series_response(Some(PredictionRange::Day1));
    let tx_7d = hub.gate_series_response(Some(PredictionRange::Week1));
    h.click_text("1D");
    h.pump_frames(4, 16.6);
    {
        let cs = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("main chart");
        assert_pure_brand_loader_in(h.window(), cs.root(), 32.0, "1D range loading");
    }
    h.click_text("1W");
    h.pump_until(Duration::from_secs(2), |_| tx_1d.is_closed());
    h.pump_frames(4, 16.6);
    {
        let cs = pm_widget(&h, &h.primary_pane)
            .chart_surface()
            .expect("main chart");
        assert_pure_brand_loader_in(h.window(), cs.root(), 32.0, "1W range still loading");
    }
    let w1_series = make_series_for_range(
        &[c1_yes.clone(), c2_yes],
        PredictionRange::Week1,
        48,
        BASE_NOW_MS,
        false,
    );
    let _ = tx_7d.send(Ok(w1_series));
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .viewport()
            .has_data
            && all_visible_brand_loaders(harness.window()).is_empty()
    });

    h.click_text("ALL");
    h.pump_until_idle(20);
    assert!(
        pm_widget(&h, &h.primary_pane)
            .series()
            .get(&c1_yes, PredictionRange::All)
            .is_some(),
        "c1 Yes leg must already be cached from Main chart"
    );
    assert!(
        pm_widget(&h, &h.primary_pane)
            .series()
            .get(&c1_no, PredictionRange::All)
            .is_none(),
        "c1 No leg must not be cached yet"
    );

    let tx_c1_no = hub.gate_series_response(Some(PredictionRange::All));
    click_outcome_row_by_label(&mut h, "Option Alpha");
    h.pump_frames(6, 16.6);
    {
        let det_cs = pm_widget(&h, &h.primary_pane)
            .detail_chart_surface()
            .expect("detail chart");
        assert_pure_brand_loader_in(
            h.window(),
            det_cs.root(),
            24.0,
            "dual-leg gating must hold Detail BrandLoader(24px) while No leg is pending",
        );
        assert_node_hidden(
            h.window(),
            det_cs.legend_bar_node(),
            "dual-leg gating hides legend until both legs resolve",
        );
    }
    let c1_no_series =
        make_series_for_range(&[c1_no], PredictionRange::All, 48, BASE_NOW_MS, false);
    let _ = tx_c1_no.send(Ok(c1_no_series));
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .detail_viewport()
            .has_data
            && all_visible_brand_loaders(harness.window()).is_empty()
    });

    let tx_c2_no = hub.gate_series_response(Some(PredictionRange::All));
    click_outcome_row_by_label(&mut h, "Option Beta");
    h.pump_frames(6, 16.6);
    {
        let det_cs = pm_widget(&h, &h.primary_pane)
            .detail_chart_surface()
            .expect("detail chart");
        assert_pure_brand_loader_in(
            h.window(),
            det_cs.root(),
            24.0,
            "c2 dual-leg gating holds BrandLoader(24px)",
        );
    }
    let _ = tx_c2_no.send(Err(MarketError::RateLimited));
    h.pump_until(Duration::from_secs(3), |harness| {
        all_visible_brand_loaders(harness.window()).is_empty()
    });
    let _ = c2_no;
    drop(h);

    let hub_dist = MockPredictionHub::new();
    let dist_detail = make_threshold_ladder_event("ev-r3-d6-dist", BASE_NOW_MS);
    let (dist_ev, _) = seed_full_event(&hub_dist, dist_detail.clone(), BASE_NOW_MS, false);
    let mut h_dist = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&dist_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(dist_ev),
                chart_mode: ChartMode::Distribution,
                subpanel_open: false,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub_dist),
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    h_dist.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some()
            && all_visible_brand_loaders(harness.window()).is_empty()
    });
    h_dist.pump_until_idle(25);
    assert_not_blank(&h_dist.readback());
    assert_no_zero_size_canvases(h_dist.window());

    let tx_dist_refetch = hub_dist.gate_event_detail_response();
    {
        let pane_id = h_dist.primary_pane.clone();
        let (window, reactive) = h_dist
            .headless
            .window_and_reactive_mut(h_dist.win)
            .expect("window");
        let theme = h_dist.host.current_theme(reactive);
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
            host: &h_dist.host,
            scope,
            pane_id: pane_id.clone(),
            instance_id: WidgetInstanceId::next(),
            surface: &mut surface,
            outbox: &mut outbox,
            missing_tab_policy: FollowMissingTabPolicy::PreviewSlot,
            detach_sink: DetachDragSink::default(),
            visible: true,
            follow_group: None,
        };
        let w = h_dist
            .manager
            .stage_mut()
            .pane_widget_mut::<PredictionMarketWidget>(&pane_id)
            .expect("widget");
        Widget::retry(w, &mut ctx);
    }
    h_dist.click_text("Trend");
    h_dist.pump_frames(2, 16.6);
    h_dist.click_text("Distribution");
    h_dist.pump_frames(4, 16.6);
    {
        let cs = pm_widget(&h_dist, &h_dist.primary_pane)
            .chart_surface()
            .expect("dist chart");
        assert_pure_brand_loader_in(
            h_dist.window(),
            cs.root(),
            32.0,
            "Distribution loading shows pure 32px BrandLoader",
        );
    }
    let _ = tx_dist_refetch.send(Ok(dist_detail));
    h_dist.pump_until(Duration::from_secs(3), |harness| {
        all_visible_brand_loaders(harness.window()).is_empty()
    });
    h_dist.pump_until_idle(20);
    assert_no_zero_size_canvases(h_dist.window());
}

#[test]
fn r3_d6_book_depth_trades_outcomes_rules_parity_and_retry() {
    let hub = MockPredictionHub::new();
    let detail = make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        "ev-r3-d6-parity",
        "Parity Verification Event",
        &[
            ("m-live", "Live Market", 0.55, "macro"),
            ("m-empty", "Empty Book Market", 0.25, "macro"),
            ("m-nobook", "NoOrderBook Market", 0.12, "macro"),
            ("m-err", "Error Market", 0.08, "macro"),
        ],
        Some(true),
        PredictionOracleStatus::Active,
        BASE_NOW_MS,
    );
    let ev = detail.event.clone();
    let live_yes = detail.markets[0].legs[0].leg.clone();
    let empty_yes = detail.markets[1].legs[0].leg.clone();
    let nobook_yes = detail.markets[2].legs[0].leg.clone();
    let err_yes = detail.markets[3].legs[0].leg.clone();
    let all_legs: Vec<_> = detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    hub.set_event_detail(detail);
    let series = make_series_for_range(&all_legs, PredictionRange::All, 32, BASE_NOW_MS, false);
    hub.set_series_default(ev.clone(), series.clone());
    hub.set_series_for_range(ev.clone(), PredictionRange::All, Ok(series));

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
    hub.set_book(err_yes.clone(), Err(MarketError::RateLimited));
    hub.set_trades(
        live_yes.clone(),
        Ok(make_trades(&live_yes, 16, BASE_NOW_MS, 0)),
    );
    hub.set_trades(empty_yes, Ok(Vec::new()));
    hub.set_trades(nobook_yes, Ok(Vec::new()));
    hub.set_trades(err_yes.clone(), Err(MarketError::RateLimited));

    let book_tx = hub.gate_book_response();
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
                detail_market_id: Some(SmolStr::new_static("m-live")),
                detail_tab: DetailTab::Book,
                ..PredictionMarketTabConfig::default()
            },
        ),
        Arc::clone(&hub),
        Arc::clone(&clock),
        None,
        None,
        LogicalSize::new(px(1400.0), px(900.0)),
    );
    h.pump_until(Duration::from_secs(3), |_| hub.active_book_streams() >= 1);
    h.pump_frames(4, 16.6);
    {
        let bv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        assert_pure_brand_loader_in(h.window(), bv.root(), 24.0, "Book initial loading");
        assert_not_contains_text(h.window(), "Order book is empty");
        assert_not_contains_text(h.window(), "No order book available");
    }

    h.click_a11y(accesskit::Role::Tab, "Depth");
    h.pump_frames(4, 16.6);
    {
        let dv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.depth())
            .expect("depth view");
        assert_pure_brand_loader_in(h.window(), dv.root(), 24.0, "Depth initial loading");
        assert_not_contains_text(h.window(), "Depth is empty");
        assert_not_contains_text(h.window(), "No depth data available");
    }

    for i in 1..=10i64 {
        hub.push_book_live(vec![
            PredictionOrderBookUpdate::TickSize {
                tick_size: Decimal::new(1, 2),
                timestamp: ts(BASE_NOW_MS + i * 50),
            },
            PredictionOrderBookUpdate::LastTrade {
                price: dec(0.55),
                timestamp: ts(BASE_NOW_MS + i * 50),
            },
        ]);
    }
    h.pump_frames(6, 16.6);
    {
        let dv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.depth())
            .expect("depth view");
        assert_pure_brand_loader_in(
            h.window(),
            dv.root(),
            24.0,
            "WS metadata storm must keep Depth in BrandLoader(24px)",
        );
    }

    let rest_book = make_book(
        live_yes.clone(),
        24,
        Decimal::new(1, 2),
        BASE_NOW_MS - 5_000,
    );
    hub.set_book(live_yes, Ok(rest_book.clone()));
    let _ = book_tx.send(Ok(rest_book));
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && all_visible_brand_loaders(harness.window()).is_empty()
    });
    assert_contains_text(h.window(), "Bid -2pp");

    click_outcome_row_by_label(&mut h, "Empty Book Market");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Depth is empty"))
    });
    h.click_a11y(accesskit::Role::Tab, "Order Book");
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Order book is empty");

    click_outcome_row_by_label(&mut h, "NoOrderBook Market");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No order book available for this market"))
    });
    h.click_a11y(accesskit::Role::Tab, "Depth");
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "No depth data available");

    click_outcome_row_by_label(&mut h, "Error Market");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Failed to load depth data"))
            && harness.visible_texts().iter().any(|t| t == "Retry")
    });
    h.click_a11y(accesskit::Role::Tab, "Order Book");
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Failed to load order book");

    hub.set_book(
        err_yes.clone(),
        Ok(make_book(
            err_yes.clone(),
            20,
            Decimal::new(1, 2),
            BASE_NOW_MS,
        )),
    );
    h.click_text("Retry");
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
    });
    h.pump_until_idle(20);

    let trades_empty_tx = hub.gate_trades_response();
    click_outcome_row_by_label(&mut h, "Empty Book Market");
    h.pump_until_idle(15);
    h.click_a11y(accesskit::Role::Tab, "Trades");
    h.pump_frames(5, 16.6);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert_pure_brand_loader_in(h.window(), tv.root(), 24.0, "Trades initial loading");
    }
    hub.push_trades_live(Vec::new());
    h.pump_frames(4, 16.6);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert_pure_brand_loader_in(
            h.window(),
            tv.root(),
            24.0,
            "empty TradesLive must keep BrandLoader(24px)",
        );
    }
    let _ = trades_empty_tx.send(Ok(Vec::new()));
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("No recent trades"))
            && all_visible_brand_loaders(harness.window()).is_empty()
    });

    click_outcome_row_by_label(&mut h, "Error Market");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Failed to load recent trades"))
            && harness.visible_texts().iter().any(|t| t == "Retry")
    });
    hub.set_trades(
        err_yes.clone(),
        Ok(make_trades(&err_yes, 16, BASE_NOW_MS, 0)),
    );
    let trades_retry_tx = hub.gate_trades_response();
    h.click_text("Retry");
    h.pump_frames(4, 16.6);
    {
        let tv = pm_widget(&h, &h.primary_pane)
            .subpanel()
            .and_then(|s| s.trades())
            .expect("trades view");
        assert_pure_brand_loader_in(h.window(), tv.root(), 24.0, "Trades retry loading");
    }
    let _ = trades_retry_tx.send(Ok(make_trades(&err_yes, 16, BASE_NOW_MS, 0)));
    h.pump_until(Duration::from_secs(3), |harness| {
        !pm_widget(harness, &harness.primary_pane)
            .trades()
            .is_empty()
            && all_visible_brand_loaders(harness.window()).is_empty()
    });

    let trades_before_close = hub.rpc_counts().trades;
    h.click_a11y(accesskit::Role::Button, "Close detail panel");
    h.pump_until_idle(20);
    click_outcome_row_by_label(&mut h, "Error Market");
    h.pump_until(Duration::from_secs(3), |harness| {
        hub.rpc_counts().trades > trades_before_close
            && !pm_widget(harness, &harness.primary_pane)
                .trades()
                .is_empty()
    });
    h.pump_until_idle(20);

    let hub_or = MockPredictionHub::new();
    let empty_or_ev = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new_static("ev-r3-empty-or"),
    };
    hub_or.set_event_detail(market_model::prediction::PredictionEventDetail {
        event: empty_or_ev.clone(),
        title: SmolStr::new_static("Empty Subpanel Event"),
        description: None,
        resolution_source: None,
        external_url: None,
        oracle_status: PredictionOracleStatus::Active,
        tags: Vec::new(),
        mutually_exclusive: None,
        volume: None,
        volume_24h: None,
        liquidity: None,
        open_interest: None,
        close_time: None,
        end_time: None,
        markets: Vec::new(),
    });
    let mut h_or = mount_single_pane(
        InstrumentTabsConfig::single_with_config(
            Some(event_selection(&empty_or_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(empty_or_ev),
                primary_tab: PrimarySubpanelTab::Outcomes,
                ..PredictionMarketTabConfig::default()
            },
        ),
        hub_or,
        clock,
        None,
        None,
        LogicalSize::new(px(1200.0), px(700.0)),
    );
    h_or.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .event_detail()
            .is_some()
    });
    h_or.pump_until_idle(20);
    assert_contains_text(h_or.window(), "No tradable outcomes in this event");
    h_or.click_text("Rules");
    h_or.pump_until_idle(20);
    assert_contains_text(h_or.window(), "No resolution rules provided.");
    assert!(all_visible_brand_loaders(h_or.window()).is_empty());
}
