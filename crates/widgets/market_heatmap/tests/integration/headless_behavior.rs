use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use i18n::{locale::Locale, translate::Translate};
use kytrix_model::calendar::MarketSessionKind;
use market_model::{
    error::VenueLoadState,
    instrument::{Instrument, InstrumentSelection},
    venue::{BINANCE_SPOT, LONGBRIDGE_US, OKX_SPOT, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use ui::{
    app::Window,
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::LayoutStyle,
    text::shaper::TextShaper,
    theme::{MarketColorScheme, ThemeConfig, ThemeSignal},
};
use widget::{
    contract::Widget as _,
    headless::assertions::{
        assert_contains_text, assert_no_visible_text_overlap, assert_not_contains_text, dom_nodes,
        find_node_by_a11y, find_node_by_text,
    },
    persistence::FollowGroup,
    services::{LanguageState, VenueHostRequest},
};
use widget_market_heatmap::{
    config::{
        AreaScaleMode, EquityColorMetric, EquityLayoutMode, EquitySizeMetric, MarketHeatmapConfig,
        MarketHeatmapTab, PerpColorMetric, PerpSizeMetric, PerpsTabConfig, RefreshCadence,
        SpotTabConfig, TileLimit, UsStocksTabConfig,
    },
    model::{EquityBuildOptions, HeatmapTiming, build_equity_scene},
    render::{BodySyncState, mount_body, sync_body},
    us_universe::UsUniverseKind,
    widget::MarketHeatmapWidget,
};

use crate::common::{
    FakeHeatmapRig, FakeMarketCalendar, build_multi_market_rig, count_title_truncation_violations,
    decode_saved_heatmap_config, default_test_timing, make_equity_snap, make_heatmap_harness,
    right_click, treemap_group_header_nodes, treemap_tile_nodes, us_equity_entry,
};

fn widget_ref(harness: &widget::headless::harness::WidgetHarness) -> &MarketHeatmapWidget {
    harness
        .manager
        .stage()
        .pane_widget_ref::<MarketHeatmapWidget>(&harness.primary_pane)
        .expect("market_heatmap widget")
}

#[test]
fn tab_switching_independent_state_zero_http_cached_switch_and_narrow_toolbar_collapse() {
    let rig = build_multi_market_rig(true, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        perps: PerpsTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "ADA")
    });
    assert!(rig.total_spot_fetches() >= 2);
    assert_eq!(rig.total_perp_fetches(), 0);
    assert_eq!(rig.equity_fetches(), 0);

    harness.click_a11y(accesskit::Role::Tab, "Perps");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "HYPE")
    });
    assert!(rig.total_perp_fetches() >= 3);
    assert_eq!(rig.perp_fetches(&rig.hl_hip3), 0);
    assert_not_contains_text(harness.window(), "HIP3ONLY");

    harness.click_a11y(accesskit::Role::RadioButton, "OI");
    harness.click_a11y(accesskit::Role::RadioButton, "Funding");
    harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&harness).config().perps.size_metric,
        PerpSizeMetric::OpenInterest
    );
    assert_eq!(
        widget_ref(&harness).config().perps.color_metric,
        PerpColorMetric::FundingApr
    );

    harness.click_a11y(accesskit::Role::Tab, "US Stocks");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "AAPL") && texts.iter().any(|t| t == "Technology")
    });
    assert_eq!(rig.equity_fetches(), 1);
    assert_contains_text(harness.window(), "Open");

    let spot_before = rig.total_spot_fetches();
    let perp_before = rig.total_perp_fetches();
    let eq_before = rig.equity_fetches();

    harness.click_a11y(accesskit::Role::Tab, "Spot");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "ADA")
    });
    harness.click_a11y(accesskit::Role::Tab, "Perps");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "HYPE")
    });
    harness.click_a11y(accesskit::Role::Tab, "US Stocks");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "AAPL")
    });

    assert_eq!(rig.total_spot_fetches(), spot_before);
    assert_eq!(rig.total_perp_fetches(), perp_before);
    assert_eq!(rig.equity_fetches(), eq_before);
    let preserved = widget_ref(&harness).config();
    assert_eq!(preserved.perps.size_metric, PerpSizeMetric::OpenInterest);
    assert_eq!(preserved.perps.color_metric, PerpColorMetric::FundingApr);
    assert_eq!(preserved.spot.venues, vec![VenueId::Binance, VenueId::Okx]);
    assert_eq!(preserved.us_stocks.universe, UsUniverseKind::Sp500);
    assert_eq!(preserved.us_stocks.layout_mode, EquityLayoutMode::Sector);

    harness.click_a11y(accesskit::Role::Tab, "Perps");
    harness.pump_frames(3, 16.6);
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "OI").is_some());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "Funding").is_some());

    harness.resize(400.0, 600.0);
    harness.pump_frames(4, 16.6);
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "OI").is_none());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "Funding").is_none());

    harness.click_a11y(accesskit::Role::Button, "Heatmap options");
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "widget.market_heatmap.");
    assert_contains_text(harness.window(), "Metrics");
    assert_contains_text(harness.window(), "Tile Size");
    assert_contains_text(harness.window(), "Tile Color");
    harness.click_a11y(accesskit::Role::ComboBox, "OI");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "24h Vol");
    harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&harness).config().perps.size_metric,
        PerpSizeMetric::Volume24h
    );
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(3, 16.6);

    harness.click_a11y(accesskit::Role::Tab, "US Stocks");
    harness.pump_frames(4, 16.6);
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "Sectors").is_none());
    harness.click_a11y(accesskit::Role::Button, "Heatmap options");
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "widget.market_heatmap.");
    assert_contains_text(harness.window(), "Metrics");
    assert_contains_text(harness.window(), "Layout");
    harness.click_a11y(accesskit::Role::Button, "Heatmap options");
    harness.pump_frames(2, 16.6);

    harness.resize(1280.0, 800.0);
    harness.pump_frames(4, 16.6);
    harness.run_standard_ui_gates();
}

#[test]
fn spot_and_perps_multi_venue_toggles_cached_zero_http_and_unloaded_connect() {
    let rig = build_multi_market_rig(false, false);
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        perps: PerpsTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        None,
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "ADA")
    });
    let spot_fetches_initial = rig.total_spot_fetches();

    harness.click_a11y(accesskit::Role::ComboBox, "Binance +1");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "ADA");
    assert_contains_text(harness.window(), "BTC");
    assert_eq!(rig.total_spot_fetches(), spot_fetches_initial);

    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "ADA");
    assert_eq!(rig.total_spot_fetches(), spot_fetches_initial);

    harness.spy.clear_venue_requests();
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Hyperliquid)]
    );

    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "Select at least one market");
    assert_eq!(rig.total_spot_fetches(), spot_fetches_initial);

    harness.click_a11y(accesskit::Role::ListBoxOption, "Binance");
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "BTC");
    assert_eq!(rig.total_spot_fetches(), spot_fetches_initial);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);

    harness.click_a11y(accesskit::Role::Tab, "Perps");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "XRP")
    });
    let perp_fetches_initial = rig.total_perp_fetches();

    harness.click_a11y(accesskit::Role::ComboBox, "Binance +1");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "XRP");
    assert_eq!(rig.total_perp_fetches(), perp_fetches_initial);

    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "XRP");
    assert_eq!(rig.total_perp_fetches(), perp_fetches_initial);

    harness.spy.clear_venue_requests();
    harness.click_a11y(accesskit::Role::ListBoxOption, "Hyperliquid");
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Hyperliquid)]
    );
}

#[test]
fn us_stocks_unconnected_and_credentials_required_waiting_notices() {
    let rig = build_multi_market_rig(false, false);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::UsStocks,
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );

    harness.pump_frames(4, 16.6);
    let cfg_creds_label = harness
        .host
        .language
        .text("shell.connection_center.configure_credentials");
    assert_contains_text(harness.window(), cfg_creds_label.as_str());
    harness.click_a11y(accesskit::Role::Button, cfg_creds_label.as_str());
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::ConfigureCredentials(VenueId::Longbridge)]
    );

    harness.spy.clear_venue_requests();
    harness.set_venue_state(VenueId::Longbridge, VenueLoadState::Unloaded);
    harness.set_venue_needs_credentials(VenueId::Longbridge, false);
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "Connect Longbridge");
    harness.click_a11y(accesskit::Role::Button, "Connect Longbridge");
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Longbridge)]
    );

    rig.load_longbridge(vec![
        us_equity_entry("AAPL"),
        us_equity_entry("MSFT"),
        us_equity_entry("JPM"),
    ]);
    harness.set_venue_needs_credentials(VenueId::Longbridge, false);
    harness.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "AAPL")
    });
    assert_not_contains_text(harness.window(), "Connect Longbridge");
}

#[test]
fn us_stocks_sector_grouping_drill_down_breadcrumb_back_flat_and_universe_switch() {
    let rig = build_multi_market_rig(false, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::UsStocks,
        us_stocks: UsStocksTabConfig {
            universe: UsUniverseKind::Sp500,
            layout_mode: EquityLayoutMode::Sector,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "AAPL")
            && texts.iter().any(|t| t == "JPM")
            && texts.iter().any(|t| t == "XOM")
    });

    let headers = treemap_group_header_nodes(&harness);
    assert!(
        headers
            .iter()
            .any(|n| n.a11y_label.as_deref() == Some("Technology"))
    );
    assert!(
        headers
            .iter()
            .any(|n| n.a11y_label.as_deref() == Some("Financials"))
    );

    let tech_hdr = headers
        .iter()
        .find(|n| n.a11y_label.as_deref() == Some("Technology"))
        .expect("technology header");
    harness.click(
        tech_hdr.x + tech_hdr.width * 0.5,
        tech_hdr.y + tech_hdr.height * 0.5,
    );
    harness.pump_frames(4, 16.6);

    assert_contains_text(harness.window(), "AAPL");
    assert_contains_text(harness.window(), "MSFT");
    assert_contains_text(harness.window(), "NVDA");
    assert_not_contains_text(harness.window(), "JPM");
    assert_not_contains_text(harness.window(), "XOM");
    assert_contains_text(harness.window(), "All Sectors / Technology");
    assert!(treemap_group_header_nodes(&harness).is_empty());

    harness.click_a11y(accesskit::Role::Button, "All Sectors / Technology");
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "JPM");
    assert_contains_text(harness.window(), "XOM");
    assert!(!treemap_group_header_nodes(&harness).is_empty());

    harness.click_a11y(accesskit::Role::RadioButton, "Flat");
    harness.pump_frames(4, 16.6);
    assert!(treemap_group_header_nodes(&harness).is_empty());
    assert_eq!(
        widget_ref(&harness).config().us_stocks.layout_mode,
        EquityLayoutMode::Flat
    );

    harness.click_a11y(accesskit::Role::ComboBox, "S&P 500");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "Top ETFs");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "SPY") && texts.iter().any(|t| t == "QQQ")
    });
    assert_not_contains_text(harness.window(), "AAPL");
    assert_eq!(
        widget_ref(&harness).config().us_stocks.universe,
        UsUniverseKind::TopEtfs
    );
}

#[test]
fn us_stocks_closed_market_freeze_and_manual_refresh() {
    let rig = build_multi_market_rig(false, true);
    let cal = FakeMarketCalendar::always_closed();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::UsStocks,
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        HeatmapTiming {
            refresh_interval_override: Some(Duration::from_millis(80)),
            attempt_timeout: Duration::from_secs(5),
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "AAPL")
    });
    assert_eq!(rig.equity_fetches(), 1);
    assert_contains_text(harness.window(), "Closed");
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Status, "").is_none());

    for _ in 0..15 {
        std::thread::sleep(Duration::from_millis(20));
        harness.pump_frame(20.0);
    }
    assert_eq!(rig.equity_fetches(), 1);

    harness.click_a11y(accesskit::Role::Button, "Refresh market heatmap");
    harness.pump_until(Duration::from_secs(3), |_| rig.equity_fetches() == 2);
    assert_contains_text(harness.window(), "Closed");

    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        harness.pump_frame(20.0);
    }
    assert_eq!(rig.equity_fetches(), 2);
}

#[test]
fn tile_left_click_follow_publish_and_right_click_context_menu() {
    let rig = build_multi_market_rig(false, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        Some(FollowGroup::GROUP_1),
        default_test_timing(),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "ETH")
    });

    let btc_tile = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile");
    let btc_cx = btc_tile.x + btc_tile.width * 0.5;
    let btc_cy = btc_tile.y + btc_tile.height * 0.5;

    harness.click(btc_cx, btc_cy);
    harness.pump_frames(3, 16.6);

    let expected_binance_btc = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    }
    .listing_key(VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT));
    assert_eq!(
        harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1),
        Some(&InstrumentSelection::new(expected_binance_btc))
    );

    right_click(&mut harness, btc_cx, btc_cy);
    assert!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::MenuItem,
            "Open Binance BTC/USDT",
        )
        .is_some()
    );
    assert!(
        find_node_by_a11y(
            harness.window(),
            accesskit::Role::MenuItem,
            "Open OKX BTC/USDT",
        )
        .is_some()
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Open OKX BTC/USDT");
    harness.pump_frames(3, 16.6);

    let expected_okx_btc = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    }
    .listing_key(VenueRoute::new_static(VenueId::Okx, OKX_SPOT));
    assert_eq!(
        harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1),
        Some(&InstrumentSelection::new(expected_okx_btc))
    );

    harness.spy.clear_clipboard();
    harness.spy.clear_toasts();
    right_click(&mut harness, btc_cx, btc_cy);
    harness.click_a11y(accesskit::Role::MenuItem, "Copy BTC");
    harness.pump_frames(3, 16.6);
    assert_eq!(harness.spy.clipboard(), vec![SmolStr::new_static("BTC")]);
    assert!(
        harness
            .spy
            .toasts()
            .iter()
            .any(|t| t.title.as_str() == "Copied BTC")
    );

    harness.click_a11y(accesskit::Role::Tab, "US Stocks");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "AAPL")
            && h.visible_texts().iter().any(|t| t == "JPM")
    });

    let aapl_tile = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("AAPL "))
        })
        .expect("aapl tile");
    let aapl_cx = aapl_tile.x + aapl_tile.width * 0.5;
    let aapl_cy = aapl_tile.y + aapl_tile.height * 0.5;

    harness.click(aapl_cx, aapl_cy);
    harness.pump_frames(3, 16.6);
    let expected_aapl = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    }
    .listing_key(VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US));
    assert_eq!(
        harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1),
        Some(&InstrumentSelection::new(expected_aapl))
    );

    right_click(&mut harness, aapl_cx, aapl_cy);
    harness.click_a11y(accesskit::Role::MenuItem, "Focus Technology");
    harness.pump_frames(4, 16.6);
    assert_not_contains_text(harness.window(), "JPM");
    assert_contains_text(harness.window(), "AAPL");

    let aapl_drilled = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("AAPL "))
        })
        .expect("aapl drilled tile");
    right_click(
        &mut harness,
        aapl_drilled.x + aapl_drilled.width * 0.5,
        aapl_drilled.y + aapl_drilled.height * 0.5,
    );
    harness.click_a11y(accesskit::Role::MenuItem, "Show all sectors");
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "JPM");
}

#[test]
fn search_highlight_settings_popover_dehydrate_reload_locale_and_color_scheme() {
    let rig = build_multi_market_rig(false, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            exclude_stablecoins: true,
            exclude_majors: false,
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(Arc::clone(&cal) as Arc<dyn kytrix_model::ports::MarketCalendarSource>),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC")
            && texts.iter().any(|t| t == "ETH")
            && texts.iter().any(|t| t == "SOL")
    });
    assert_not_contains_text(harness.window(), "USDC");

    let btc_before = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc");
    let eth_before = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH "))
        })
        .expect("eth");
    let btc_vis_normal = harness
        .window()
        .visual_style(btc_before.id)
        .expect("btc visual");
    let eth_vis_normal = harness
        .window()
        .visual_style(eth_before.id)
        .expect("eth visual");

    harness.click_a11y(accesskit::Role::TextInput, "Search ticker...");
    harness.type_text("eth");
    harness.pump_frames(3, 16.6);

    let btc_vis_dimmed = harness
        .window()
        .visual_style(btc_before.id)
        .expect("btc dimmed");
    let eth_vis_hi = harness
        .window()
        .visual_style(eth_before.id)
        .expect("eth hi");
    assert_ne!(btc_vis_dimmed.background, btc_vis_normal.background);
    assert_ne!(eth_vis_hi.border, eth_vis_normal.border);

    for _ in 0..3 {
        harness.headless.inject_input(
            harness.win,
            InputKind::Key {
                code: KeyCode::Backspace,
                state: KeyState::Down,
                modifiers: Modifiers::empty(),
                repeat: false,
                text: None,
            },
        );
        harness.headless.inject_input(
            harness.win,
            InputKind::Key {
                code: KeyCode::Backspace,
                state: KeyState::Up,
                modifiers: Modifiers::empty(),
                repeat: false,
                text: None,
            },
        );
    }
    harness.pump_frames(3, 16.6);
    let btc_vis_restored = harness
        .window()
        .visual_style(btc_before.id)
        .expect("btc restored");
    assert_eq!(btc_vis_restored.background, btc_vis_normal.background);

    let sol_tile = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("SOL "))
        })
        .expect("sol");
    let sol_intl_bg = harness
        .window()
        .visual_style(sol_tile.id)
        .expect("sol vis")
        .background;
    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_frames(3, 16.6);
    let sol_asia_bg = harness
        .window()
        .visual_style(sol_tile.id)
        .expect("sol vis asia")
        .background;
    assert_ne!(sol_intl_bg, sol_asia_bg);
    harness.set_market_scheme(MarketColorScheme::International);
    harness.pump_frames(3, 16.6);
    let sol_back_bg = harness
        .window()
        .visual_style(sol_tile.id)
        .expect("sol vis back")
        .background;
    assert_eq!(sol_intl_bg, sol_back_bg);

    harness.click_a11y(accesskit::Role::Button, "Heatmap options");
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "widget.market_heatmap.");

    harness.click_a11y(accesskit::Role::ComboBox, "Linear");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "Equal");
    harness.pump_frames(2, 16.6);

    harness.click_a11y(accesskit::Role::ComboBox, "Top 50");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "Top 30");
    harness.pump_frames(2, 16.6);

    harness.click_a11y(accesskit::Role::ComboBox, "1m");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "5m");
    harness.pump_frames(2, 16.6);

    harness.click_a11y(accesskit::Role::Switch, "Exclude stablecoins");
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "USDC");

    harness.click_a11y(accesskit::Role::Switch, "Exclude BTC & ETH");
    harness.pump_frames(3, 16.6);
    harness.click_a11y(accesskit::Role::Button, "Heatmap options");
    harness.pump_until_idle(40);
    assert_not_contains_text(harness.window(), "BTC");
    assert_not_contains_text(harness.window(), "ETH");

    let expected_cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        area_scale: AreaScaleMode::Equal,
        tile_limit: TileLimit::Top30,
        refresh_cadence: RefreshCadence::FiveMin,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            exclude_stablecoins: false,
            exclude_majors: true,
        },
        ..Default::default()
    };
    assert_eq!(widget_ref(&harness).config(), expected_cfg);

    let initial_ws = harness.manager.entries()[0].id.clone();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .add_workspace("Other", window, reactive, &harness.registry, &harness.host)
            .expect("add ws");
    }
    harness.pump_frames(3, 16.6);
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.switch_workspace(
            &initial_ws,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.primary_pane = harness.manager.stage().pane_ids()[0].clone();
    harness.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&harness).config(), expected_cfg);
    assert_contains_text(harness.window(), "USDC");
    assert_not_contains_text(harness.window(), "BTC");

    let saved = decode_saved_heatmap_config(&harness);
    assert_eq!(saved, expected_cfg);
    let mut reloaded = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        saved,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    reloaded.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "SOL")
    });
    assert_eq!(widget_ref(&reloaded).config(), expected_cfg);
    assert_contains_text(reloaded.window(), "USDC");
    assert_not_contains_text(reloaded.window(), "BTC");
}

#[test]
fn locale_switch_and_market_color_scheme_update_cleanly() {
    let rig = build_multi_market_rig(false, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "SOL")
    });

    let sol_tile = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("SOL "))
        })
        .expect("sol");
    let sol_intl_bg = harness
        .window()
        .visual_style(sol_tile.id)
        .expect("sol vis")
        .background;
    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_frames(3, 16.6);
    let sol_asia_bg = harness
        .window()
        .visual_style(sol_tile.id)
        .expect("sol vis asia")
        .background;
    assert_ne!(sol_intl_bg, sol_asia_bg);
    harness.set_market_scheme(MarketColorScheme::International);
    harness.pump_frames(3, 16.6);
    let sol_back_bg = harness
        .window()
        .visual_style(sol_tile.id)
        .expect("sol vis back")
        .background;
    assert_eq!(sol_intl_bg, sol_back_bg);

    harness.hover(
        sol_tile.x + sol_tile.width * 0.5,
        sol_tile.y + sol_tile.height * 0.5,
    );
    harness.pump_until_idle(40);
    assert_contains_text(harness.window(), "24h Volume");
    assert_contains_text(harness.window(), "Last Price");

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "现货");
    assert_contains_text(harness.window(), "永续");
    assert_contains_text(harness.window(), "美股");
    assert_contains_text(harness.window(), "币安");
    assert_contains_text(harness.window(), "欧易");
    assert_contains_text(harness.window(), "24h 成交额");
    assert_contains_text(harness.window(), "最新价");
    assert_not_contains_text(harness.window(), "24h Volume");
    assert_not_contains_text(harness.window(), "Last Price");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "美股");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "信息技术")
    });
    assert_contains_text(harness.window(), "盘中");
    let aapl_tile = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("AAPL "))
        })
        .expect("aapl tile");
    harness.hover(
        aapl_tile.x + aapl_tile.width * 0.5,
        aapl_tile.y + aapl_tile.height * 0.5,
    );
    harness.pump_until_idle(40);
    assert_contains_text(harness.window(), "总市值");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::En);
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "Spot");
    assert_contains_text(harness.window(), "Perps");
    assert_contains_text(harness.window(), "US Stocks");
    assert_contains_text(harness.window(), "Technology");
    assert_contains_text(harness.window(), "Market Cap");
    assert_contains_text(harness.window(), "Last Price");
    assert_not_contains_text(harness.window(), "总市值");
    assert_no_visible_text_overlap(harness.window());
}

fn assert_hover_card_summary_labels(
    window: &Window,
    anchor_label: &str,
    expected_labels: &[&str],
    shaper: &mut TextShaper,
) -> ui::tree::NodeId {
    let anchor = find_node_by_text(window, anchor_label).expect("hover card anchor label");
    let anchor_row = window.parent(anchor.id).expect("summary row");
    let card_root = window.parent(anchor_row).expect("hover card root");
    let card_geom = window
        .node_geometry(card_root)
        .expect("hover card geometry");
    assert!(
        (card_geom.world_rect.size.width.0 - 264.0).abs() <= 0.5,
        "expected hover card width 264.0, got {}",
        card_geom.world_rect.size.width.0
    );

    let all_nodes = dom_nodes(window);
    let mut matched = Vec::new();
    for node in &all_nodes {
        if !node.visible {
            continue;
        }
        let Some(text) = node.text.as_deref() else {
            continue;
        };
        let Some(row_id) = node.parent else {
            continue;
        };
        if window.parent(row_id) != Some(card_root) {
            continue;
        }
        let row_children = window.children(row_id);
        if row_children.first().copied() != Some(node.id) {
            continue;
        }
        if expected_labels.contains(&text) {
            let geom = window
                .node_geometry(node.id)
                .expect("summary label geometry");
            let width = geom.world_rect.size.width.0;
            assert!(
                width >= 100.0,
                "summary label {text:?} world width {width} must be >= 100.0"
            );
            let content = window.text_content(node.id).expect("summary label content");
            let style = content
                .style_override
                .as_ref()
                .expect("summary label style");
            let shaped = shaper.shape(&content.text, &[], style, None);
            assert!(
                width > shaped.width + 1.0,
                "summary label {text:?} clipped: rect width {width} vs shaped width {}",
                shaped.width
            );
            matched.push(text.to_owned());
        }
    }

    for &expected in expected_labels {
        assert!(
            matched.iter().any(|m| m == expected),
            "expected hover card summary label {expected:?}, found {matched:?}"
        );
    }

    card_root
}

#[test]
fn hover_card_summary_labels_never_clip_after_tab_switch_zh_cn() {
    let rig = build_multi_market_rig(true, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::UsStocks,
        perps: PerpsTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    harness.set_language(Locale::ZhCn);
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "AAPL") && texts.iter().any(|t| t == "信息技术")
    });

    let aapl_tile = treemap_tile_nodes(&harness)
        .into_iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("AAPL "))
        })
        .expect("aapl tile");
    harness.hover(
        aapl_tile.x + aapl_tile.width * 0.5,
        aapl_tile.y + aapl_tile.height * 0.5,
    );
    harness.pump_until_idle(40);

    let mut shaper = TextShaper::new();
    assert_hover_card_summary_labels(
        harness.window(),
        "盘前/盘后",
        &["最新价", "盘前/盘后", "成交额", "总市值", "相对量比"],
        &mut shaper,
    );
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "永续");
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "ETH")
    });

    let tiles = treemap_tile_nodes(&harness);
    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile")
        .clone();
    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH "))
        })
        .expect("eth tile")
        .clone();

    let btc_cx = btc_tile.x + btc_tile.width * 0.5;
    let btc_cy = btc_tile.y + btc_tile.height * 0.5;
    let eth_cx = eth_tile.x + eth_tile.width * 0.5;
    let eth_cy = eth_tile.y + eth_tile.height * 0.5;

    harness.hover(btc_cx, btc_cy);
    harness.pump_until_idle(40);

    let card_root = assert_hover_card_summary_labels(
        harness.window(),
        "未平仓合约",
        &["24h 成交额", "未平仓合约", "年化资金费率", "标记价格"],
        &mut shaper,
    );

    let mut checked_detail_labels = 0usize;
    for node in dom_nodes(harness.window()) {
        if !node.visible {
            continue;
        }
        let Some(text) = node.text.as_deref() else {
            continue;
        };
        if text != "成交 / 持仓" && text != "资金费率" {
            continue;
        }
        let Some(row_id) = node.parent else {
            continue;
        };
        let Some(sec_id) = harness.window().parent(row_id) else {
            continue;
        };
        if harness.window().parent(sec_id) != Some(card_root) {
            continue;
        }
        let geom = harness
            .window()
            .node_geometry(node.id)
            .expect("detail label geom");
        let width = geom.world_rect.size.width.0;
        let content = harness
            .window()
            .text_content(node.id)
            .expect("detail label content");
        let style = content.style_override.as_ref().expect("detail label style");
        let shaped = shaper.shape(&content.text, &[], style, None);
        assert!(
            width >= 60.0 && width > shaped.width + 0.5,
            "detail label {text:?} clipped: rect width {width} vs shaped width {}",
            shaped.width
        );
        checked_detail_labels += 1;
    }
    assert!(checked_detail_labels >= 2);
    assert_no_visible_text_overlap(harness.window());

    let mut hover_move_layout_passes = 0u64;
    for step in 1..=10usize {
        let dx = if step.is_multiple_of(2) { 10.0 } else { -10.0 };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(btc_cx + dx), px(btc_cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        hover_move_layout_passes += u64::from(out.did_layout);
    }
    assert_eq!(hover_move_layout_passes, 0);

    let mut hover_switch_layout_passes = 0u64;
    for step in 1..=10usize {
        let (tx, ty) = if step.is_multiple_of(2) {
            (btc_cx, btc_cy)
        } else {
            (eth_cx, eth_cy)
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(tx), px(ty)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        hover_switch_layout_passes += u64::from(out.did_layout);
    }
    assert_eq!(hover_switch_layout_passes, 0);
}

#[test]
fn us_stocks_sp500_rvol_sector_mode_all_fitted_tiles_have_unclipped_titles() {
    let eq_defs: [(&str, &str, &str, &str, &str, &str); 46] = [
        ("NVDA", "145", "138", "28000000000", "3500000000000", "2.65"),
        ("AAPL", "212", "207", "15000000000", "3250000000000", "1.45"),
        ("MSFT", "442", "434", "13000000000", "3150000000000", "1.25"),
        ("AVGO", "185", "179", "9500000000", "860000000000", "2.10"),
        ("AMD", "158", "152", "8200000000", "255000000000", "1.95"),
        ("PLTR", "78", "72", "7400000000", "175000000000", "2.85"),
        ("ORCL", "176", "171", "5100000000", "490000000000", "1.60"),
        ("MU", "108", "103", "4600000000", "120000000000", "2.20"),
        ("CRM", "332", "326", "3900000000", "320000000000", "1.15"),
        ("INTC", "24", "23", "3500000000", "105000000000", "1.80"),
        ("QCOM", "168", "164", "3100000000", "188000000000", "1.05"),
        ("CSCO", "59", "58", "2700000000", "235000000000", "0.95"),
        ("IBM", "224", "220", "2400000000", "208000000000", "1.10"),
        ("TXN", "195", "192", "2100000000", "178000000000", "0.85"),
        ("AMAT", "182", "178", "1900000000", "150000000000", "1.30"),
        ("ADBE", "485", "490", "1650000000", "215000000000", "1.40"),
        ("NOW", "1020", "1005", "1400000000", "210000000000", "1.20"),
        ("PANW", "385", "378", "1200000000", "125000000000", "1.55"),
        ("CRWD", "360", "352", "1050000000", "88000000000", "1.75"),
        ("WDAY", "268", "265", "720000000", "71000000000", "0.90"),
        ("AMZN", "208", "202", "11500000000", "2200000000000", "1.50"),
        ("TSLA", "345", "330", "18500000000", "1100000000000", "2.40"),
        ("HD", "405", "400", "2600000000", "402000000000", "0.95"),
        ("MCD", "292", "290", "1800000000", "210000000000", "0.80"),
        ("GOOGL", "188", "183", "9200000000", "2300000000000", "1.35"),
        ("META", "595", "584", "8400000000", "1500000000000", "1.45"),
        ("NFLX", "890", "872", "4200000000", "380000000000", "1.85"),
        ("DIS", "114", "112", "2100000000", "206000000000", "1.10"),
        ("JPM", "242", "238", "4800000000", "680000000000", "1.15"),
        ("BAC", "45", "44", "3400000000", "350000000000", "1.25"),
        ("V", "312", "308", "2900000000", "610000000000", "0.90"),
        ("MA", "525", "520", "2200000000", "485000000000", "0.85"),
        ("GS", "580", "570", "1900000000", "185000000000", "1.30"),
        ("WFC", "72", "71", "1600000000", "240000000000", "1.05"),
        ("LLY", "885", "860", "4400000000", "840000000000", "1.90"),
        ("UNH", "590", "585", "3200000000", "545000000000", "1.10"),
        ("JNJ", "156", "155", "2200000000", "375000000000", "0.75"),
        ("ABBV", "182", "180", "1750000000", "320000000000", "0.95"),
        ("XOM", "118", "115", "3600000000", "520000000000", "1.35"),
        ("CVX", "158", "156", "2300000000", "290000000000", "0.90"),
        ("GE", "175", "171", "2600000000", "190000000000", "1.40"),
        ("CAT", "390", "385", "2100000000", "188000000000", "1.05"),
        ("WMT", "92", "90", "3300000000", "740000000000", "1.20"),
        ("COST", "945", "938", "2400000000", "420000000000", "1.00"),
        ("NEE", "78", "77", "1250000000", "160000000000", "0.85"),
        ("LIN", "462", "460", "1150000000", "220000000000", "0.70"),
    ];

    let mut eq_listings = Vec::with_capacity(eq_defs.len());
    let mut eq_snaps = Vec::with_capacity(eq_defs.len());
    for (sym, last, prev, turn, mcap, rvol) in eq_defs {
        eq_listings.push(us_equity_entry(sym));
        eq_snaps.push(make_equity_snap(
            sym,
            last,
            prev,
            turn,
            Some(mcap),
            Some(rvol),
        ));
    }

    let scene = build_equity_scene(
        &eq_snaps,
        EquityBuildOptions {
            universe: UsUniverseKind::Sp500,
            size_metric: EquitySizeMetric::Turnover,
            color_metric: EquityColorMetric::RelativeVolume,
            layout_mode: EquityLayoutMode::Sector,
            active_sector: None,
            tile_limit: TileLimit::Top50.count(),
            area_scale: AreaScaleMode::Linear,
            session: MarketSessionKind::Open,
        },
    );
    assert!(!scene.groups.is_empty());
    assert!(scene.tiles.iter().any(|t| t.symbol == "WDAY"));

    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::UsStocks,
        tile_limit: TileLimit::Top50,
        us_stocks: UsStocksTabConfig {
            universe: UsUniverseKind::Sp500,
            size_metric: EquitySizeMetric::Turnover,
            color_metric: EquityColorMetric::RelativeVolume,
            layout_mode: EquityLayoutMode::Sector,
        },
        ..Default::default()
    };

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "mhm-bug2-sector-fit",
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme_sig = {
        let reactive = headless.reactive_mut();
        ThemeSignal::new(reactive, ThemeConfig::default())
    };
    let lang = {
        let reactive = headless.reactive_mut();
        LanguageState::new(
            reactive,
            Translate::new(i18n_locales::catalog::embedded(), Locale::En),
        )
    };
    let actions = Rc::new(RefCell::new(Vec::new()));
    let dispatcher = Dispatcher::new();
    let mut handles = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
        let theme = theme_sig.get_untracked(reactive);
        let mut ui = UiContext::new(window, theme);
        let root = CanvasRoot::mount(&mut ui, LayoutStyle::default().column().fill());
        mount_body(&mut ui, root, &cfg, &[], &[], &actions, &dispatcher, &lang)
    };
    let _ = headless.step_window(win, 16.6).expect("init step");

    for (stage_w, stage_h) in [
        (1200.0f32, 700.0f32),
        (900.0, 560.0),
        (640.0, 400.0),
        (420.0, 280.0),
    ] {
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
            let theme = theme_sig.get_untracked(reactive);
            let mut ui = UiContext::new(window, theme);
            let state = BodySyncState {
                config: &cfg,
                spot_venues: &[],
                effective_spot_venues: &[],
                perp_venues: &[],
                effective_perp_venues: &[],
                active_sector: None,
                search_query: "",
                scene: &scene,
                scene_version: 1,
                us_session: MarketSessionKind::Open,
                awaiting_market: false,
                selected_empty: false,
                has_loaded_snapshot: true,
                hovered: None,
                stage_size: Some(LogicalSize::new(px(stage_w), px(stage_h))),
                body_width: stage_w,
                lang: &lang,
            };
            sync_body(&mut ui, &mut handles, &state);
        }
        let _ = headless.step_window(win, 16.6).expect("sync step");
        let fitted = handles.treemap_pool.fitted();
        assert!(
            !fitted.is_empty(),
            "fitted_tiles must be non-empty at {stage_w}x{stage_h}"
        );
        for ft in fitted {
            assert!(
                ft.title_font_size.is_some(),
                "sector mode produced blank unnamed tile {:?} at {stage_w}x{stage_h}: {:?}",
                scene.tiles[ft.index].symbol,
                ft
            );
        }
    }

    let rig = Arc::new(FakeHeatmapRig::new());
    rig.set_equity_snapshots(eq_snaps);
    rig.load_longbridge(eq_listings);
    let cal = FakeMarketCalendar::always_open();

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "NVDA") && texts.iter().any(|t| t == "Technology")
    });

    let mut shaper = TextShaper::new();
    for (w, h) in [
        (1280.0f32, 800.0f32),
        (960.0, 620.0),
        (640.0, 420.0),
        (420.0, 300.0),
    ] {
        harness.resize(w, h);
        harness.pump_frames(4, 16.6);
        assert!(
            !treemap_tile_nodes(&harness).is_empty(),
            "visible tiles must be non-empty at {w}x{h}"
        );
        assert_eq!(
            count_title_truncation_violations(&harness, &mut shaper, true),
            0,
            "sector mode title truncation/blank violation at {w}x{h}"
        );
        assert_no_visible_text_overlap(harness.window());
    }
}

#[test]
fn us_universe_select_fixed_width_and_popup_min_width_zh_cn() {
    let rig = build_multi_market_rig(false, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::UsStocks,
        us_stocks: UsStocksTabConfig {
            universe: UsUniverseKind::Sp500,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    harness.set_language(Locale::ZhCn);
    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "AAPL") && texts.iter().any(|t| t == "标普 500")
    });

    let trigger = find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "标普 500")
        .expect("us_universe_select trigger");
    assert!(
        (trigger.width - 124.0).abs() <= 0.5,
        "expected us_universe_select trigger width 124.0, got {}",
        trigger.width
    );

    harness.click_a11y(accesskit::Role::ComboBox, "标普 500");
    harness.pump_frames(3, 16.6);
    let popup = find_node_by_a11y(harness.window(), accesskit::Role::ListBox, "options")
        .expect("us_universe_select popup");
    assert!(
        popup.width >= 164.0,
        "expected us_universe_select popup width >= 164.0, got {}",
        popup.width
    );
    assert_contains_text(harness.window(), "标普 500");
    assert_contains_text(harness.window(), "纳斯达克 100");
    assert_contains_text(harness.window(), "热门 ETF");

    harness.click_a11y(accesskit::Role::ListBoxOption, "纳斯达克 100");
    harness.pump_frames(4, 16.6);
    let trigger_after =
        find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "纳斯达克 100")
            .expect("us_universe_select trigger after switch");
    assert!(
        (trigger_after.width - 124.0).abs() <= 0.5,
        "expected us_universe_select trigger width 124.0 after switch, got {}",
        trigger_after.width
    );

    harness.resize(400.0, 600.0);
    harness.pump_frames(4, 16.6);
    let trigger_narrow =
        find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "纳斯达克 100")
            .expect("us_universe_select trigger at narrow pane");
    assert!(
        (trigger_narrow.width - 124.0).abs() <= 0.5,
        "expected us_universe_select width to stay 124.0 on narrow pane, got {}",
        trigger_narrow.width
    );

    harness.click_a11y(accesskit::Role::Button, "热力图选项");
    harness.pump_frames(3, 16.6);
    harness.click_a11y(accesskit::Role::ComboBox, "线性");
    harness.pump_frames(3, 16.6);
    let nested_popup = find_node_by_a11y(harness.window(), accesskit::Role::ListBox, "options")
        .expect("nested popover select popup");
    assert!(
        nested_popup.width >= 152.0,
        "expected nested popover select popup width >= 152.0, got {}",
        nested_popup.width
    );
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);
}
