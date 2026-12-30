use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use i18n::{locale::Locale, translate::Translate};
use market_model::venue::VenueId;
use smol_str::SmolStr;
use ui::{
    context::{UiContext, WindowBackdropRoot},
    event::{InputKind, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::LayoutStyle,
    text::shaper::TextShaper,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::services::LanguageState;
use widget_market_heatmap::{
    config::{
        AreaScaleMode, EquityLayoutMode, MarketHeatmapConfig, MarketHeatmapTab, PerpsTabConfig,
        SpotTabConfig, TileLimit, UsStocksTabConfig,
    },
    model::{
        RouteTickerAnswer, SpotBuildOptions, combine_spot_snapshots, format_countdown,
        parse_venue_spot_snapshot,
    },
    render::{BodySyncState, mount_body, sync_body, sync_search_visuals, update_countdown_text},
    us_universe::{SP500_CONSTITUENTS, UsUniverseKind},
};

use crate::common::{
    FakeHeatmapRig, FakeMarketCalendar, count_title_truncation_violations, default_test_timing,
    make_equity_snap, make_heatmap_harness, make_perp_snap, make_ticker_dec, perp_entry,
    spot_entry, treemap_tile_nodes, us_equity_entry,
};

fn build_perf_rig(base_count: usize) -> Arc<FakeHeatmapRig> {
    let rig = Arc::new(FakeHeatmapRig::new());
    let mut listings_b = Vec::new();
    let mut listings_o = Vec::new();
    let mut listings_h = Vec::new();
    let mut b_tickers = Vec::new();
    let mut o_tickers = Vec::new();
    let mut h_tickers = Vec::new();

    let mut bp_listings = Vec::new();
    let mut op_listings = Vec::new();
    let mut bp_snaps = Vec::new();
    let mut op_snaps = Vec::new();

    for i in 0..base_count {
        let base = match i {
            0 => SmolStr::new_static("BTC"),
            1 => SmolStr::new_static("ETH"),
            _ => SmolStr::from(format!("C{i:02}")),
        };
        let open = Decimal::from(100u64);
        let last = if i % 2 == 0 {
            Decimal::from(108u64)
        } else {
            Decimal::from(94u64)
        };
        let vol = Decimal::from((500_000_000.0 / ((i as f64) + 1.0).powf(0.6)) as u64);

        let be_u = spot_entry(&rig.binance_spot, &base, "USDT", &format!("{base}USDT"));
        b_tickers.push(make_ticker_dec(
            be_u.key.clone(),
            Some(1),
            open,
            last,
            Some(vol),
        ));
        listings_b.push(be_u);

        if i != 1 {
            let be_c = spot_entry(&rig.binance_spot, &base, "USDC", &format!("{base}USDC"));
            b_tickers.push(make_ticker_dec(
                be_c.key.clone(),
                Some(1),
                open,
                last,
                Some(vol / Decimal::from(2)),
            ));
            listings_b.push(be_c);

            let oe_u = spot_entry(&rig.okx_spot, &base, "USDT", &format!("{base}-USDT"));
            o_tickers.push(make_ticker_dec(
                oe_u.key.clone(),
                Some(1),
                open,
                last,
                Some(vol / Decimal::from(3)),
            ));
            listings_o.push(oe_u);
        }

        if i % 3 == 0 {
            let he_c = spot_entry(&rig.hl_spot, &base, "USDC", &format!("{base}USDC"));
            h_tickers.push(make_ticker_dec(
                he_c.key.clone(),
                Some(1),
                open,
                last,
                Some(vol / Decimal::from(4)),
            ));
            listings_h.push(he_c);
        }

        if i < 40 {
            let bp = perp_entry(
                &rig.binance_perp,
                &base,
                "USDT",
                "USDT",
                &format!("{base}USDT"),
            );
            bp_snaps.push(make_perp_snap(
                bp.key.clone(),
                "100",
                if i % 2 == 0 { "106" } else { "95" },
                Some(&vol.to_string()),
                Some(&(vol / Decimal::from(2)).to_string()),
                Some("0.0001"),
                Some(8),
            ));
            bp_listings.push(bp);

            let op = perp_entry(
                &rig.okx_swap,
                &base,
                "USDT",
                "USDT",
                &format!("{base}-USDT-SWAP"),
            );
            op_snaps.push(make_perp_snap(
                op.key.clone(),
                "100",
                if i % 2 == 0 { "106" } else { "95" },
                Some(&(vol / Decimal::from(2)).to_string()),
                Some(&(vol / Decimal::from(3)).to_string()),
                Some("0.0001"),
                Some(8),
            ));
            op_listings.push(op);
        }
    }

    let mut eq_listings = Vec::with_capacity(60);
    let mut eq_snaps = Vec::with_capacity(60);
    for (idx, c) in SP500_CONSTITUENTS.iter().take(60).enumerate() {
        eq_listings.push(us_equity_entry(c.symbol));
        let last = if idx % 2 == 0 { "103" } else { "98" };
        let mcap = ((60 - idx) as u64) * 50_000_000_000;
        let turn = ((60 - idx) as u64) * 150_000_000;
        eq_snaps.push(make_equity_snap(
            c.symbol,
            last,
            "100",
            &turn.to_string(),
            Some(&mcap.to_string()),
            Some("1.35"),
        ));
    }

    rig.set_spot_tickers(rig.binance_spot.clone(), b_tickers);
    rig.set_spot_tickers(rig.okx_spot.clone(), o_tickers);
    rig.set_spot_tickers(rig.hl_spot.clone(), h_tickers);
    rig.set_perp_snapshots(rig.binance_perp.clone(), bp_snaps);
    rig.set_perp_snapshots(rig.okx_swap.clone(), op_snaps);
    rig.set_equity_snapshots(eq_snaps);

    rig.load_binance(listings_b, bp_listings);
    rig.load_okx(listings_o, op_listings);
    rig.load_hyperliquid(listings_h, Vec::new());
    rig.load_longbridge(eq_listings);
    rig
}

fn measure_search_dim_invariants() -> (u64, u64) {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "mhm-search-inv",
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
    let route = market_model::venue::VenueRoute::new_static(
        VenueId::Binance,
        market_model::venue::BINANCE_SPOT,
    );
    let mut listings = Vec::with_capacity(50);
    let mut tickers = Vec::with_capacity(50);
    for i in 0..50usize {
        let base = match i {
            0 => "BTC".to_owned(),
            1 => "ETH".to_owned(),
            2 => "SOL".to_owned(),
            _ => format!("T{i:02}"),
        };
        let info = spot_entry(&route, &base, "USDT", &format!("{base}USDT"));
        tickers.push(make_ticker_dec(
            info.key.clone(),
            Some(1),
            Decimal::from(100),
            if i % 2 == 0 {
                Decimal::from(105)
            } else {
                Decimal::from(96)
            },
            Some(Decimal::from((50 - i) as u64 * 1_000_000)),
        ));
        listings.push(info);
    }
    let snap = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer { listings, tickers }],
        )
        .expect("parse"),
    );
    let scene = combine_spot_snapshots(
        &[VenueId::Binance],
        &[snap],
        SpotBuildOptions {
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("combine");

    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        tile_limit: TileLimit::Top50,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance],
            ..Default::default()
        },
        ..Default::default()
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
            &[VenueId::Binance],
            &[],
            &actions,
            &dispatcher,
            &lang,
        )
    };
    let _ = headless.step_window(win, 16.6).expect("step 1");
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
        let theme = theme_sig.get_untracked(reactive);
        let mut ui = UiContext::new(window, theme);
        let state = BodySyncState {
            config: &cfg,
            spot_venues: &[VenueId::Binance],
            effective_spot_venues: &[VenueId::Binance],
            perp_venues: &[],
            effective_perp_venues: &[],
            active_sector: None,
            search_query: "",
            scene: &scene,
            scene_version: 1,
            us_session: kytrix_model::calendar::MarketSessionKind::Open,
            awaiting_market: false,
            selected_empty: false,
            has_loaded_snapshot: true,
            refresh_disabled: false,
            refresh_paused: false,
            countdown_text: None,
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
    let mut dom_delta = 0u64;
    let queries = ["btc", "eth", "sol", "t1", "", "bt", "t2", ""];

    for step in 0..24usize {
        let q = queries[step % queries.len()];
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
            let theme = theme_sig.get_untracked(reactive);
            let mut ui = UiContext::new(window, theme);
            sync_search_visuals(&mut ui, &mut handles, &scene, q, None);
        }
        let out = headless.step_window(win, 16.6).expect("search step");
        assert!(out.did_paint, "search step {step} must paint");
        layout_passes += u64::from(out.did_layout);
        let cur = headless.window(win).expect("w").live_node_count();
        dom_delta = dom_delta.max(cur.abs_diff(baseline_nodes) as u64);
    }

    (layout_passes, dom_delta)
}

fn measure_countdown_tick_invariants() -> (u64, u64) {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "mhm-cd-inv",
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
    let route = market_model::venue::VenueRoute::new_static(
        VenueId::Binance,
        market_model::venue::BINANCE_SPOT,
    );
    let mut listings = Vec::with_capacity(30);
    let mut tickers = Vec::with_capacity(30);
    for i in 0..30usize {
        let base = format!("C{i:02}");
        let info = spot_entry(&route, &base, "USDT", &format!("{base}USDT"));
        tickers.push(make_ticker_dec(
            info.key.clone(),
            Some(1),
            Decimal::from(100),
            Decimal::from(105),
            Some(Decimal::from((30 - i) as u64 * 1_000_000)),
        ));
        listings.push(info);
    }
    let snap = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer { listings, tickers }],
        )
        .expect("parse"),
    );
    let scene = combine_spot_snapshots(
        &[VenueId::Binance],
        &[snap],
        SpotBuildOptions {
            tile_limit: 30,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("combine");

    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        tile_limit: TileLimit::Top30,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance],
            ..Default::default()
        },
        ..Default::default()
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
            &[VenueId::Binance],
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
        let state = BodySyncState {
            config: &cfg,
            spot_venues: &[VenueId::Binance],
            effective_spot_venues: &[VenueId::Binance],
            perp_venues: &[],
            effective_perp_venues: &[],
            active_sector: None,
            search_query: "",
            scene: &scene,
            scene_version: 1,
            us_session: kytrix_model::calendar::MarketSessionKind::Open,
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
    let mut dom_delta = 0u64;
    for cd_seq in 1..=21u64 {
        let secs = 10 + (49 - (cd_seq % 50));
        let label = format_countdown((secs * 1_000) as i64);
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("window");
            let theme = theme_sig.get_untracked(reactive);
            assert!(update_countdown_text(
                window,
                &theme,
                &mut handles,
                &label,
                &lang,
            ));
        }
        let out = headless.step_window(win, 16.6).expect("cd step");
        assert!(out.did_paint, "cd step {cd_seq} must paint");
        layout_passes += u64::from(out.did_layout);
        let cur = headless.window(win).expect("w").live_node_count();
        dom_delta = dom_delta.max(cur.abs_diff(baseline_nodes) as u64);
    }

    (layout_passes, dom_delta)
}

#[test]
fn market_heatmap_structural_invariants() {
    let rig = build_perf_rig(60);
    let cal = FakeMarketCalendar::always_open();
    let cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        tile_limit: TileLimit::Top30,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        perps: PerpsTabConfig {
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
        let texts = h.visible_texts();
        texts.iter().any(|t| t == "BTC") && texts.iter().any(|t| t == "ETH")
    });
    let _ = harness.readback();
    harness.pump_until_idle(60);

    let mut shaper = TextShaper::new();
    let mut flat_trunc_violations = count_title_truncation_violations(&harness, &mut shaper, true);

    let baseline_nodes_resize = harness.window().live_node_count();
    let mut resize_dom_delta = 0u64;
    for (w, h) in [
        (1920.0f32, 1080.0f32),
        (900.0, 600.0),
        (640.0, 400.0),
        (320.0, 200.0),
        (1280.0, 800.0),
    ] {
        harness.resize(w, h);
        harness.pump_frames(3, 16.6);
        flat_trunc_violations += count_title_truncation_violations(&harness, &mut shaper, true);
        let cur = harness.window().live_node_count();
        resize_dom_delta = resize_dom_delta.max(cur.abs_diff(baseline_nodes_resize) as u64);
    }
    harness.pump_until_idle(60);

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

    let baseline_nodes_hover = harness.window().live_node_count();
    let mut hover_move_layout_passes = 0u64;
    let mut hover_move_dom_delta = 0u64;
    for move_step in 1..=25usize {
        let dx = if move_step.is_multiple_of(2) {
            12.0
        } else {
            -12.0
        };
        let dy = if move_step.is_multiple_of(3) {
            8.0
        } else {
            -8.0
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(btc_cx + dx), px(btc_cy + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        hover_move_layout_passes += u64::from(out.did_layout);
        let cur = harness.window().live_node_count();
        hover_move_dom_delta = hover_move_dom_delta.max(cur.abs_diff(baseline_nodes_hover) as u64);
    }

    let baseline_nodes_switch = harness.window().live_node_count();
    let mut hover_switch_layout_passes = 0u64;
    let mut hover_switch_dom_delta = 0u64;
    for switch_step in 1..=25usize {
        let (tx, ty) = if switch_step.is_multiple_of(2) {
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
        let cur = harness.window().live_node_count();
        hover_switch_dom_delta =
            hover_switch_dom_delta.max(cur.abs_diff(baseline_nodes_switch) as u64);
    }

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(40);

    let (cd_layout_passes, cd_dom_delta) = measure_countdown_tick_invariants();

    let (search_dim_layout_passes, search_dim_dom_delta) = measure_search_dim_invariants();

    let fetches_before_venue_toggle = rig.total_spot_fetches();
    harness.click_a11y(accesskit::Role::ComboBox, "Binance +1");
    harness.pump_frames(2, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(3, 16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "OKX");
    harness.pump_frames(3, 16.6);
    let venue_toggle_http_fetches = (rig.total_spot_fetches() - fetches_before_venue_toggle) as u64;
    harness.key_tap(ui::event::KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);

    harness.click_a11y(accesskit::Role::Tab, "Perps");
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC")
    });
    harness.click_a11y(accesskit::Role::Tab, "US Stocks");
    harness.pump_until(Duration::from_secs(3), |h| {
        !treemap_tile_nodes(h).is_empty()
    });
    harness.pump_frames(3, 16.6);

    let mut grouped_trunc_violations =
        count_title_truncation_violations(&harness, &mut shaper, true);
    for (w, h) in [(960.0f32, 640.0f32), (640.0, 420.0), (1280.0, 800.0)] {
        harness.resize(w, h);
        harness.pump_frames(3, 16.6);
        grouped_trunc_violations += count_title_truncation_violations(&harness, &mut shaper, true);
    }

    let fetches_before_tab_switches = rig.total_all_fetches();
    harness.click_a11y(accesskit::Role::Tab, "Spot");
    harness.pump_frames(3, 16.6);
    harness.click_a11y(accesskit::Role::Tab, "Perps");
    harness.pump_frames(3, 16.6);
    harness.click_a11y(accesskit::Role::Tab, "US Stocks");
    harness.pump_frames(3, 16.6);
    let cached_tab_switch_http_fetches =
        (rig.total_all_fetches() - fetches_before_tab_switches) as u64;

    let fetches_before_warm_restore = rig.total_all_fetches();
    let initial_ws = harness.manager.entries()[0].id.clone();
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .add_workspace("Temp", window, reactive, &harness.registry, &harness.host)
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
    assert!(!treemap_tile_nodes(&harness).is_empty());
    harness.click_a11y(accesskit::Role::Tab, "Spot");
    harness.pump_frames(3, 16.6);
    harness.click_a11y(accesskit::Role::Tab, "Perps");
    harness.pump_frames(3, 16.6);
    let warm_restore_http_fetches = (rig.total_all_fetches() - fetches_before_warm_restore) as u64;

    assert_eq!(hover_move_layout_passes, 0, "mhm_hover_move_layout_passes");
    assert_eq!(hover_move_dom_delta, 0, "mhm_hover_move_dom_node_delta");
    assert_eq!(
        hover_switch_layout_passes, 0,
        "mhm_hover_tile_switch_layout_passes"
    );
    assert_eq!(
        hover_switch_dom_delta, 0,
        "mhm_hover_tile_switch_dom_node_delta"
    );
    assert_eq!(cd_layout_passes, 0, "mhm_countdown_tick_layout_passes");
    assert_eq!(cd_dom_delta, 0, "mhm_countdown_tick_dom_node_delta");
    assert_eq!(search_dim_layout_passes, 0, "mhm_search_dim_layout_passes");
    assert_eq!(search_dim_dom_delta, 0, "mhm_search_dim_dom_node_delta");
    assert_eq!(resize_dom_delta, 0, "mhm_resize_sweep_dom_node_delta");
    assert_eq!(
        venue_toggle_http_fetches, 0,
        "mhm_uncheck_recheck_venue_http_fetches"
    );
    assert_eq!(
        cached_tab_switch_http_fetches, 0,
        "mhm_cached_tab_switch_http_fetches"
    );
    assert_eq!(
        flat_trunc_violations, 0,
        "mhm_flat_zero_title_truncation_violations"
    );
    assert_eq!(
        grouped_trunc_violations, 0,
        "mhm_grouped_zero_title_truncation_violations"
    );
    assert_eq!(
        warm_restore_http_fetches, 0,
        "mhm_warm_restore_http_fetches"
    );
}
