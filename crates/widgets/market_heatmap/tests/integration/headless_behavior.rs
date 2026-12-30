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
    context::{UiContext, WindowBackdropRoot},
    controls::icon::IconName,
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::LayoutStyle,
    text::shaper::TextShaper,
    theme::{MarketColorScheme, Theme, ThemeConfig, ThemeSignal},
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
    model::{EquityBuildOptions, HeatmapTiming, build_equity_scene, format_countdown},
    render::{BodySyncState, mount_body, sync_body, update_countdown_text},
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
    let refresh_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Refresh market heatmap",
    )
    .expect("refresh button");
    assert_eq!(refresh_btn.a11y_value, None);
    assert!(
        (refresh_btn.width - refresh_btn.height).abs() <= 0.5,
        "closed-market refresh button must collapse to icon-only square: {}x{}",
        refresh_btn.width,
        refresh_btn.height
    );
    assert_eq!(
        harness.window().tooltip(refresh_btn.id),
        Some("Click to refresh now\nAuto-refresh paused while market is closed")
    );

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
    {
        let win = harness.window();
        let card_g = win.node_geometry(card_root).expect("heatmap card geom");
        let children: Vec<_> = win
            .children(card_root)
            .into_iter()
            .filter_map(|id| {
                win.node_geometry(id)
                    .filter(|g| g.local_rect.size.height.0 > 0.0)
                    .map(|g| (id, g))
            })
            .collect();
        assert!(children.len() >= 2);
        let (_, first_g) = children.first().expect("first child");
        let (last_id, last_g) = children.last().expect("last child");
        assert!((first_g.local_rect.origin.x.0 - 8.0).abs() <= 0.5);
        assert!((first_g.local_rect.origin.y.0 - 8.0).abs() <= 0.5);
        assert!(
            first_g.local_rect.size.height.0 <= 16.5,
            "heatmap hover header must use intrinsic height, got {}",
            first_g.local_rect.size.height.0
        );
        let bottom_inset = card_g.local_rect.size.height.0
            - (last_g.local_rect.origin.y.0 + last_g.local_rect.size.height.0);
        assert!((bottom_inset - 8.0).abs() <= 0.5);
        for (_, g) in &children {
            let right_inset = card_g.local_rect.size.width.0
                - (g.local_rect.origin.x.0 + g.local_rect.size.width.0);
            assert!((right_inset - 8.0).abs() <= 0.5);
        }
        if let Some(last_leaf) = win
            .children(*last_id)
            .into_iter()
            .filter_map(|id| {
                win.node_geometry(id)
                    .filter(|g| g.local_rect.size.height.0 > 0.0)
            })
            .last()
        {
            assert!(
                last_leaf.local_rect.size.height.0 <= 16.0,
                "heatmap hover last detail row must use intrinsic height, got {}",
                last_leaf.local_rect.size.height.0
            );
        }
    }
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
        let root = WindowBackdropRoot::mount(&mut ui, LayoutStyle::default().column().fill());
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
                refresh_disabled: false,
                refresh_paused: false,
                countdown_text: None,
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

fn assert_footer_geometry(
    window: &Window,
    expected_min: &str,
    expected_max: &str,
    expect_badge: Option<&str>,
    shaper: &mut TextShaper,
) {
    assert_no_visible_text_overlap(window);

    let treemap_root = find_node_by_a11y(window, accesskit::Role::Group, "treemap")
        .expect("treemap group")
        .id;
    let stage_inner = window.parent(treemap_root).expect("stage_inner");
    let stage = window.parent(stage_inner).expect("stage");
    let body_root = window.parent(stage).expect("body_root");
    let body_children = window.children(body_root);
    assert_eq!(body_children.len(), 3);
    let footer_root = body_children[2];
    let footer_root_children = window.children(footer_root);
    let footer_row = *footer_root_children.last().expect("footer_row");

    let row_rect = window
        .node_geometry(footer_row)
        .expect("footer_row geom")
        .world_rect;
    assert!(
        (row_rect.size.height.0 - 32.0).abs() <= 0.5,
        "footer_row height must be 32px, got {}",
        row_rect.size.height.0
    );
    let row_cy = row_rect.origin.y.0 + row_rect.size.height.0 * 0.5;

    let row_children = window.children(footer_row);
    assert_eq!(row_children.len(), 2);
    let footer_left = row_children[0];
    let footer_right = row_children[1];

    for (name, side_id) in [("footer_left", footer_left), ("footer_right", footer_right)] {
        let r = window
            .node_geometry(side_id)
            .expect("footer side geom")
            .world_rect;
        assert!(
            (r.size.height.0 - 32.0).abs() <= 0.5,
            "{name} height must be 32px, got {}",
            r.size.height.0
        );
        let cy = r.origin.y.0 + r.size.height.0 * 0.5;
        assert!(
            (cy - row_cy).abs() <= 0.5,
            "{name} center_y {cy} must match row center_y {row_cy}"
        );
    }

    let right_children = window.children(footer_right);
    assert_eq!(right_children.len(), 2);
    let legend_wrap = right_children[0];
    let legend_children = window.children(legend_wrap);
    assert_eq!(legend_children.len(), 3);
    let min_id = legend_children[0];
    let legend_bar = legend_children[1];
    let max_id = legend_children[2];
    assert_eq!(
        window
            .text_content(min_id)
            .expect("legend_min text")
            .text
            .as_str(),
        expected_min
    );
    assert_eq!(
        window
            .text_content(max_id)
            .expect("legend_max text")
            .text
            .as_str(),
        expected_max
    );

    for (label_name, node_id) in [("legend_min", min_id), ("legend_max", max_id)] {
        let content = window.text_content(node_id).expect("legend text content");
        let style = content.style_override.as_ref().expect("legend text style");
        let shaped = shaper.shape(&content.text, &[], style, None);
        let rect = window
            .node_geometry(node_id)
            .expect("legend label geom")
            .world_rect;
        assert!(
            rect.size.width.0 + 0.5 >= shaped.width,
            "{label_name} `{}` width {} < shaped width {}",
            content.text,
            rect.size.width.0,
            shaped.width
        );
    }

    let min_r = window.node_geometry(min_id).expect("min r").world_rect;
    let bar_r = window.node_geometry(legend_bar).expect("bar r").world_rect;
    let max_r = window.node_geometry(max_id).expect("max r").world_rect;
    assert!(
        min_r.origin.x.0 + min_r.size.width.0 <= bar_r.origin.x.0 - 3.5,
        "legend_min {min_r:?} overlaps or crowds swatches {bar_r:?}"
    );
    assert!(
        bar_r.origin.x.0 + bar_r.size.width.0 <= max_r.origin.x.0 - 3.5,
        "swatches {bar_r:?} overlap or crowd legend_max {max_r:?}"
    );
    for (name, r) in [
        ("legend_min", min_r),
        ("legend_bar", bar_r),
        ("legend_max", max_r),
    ] {
        let cy = r.origin.y.0 + r.size.height.0 * 0.5;
        assert!(
            (cy - row_cy).abs() <= 1.5,
            "{name} center_y {cy} misaligned vs footer row {row_cy}"
        );
    }

    let legend_wrap_r = window
        .node_geometry(legend_wrap)
        .expect("legend_wrap r")
        .world_rect;
    if let Some(badge_txt) = expect_badge {
        let badge_slot = right_children[1];
        let badge_root = window.children(badge_slot)[0];
        let badge_lbl = window
            .children(badge_root)
            .into_iter()
            .find(|&n| window.text_content(n).is_some())
            .expect("session badge label");
        assert_eq!(
            window
                .text_content(badge_lbl)
                .expect("badge text")
                .text
                .as_str(),
            badge_txt
        );
        let badge_slot_r = window
            .node_geometry(badge_slot)
            .expect("badge slot r")
            .world_rect;
        let badge_r = window
            .node_geometry(badge_root)
            .expect("badge r")
            .world_rect;
        assert!(
            legend_wrap_r.origin.x.0 + legend_wrap_r.size.width.0 <= badge_slot_r.origin.x.0 - 7.5,
            "legend_wrap {legend_wrap_r:?} collides with session badge {badge_slot_r:?}"
        );
        let badge_cy = badge_r.origin.y.0 + badge_r.size.height.0 * 0.5;
        assert!(
            (badge_cy - row_cy).abs() <= 1.5,
            "session badge center_y {badge_cy} misaligned vs footer row {row_cy}"
        );
    }

    let left_children = window.children(footer_left);
    assert_eq!(left_children.len(), 4);
    let mut prev_right = f32::NEG_INFINITY;
    for (idx, &ch) in left_children.iter().enumerate() {
        let r = window.node_geometry(ch).expect("left item r").world_rect;
        if idx > 0 {
            assert!(
                prev_right <= r.origin.x.0 - 7.5,
                "footer_left child {idx} crowds previous item: prev_right={prev_right} cur={r:?}"
            );
        }
        prev_right = r.origin.x.0 + r.size.width.0;
        let cy = r.origin.y.0 + r.size.height.0 * 0.5;
        assert!(
            (cy - row_cy).abs() <= 1.5,
            "footer_left child {idx} center_y {cy} misaligned vs footer row {row_cy}"
        );
        for sub in window.children(ch) {
            let sr = window.node_geometry(sub).expect("sub r").world_rect;
            let scy = sr.origin.y.0 + sr.size.height.0 * 0.5;
            assert!(
                (scy - row_cy).abs() <= 1.5,
                "footer_left sub-child center_y {scy} misaligned vs footer row {row_cy}"
            );
        }
    }
}

#[test]
fn pane_footer_no_overlap_and_vertical_centering_across_tab_and_metric_transitions() {
    let rig = build_multi_market_rig(true, true);
    let cal = FakeMarketCalendar::with_session(MarketSessionKind::Pre);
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
        Some(cal),
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    harness.set_language(Locale::ZhCn);
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });

    let mut shaper = TextShaper::new();
    assert_footer_geometry(harness.window(), "-10%", "+10%", None, &mut shaper);

    harness.click_a11y(accesskit::Role::Tab, "美股");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "AAPL")
            && h.visible_texts().iter().any(|t| t == "盘前")
    });
    assert_footer_geometry(harness.window(), "-3%", "+3%", Some("盘前"), &mut shaper);

    harness.click_a11y(accesskit::Role::Tab, "永续");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    harness.click_a11y(accesskit::Role::RadioButton, "资金费率");
    harness.pump_frames(4, 16.6);
    assert_footer_geometry(harness.window(), "-50%", "+50%", None, &mut shaper);

    let tiles = treemap_tile_nodes(&harness);
    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("perp btc tile")
        .clone();
    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH "))
        })
        .expect("perp eth tile")
        .clone();
    let expected_palette = Theme::from_config(ThemeConfig::default()).palette;

    harness.hover(
        btc_tile.x + btc_tile.width * 0.5,
        btc_tile.y + btc_tile.height * 0.5,
    );
    harness.pump_until_idle(40);
    let pos_lbl = find_node_by_text(harness.window(), "年化资金费率").expect("funding apr lbl");
    let pos_row = harness.window().parent(pos_lbl.id).expect("funding row");
    let pos_val_node = harness.window().children(pos_row)[1];
    let pos_color = harness
        .window()
        .text_content(pos_val_node)
        .expect("pos funding content")
        .style_override
        .as_ref()
        .expect("pos funding style")
        .color;
    assert_eq!(pos_color, expected_palette.chart_series[0]);

    harness.hover(
        eth_tile.x + eth_tile.width * 0.5,
        eth_tile.y + eth_tile.height * 0.5,
    );
    harness.pump_until_idle(40);
    let neg_val_node = harness.window().children(pos_row)[1];
    let neg_color = harness
        .window()
        .text_content(neg_val_node)
        .expect("neg funding content")
        .style_override
        .as_ref()
        .expect("neg funding style")
        .color;
    assert_eq!(neg_color, expected_palette.chart_series[3]);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(20);

    harness.click_a11y(accesskit::Role::Tab, "美股");
    harness.pump_frames(4, 16.6);
    harness.click_a11y(accesskit::Role::RadioButton, "量比");
    harness.pump_frames(4, 16.6);
    assert_footer_geometry(harness.window(), "0x", "3x+", Some("盘前"), &mut shaper);

    harness.click_a11y(accesskit::Role::RadioButton, "日涨跌");
    harness.pump_frames(4, 16.6);
    assert_footer_geometry(harness.window(), "-3%", "+3%", Some("盘前"), &mut shaper);

    harness.set_language(Locale::En);
    harness.pump_frames(4, 16.6);
    assert_footer_geometry(harness.window(), "-3%", "+3%", Some("Pre"), &mut shaper);
}

#[test]
fn pane_footer_breadth_icons_and_market_color_scheme_tints() {
    let rig = build_multi_market_rig(false, false);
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
        None,
        cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });

    for text in harness.visible_texts() {
        assert!(
            !text.contains('↑') && !text.contains('↓') && !text.contains('—'),
            "unicode breadth prefix must not appear in footer: {text:?}"
        );
    }

    let min_node = find_node_by_text(harness.window(), "-10%").expect("legend min");
    let legend_wrap = harness.window().parent(min_node.id).expect("legend_wrap");
    let footer_right = harness.window().parent(legend_wrap).expect("footer_right");
    let footer_row = harness.window().parent(footer_right).expect("footer_row");
    let footer_left = harness.window().children(footer_row)[0];
    let left_groups = harness.window().children(footer_left);
    assert_eq!(left_groups.len(), 4);

    let up_icon = harness.window().children(left_groups[0])[0];
    let up_lbl = harness.window().children(left_groups[0])[1];
    let flat_icon = harness.window().children(left_groups[1])[0];
    let flat_lbl = harness.window().children(left_groups[1])[1];
    let down_icon = harness.window().children(left_groups[2])[0];
    let down_lbl = harness.window().children(left_groups[2])[1];

    let check_scheme = |w: &Window, scheme: MarketColorScheme| {
        let pal = Theme::from_config(ThemeConfig {
            market_scheme: scheme,
            ..Default::default()
        })
        .palette;
        let up_img = w.image_content(up_icon).expect("up icon image");
        let flat_img = w.image_content(flat_icon).expect("flat icon image");
        let down_img = w.image_content(down_icon).expect("down icon image");
        assert_eq!(up_img.resource_id, IconName::ArrowUp.resource_id());
        assert_eq!(flat_img.resource_id, IconName::Minus.resource_id());
        assert_eq!(down_img.resource_id, IconName::ArrowDown.resource_id());
        assert_eq!(up_img.tint, pal.market_up);
        assert_eq!(flat_img.tint, pal.text_muted);
        assert_eq!(down_img.tint, pal.market_down);

        let up_tc = w.text_content(up_lbl).expect("up lbl");
        let flat_tc = w.text_content(flat_lbl).expect("flat lbl");
        let down_tc = w.text_content(down_lbl).expect("down lbl");
        assert_eq!(
            up_tc.style_override.as_ref().expect("s").color,
            pal.market_up
        );
        assert_eq!(
            flat_tc.style_override.as_ref().expect("s").color,
            pal.text_muted
        );
        assert_eq!(
            down_tc.style_override.as_ref().expect("s").color,
            pal.market_down
        );
        assert_eq!(up_tc.text.as_str(), "3");
        assert_eq!(flat_tc.text.as_str(), "0");
        assert_eq!(down_tc.text.as_str(), "2");
    };

    check_scheme(harness.window(), MarketColorScheme::International);

    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_frames(3, 16.6);
    check_scheme(harness.window(), MarketColorScheme::Asia);

    harness.set_market_scheme(MarketColorScheme::International);
    harness.pump_frames(3, 16.6);
    check_scheme(harness.window(), MarketColorScheme::International);
}

#[test]
fn treemap_outer_margin_is_exact_2px_in_flat_and_grouped_modes() {
    let rig = build_multi_market_rig(false, true);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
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
        h.visible_texts().iter().any(|t| t == "BTC")
    });

    let assert_outer_margin_2px = |h: &widget::headless::harness::WidgetHarness, grouped: bool| {
        let w = h.window();
        let treemap_root = find_node_by_a11y(w, accesskit::Role::Group, "treemap")
            .expect("treemap group")
            .id;
        let stage_inner = w.parent(treemap_root).expect("stage_inner");
        let stage = w.parent(stage_inner).expect("stage");
        let stage_r = w.node_geometry(stage).expect("stage geom").world_rect;
        let inner_r = w
            .node_geometry(stage_inner)
            .expect("stage_inner geom")
            .world_rect;

        assert!(
            ((inner_r.origin.x.0 - stage_r.origin.x.0) - 1.0).abs() <= 0.5,
            "stage_inner left inset must be 1px: stage={stage_r:?} inner={inner_r:?}"
        );
        assert!(
            ((inner_r.origin.y.0 - stage_r.origin.y.0) - 1.0).abs() <= 0.5,
            "stage_inner top inset must be 1px: stage={stage_r:?} inner={inner_r:?}"
        );
        assert!(
            (((stage_r.origin.x.0 + stage_r.size.width.0)
                - (inner_r.origin.x.0 + inner_r.size.width.0))
                - 1.0)
                .abs()
                <= 0.5,
            "stage_inner right inset must be 1px: stage={stage_r:?} inner={inner_r:?}"
        );
        assert!(
            (((stage_r.origin.y.0 + stage_r.size.height.0)
                - (inner_r.origin.y.0 + inner_r.size.height.0))
                - 1.0)
                .abs()
                <= 0.5,
            "stage_inner bottom inset must be 1px: stage={stage_r:?} inner={inner_r:?}"
        );

        let rects: Vec<(f32, f32, f32, f32)> = if grouped {
            let groups_layer = w.children(treemap_root)[0];
            w.children(groups_layer)
                .iter()
                .filter_map(|&gid| {
                    let r = w.node_geometry(gid)?.world_rect;
                    (r.size.width.0 > 0.5 && r.size.height.0 > 0.5).then_some((
                        r.origin.x.0,
                        r.origin.y.0,
                        r.origin.x.0 + r.size.width.0,
                        r.origin.y.0 + r.size.height.0,
                    ))
                })
                .collect()
        } else {
            treemap_tile_nodes(h)
                .into_iter()
                .map(|n| (n.x, n.y, n.x + n.width, n.y + n.height))
                .collect()
        };
        assert!(!rects.is_empty(), "expected visible treemap items");

        let min_x = rects.iter().map(|r| r.0).fold(f32::INFINITY, f32::min);
        let min_y = rects.iter().map(|r| r.1).fold(f32::INFINITY, f32::min);
        let max_r = rects.iter().map(|r| r.2).fold(f32::NEG_INFINITY, f32::max);
        let max_b = rects.iter().map(|r| r.3).fold(f32::NEG_INFINITY, f32::max);

        let left_gap = min_x - stage_r.origin.x.0;
        let top_gap = min_y - stage_r.origin.y.0;
        let right_gap = (stage_r.origin.x.0 + stage_r.size.width.0) - max_r;
        let bottom_gap = (stage_r.origin.y.0 + stage_r.size.height.0) - max_b;

        assert!(
            (left_gap - 2.0).abs() <= 0.5,
            "expected 2px left outer margin (grouped={grouped}), got {left_gap}"
        );
        assert!(
            (top_gap - 2.0).abs() <= 0.5,
            "expected 2px top outer margin (grouped={grouped}), got {top_gap}"
        );
        assert!(
            (right_gap - 2.0).abs() <= 0.5,
            "expected 2px right outer margin (grouped={grouped}), got {right_gap}"
        );
        assert!(
            (bottom_gap - 2.0).abs() <= 0.5,
            "expected 2px bottom outer margin (grouped={grouped}), got {bottom_gap}"
        );
    };

    assert_outer_margin_2px(&harness, false);
    harness.resize(800.0, 520.0);
    harness.pump_frames(4, 16.6);
    assert_outer_margin_2px(&harness, false);

    harness.resize(1280.0, 800.0);
    harness.pump_frames(4, 16.6);
    harness.click_a11y(accesskit::Role::Tab, "US Stocks");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "Technology")
    });
    harness.pump_frames(3, 16.6);
    assert_outer_margin_2px(&harness, true);

    harness.resize(800.0, 520.0);
    harness.pump_frames(4, 16.6);
    assert_outer_margin_2px(&harness, true);
}

#[test]
fn merged_toolbar_refresh_countdown_button_position_states_tooltips_and_zero_layout_ticks() {
    let rig = build_multi_market_rig(false, true);
    let cal_open = FakeMarketCalendar::always_open();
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
        Some(cal_open),
        cfg.clone(),
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    harness.pump_frames(3, 16.6);

    let chrome = harness
        .manager
        .stage()
        .pane_chrome_nodes(&harness.primary_pane)
        .expect("chrome");
    let header_slot_children = harness.window().children(chrome.header_slot);
    assert_eq!(
        header_slot_children.len(),
        1,
        "leading header_slot must host ONLY TabBar"
    );
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Status, "").is_none());

    let options_btn =
        find_node_by_a11y(harness.window(), accesskit::Role::Button, "Heatmap options")
            .expect("options button");
    let refresh_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Refresh market heatmap",
    )
    .expect("refresh button");

    let mut ancestor = harness.window().parent(refresh_btn.id);
    while let Some(anc) = ancestor {
        assert_ne!(
            anc, chrome.header_row,
            "refresh button must NOT be mounted in PaneHeader"
        );
        ancestor = harness.window().parent(anc);
    }

    let toolbar_right = harness
        .window()
        .parent(refresh_btn.id)
        .expect("toolbar_right");
    assert_eq!(harness.window().parent(options_btn.id), Some(toolbar_right));
    let right_children = harness.window().children(toolbar_right);
    assert_eq!(right_children.len(), 3);
    assert_eq!(right_children[1], options_btn.id);
    assert_eq!(right_children[2], refresh_btn.id);
    let search_r = harness
        .window()
        .node_geometry(right_children[0])
        .expect("search geom")
        .world_rect;
    assert!(search_r.origin.x.0 + search_r.size.width.0 < options_btn.x);
    assert!(options_btn.x + options_btn.width < refresh_btn.x);
    assert!(
        (options_btn.y - refresh_btn.y).abs() <= 0.5,
        "options and refresh buttons must share toolbar row Y"
    );

    let cd_val = refresh_btn
        .a11y_value
        .clone()
        .expect("active countdown value");
    assert!(!cd_val.is_empty());
    assert!(
        refresh_btn.width > refresh_btn.height + 4.0,
        "active countdown button must render icon + countdown label, got {}x{}",
        refresh_btn.width,
        refresh_btn.height
    );
    let expected_en_tip = format!("Click to refresh now\nAuto-refresh in: {cd_val}");
    assert_eq!(
        harness.window().tooltip(refresh_btn.id),
        Some(expected_en_tip.as_str())
    );

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(4, 16.6);
    let refresh_zh = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "立即刷新市场热力图",
    )
    .expect("zh refresh button");
    let cd_zh = refresh_zh
        .a11y_value
        .clone()
        .expect("zh active countdown value");
    let expected_zh_tip = format!("点击立即刷新\n自动刷新倒计时：{cd_zh}");
    assert_eq!(
        harness.window().tooltip(refresh_zh.id),
        Some(expected_zh_tip.as_str())
    );

    let cal_closed = FakeMarketCalendar::always_closed();
    let us_cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::UsStocks,
        ..Default::default()
    };
    let mut closed_harness = make_heatmap_harness(
        Arc::clone(&rig),
        Some(cal_closed),
        us_cfg,
        (1280.0, 800.0),
        None,
        default_test_timing(),
    );
    closed_harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "AAPL")
    });
    let closed_refresh = find_node_by_a11y(
        closed_harness.window(),
        accesskit::Role::Button,
        "Refresh market heatmap",
    )
    .expect("closed refresh button");
    assert_eq!(closed_refresh.a11y_value, None);
    assert!(
        (closed_refresh.width - closed_refresh.height).abs() <= 0.5,
        "closed US stocks refresh button must be icon-only square: {}x{}",
        closed_refresh.width,
        closed_refresh.height
    );
    assert_eq!(
        closed_harness.window().tooltip(closed_refresh.id),
        Some("Click to refresh now\nAuto-refresh paused while market is closed")
    );

    closed_harness.set_language(Locale::ZhCn);
    closed_harness.pump_frames(4, 16.6);
    let closed_refresh_zh = find_node_by_a11y(
        closed_harness.window(),
        accesskit::Role::Button,
        "立即刷新市场热力图",
    )
    .expect("closed zh refresh button");
    assert!((closed_refresh_zh.width - closed_refresh_zh.height).abs() <= 0.5);
    assert_eq!(
        closed_harness.window().tooltip(closed_refresh_zh.id),
        Some("点击立即刷新\n休市期间已暂停自动刷新")
    );

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "mhm-cd-zero-layout",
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
        let root = WindowBackdropRoot::mount(&mut ui, LayoutStyle::default().column().fill());
        mount_body(
            &mut ui,
            root,
            &cfg,
            &[VenueId::Binance, VenueId::Okx],
            &[],
            &actions,
            &dispatcher,
            &lang,
        )
    };
    let _ = headless.step_window(win, 16.6).expect("step 1");
    let init_cd = SmolStr::new_static("59s");
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
        let theme = theme_sig.get_untracked(reactive);
        let mut ui = UiContext::new(window, theme);
        let scene = widget_market_heatmap::model::HeatmapSceneData::default();
        let state = BodySyncState {
            config: &cfg,
            spot_venues: &[VenueId::Binance, VenueId::Okx],
            effective_spot_venues: &[VenueId::Binance, VenueId::Okx],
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
            refresh_disabled: false,
            refresh_paused: false,
            countdown_text: Some(&init_cd),
            hovered: None,
            stage_size: Some(LogicalSize::new(px(1200.0), px(700.0))),
            body_width: 1280.0,
            lang: &lang,
        };
        sync_body(&mut ui, &mut handles, &state);
    }
    for _ in 0..5 {
        let _ = headless.step_window(win, 16.6).expect("settle");
    }

    let baseline_nodes = headless.window(win).expect("w").live_node_count();
    let mut layout_passes = 0u64;
    for sec in (10..=58).rev() {
        let lbl = format_countdown(sec * 1_000);
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
            let theme = theme_sig.get_untracked(reactive);
            assert!(update_countdown_text(
                window,
                &theme,
                &mut handles,
                &lbl,
                &lang,
            ));
            let expected_tip = format!("Click to refresh now\nAuto-refresh in: {lbl}");
            assert_eq!(
                window.tooltip(handles.refresh_btn.root()),
                Some(expected_tip.as_str())
            );
        }
        let out = headless.step_window(win, 16.6).expect("tick");
        layout_passes += u64::from(out.did_layout);
        assert!(out.did_paint);
        assert_eq!(
            headless.window(win).expect("w").live_node_count(),
            baseline_nodes
        );
    }
    assert_eq!(
        layout_passes, 0,
        "mhm_countdown_tick_layout_passes must be 0"
    );

    let lbl_9s = format_countdown(9_000);
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
        let theme = theme_sig.get_untracked(reactive);
        assert!(update_countdown_text(
            window,
            &theme,
            &mut handles,
            &lbl_9s,
            &lang,
        ));
    }
    let out_9s = headless.step_window(win, 16.6).expect("9s tick");
    assert!(out_9s.did_layout, "10s -> 9s width shrink must relayout");

    let empty = SmolStr::new_static("");
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
        let theme = theme_sig.get_untracked(reactive);
        assert!(update_countdown_text(
            window,
            &theme,
            &mut handles,
            &empty,
            &lang,
        ));
    }
    let out_none = headless.step_window(win, 16.6).expect("clear cd");
    assert!(out_none.did_layout, "Some -> None must relayout to square");
    let sq_r = headless
        .window(win)
        .expect("w")
        .node_geometry(handles.refresh_btn.root())
        .expect("sq geom")
        .world_rect;
    assert!((sq_r.size.width.0 - sq_r.size.height.0).abs() <= 0.5);
}
