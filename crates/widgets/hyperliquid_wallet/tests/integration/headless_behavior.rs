use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use market_model::{
    error::VenueLoadState,
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidOpenOrder, HyperliquidOrderKind, HyperliquidUserFill,
        HyperliquidVaultEquity, HyperliquidWalletUpdate,
    },
    market::TradeSide,
    ports::VenueDirectory as _,
    venue::{VenueId, VenueMask},
};
use smol_str::SmolStr;
use ui::{
    controls::feedback::ToastTone,
    event::{KeyCode, Modifiers},
    math::LogicalRect,
    theme::Theme,
};
use widget::{
    contract::Widget as _,
    descriptor::InstrumentRole,
    headless::{
        assertions::{
            assert_contains_text, assert_not_blank, assert_not_contains_text,
            assert_region_non_uniform, find_node_by_a11y, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    persistence::FollowGroup,
};
use widget_hyperliquid_wallet::{
    analytics::{PriceOracle as _, build_execution_timeline},
    charts::{SceneScratch, build_timeline_base},
    clock::ManualWalletClock,
    config::{
        AlertConfig, HistoryWindow, HyperliquidWalletConfig, MAX_WALLET_ADDRESSES,
        OverviewChartMode, PortfolioRange, TimelineMetric, TimelineWindow, WalletEntry,
        WalletSortKey,
    },
    format::PRIVACY_MASK,
    service::{PORTFOLIO_REFRESH_INTERVAL_MS, POST_ACTIVITY_DEBOUNCE_MS},
    sound::CUE_WALLET_LARGE_FILL,
    view::types::{
        LayoutMode, PrimaryDetailTab, WorkspaceStage, reset_wallet_render_counters,
        wallet_render_counters,
    },
    widget::HyperliquidWalletWidget,
};

use crate::fixtures::{
    DEFAULT_NOW_MS, addr, btc_perp, click_exact_text, dec, find_chart_box_by_title, hype_spot,
    make_full_portfolio, make_test_audio_hub, make_wallet_harness, purr_spot, push_fast_prices,
    right_click_at, seed_10_wallets, seed_rich_wallet, setup_hl_hub, ts, tx_hash,
    wait_until_wallets_loaded, widget_mut, widget_ref,
};

fn find_modal_inputs(h: &WidgetHarness) -> Vec<ui::tree::NodeId> {
    h.dom_nodes()
        .into_iter()
        .filter(|n| n.visible && h.window().editor_text(n.id).is_some())
        .map(|n| n.id)
        .collect()
}

fn select_dropdown_option(h: &mut WidgetHarness, trigger_needle: &str, option_needle: &str) {
    h.click_text(trigger_needle);
    h.pump_until_idle(20);
    h.click_text(option_needle);
    h.pump_until_idle(40);
}

#[test]
fn hl_standard_ui_gates_and_independent_instrument_role() {
    assert_eq!(
        HyperliquidWalletWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let mut h_empty = make_wallet_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        HyperliquidWalletConfig::default(),
        (1280.0, 800.0),
        None,
    );
    h_empty.pump_until_idle(40);
    h_empty.run_standard_ui_gates();
    assert_eq!(widget_ref(&h_empty).referenced_venues(), VenueMask::EMPTY);

    let w1 = addr(1);
    seed_rich_wallet(&hub, w1, DEFAULT_NOW_MS, 24, 1.0);
    let mut cfg = HyperliquidWalletConfig::default();
    cfg.wallets.push(WalletEntry {
        address: w1,
        alias: SmolStr::new_static("Alpha Whale"),
        note: SmolStr::new_static("Core trader"),
        tags: vec![SmolStr::new_static("whale")],
        color_index: 0,
        alerts_enabled: true,
    });
    let mut h = make_wallet_harness(
        hub,
        clock,
        audio,
        cfg,
        (1280.0, 800.0),
        Some(FollowGroup::GROUP_1),
    );
    wait_until_wallets_loaded(&mut h, &[w1]);
    assert_eq!(
        widget_ref(&h).referenced_venues(),
        VenueMask::EMPTY.with(VenueId::Hyperliquid)
    );
    h.run_standard_ui_gates();

    h.click_text("Alpha Whale");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::Detail(w1));
    h.click_text("Positions");
    h.pump_until_idle(40);
    h.click_text("BTC/USDC:USDC");
    h.pump_until_idle(20);
    h.click_text("Fills");
    h.pump_until_idle(40);
    assert!(
        h.manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1)
            .is_none()
    );
}

#[test]
fn hl_responsive_split_wide_and_narrow_navigation() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let wallets = seed_10_wallets(&hub, DEFAULT_NOW_MS, 12);
    let w1 = wallets[0].address;
    let w2 = wallets[1].address;
    let cfg = HyperliquidWalletConfig {
        wallets: wallets[..3].to_vec(),
        ..HyperliquidWalletConfig::default()
    };

    let mut h = make_wallet_harness(hub, clock, audio, cfg, (1280.0, 800.0), None);
    wait_until_wallets_loaded(&mut h, &[w1, w2, wallets[2].address]);
    assert_eq!(widget_ref(&h).layout_mode(), LayoutMode::SplitWide);
    assert_contains_text(h.window(), "All wallets");
    assert_contains_text(h.window(), "Monitored wallets");

    h.resize(420.0, 700.0);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).layout_mode(), LayoutMode::CompactNarrow);
    assert_not_contains_text(h.window(), "Monitored wallets");

    h.click_text("Live activity");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::LiveFeed);
    assert_contains_text(h.window(), "Cross-wallet live activity");

    h.click_text("All wallets");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::Overview);

    h.click_text("Whale 1");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::Detail(w1));
    assert_contains_text(h.window(), "Back to overview");

    select_dropdown_option(&mut h, "Whale 1", "Whale 2");
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::Detail(w2));

    h.click_text("Back to overview");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::Overview);

    h.resize(1280.0, 800.0);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).layout_mode(), LayoutMode::SplitWide);
    assert_contains_text(h.window(), "Monitored wallets");
}

#[test]
fn hl_wallet_crud_10_cap_dedup_tags_sort_and_explorer() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let seeded = seed_10_wallets(&hub, DEFAULT_NOW_MS, 8);
    let w11 = addr(11);
    seed_rich_wallet(&hub, w11, DEFAULT_NOW_MS, 8, 5.0);

    let cfg = HyperliquidWalletConfig {
        wallets: seeded[..9].to_vec(),
        ..HyperliquidWalletConfig::default()
    };
    let mut h = make_wallet_harness(hub, clock, audio, cfg, (1280.0, 800.0), None);
    let addrs9: Vec<_> = seeded[..9].iter().map(|w| w.address).collect();
    wait_until_wallets_loaded(&mut h, &addrs9);

    h.click_text("Manage wallets");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).is_manage_dialog_open());
    assert_contains_text(h.window(), "9/10");

    let dup_hex = seeded[0].address.to_hex().to_ascii_uppercase();
    let inputs = find_modal_inputs(&h);
    assert!(inputs.len() >= 4);
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(inputs[0], dup_hex.as_str(), true);
    }
    h.pump_until_idle(20);
    h.click_text("Add wallet");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Address is already monitored");
    assert_eq!(widget_ref(&h).config_ref().wallets.len(), 9);

    let inputs = find_modal_inputs(&h);
    let w10_addr = seeded[9].address.to_hex();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(inputs[0], w10_addr.as_str(), true);
        win.set_editor_text_undoable(inputs[1], "Desk Ten", true);
        win.set_editor_text_undoable(inputs[2], "alpha, desk", true);
        win.set_editor_text_undoable(inputs[3], "Perp whale", true);
    }
    h.pump_until_idle(20);
    h.click_a11y(accesskit::Role::RadioButton, "color 5");
    h.pump_until_idle(20);
    h.click_text("Add wallet");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().wallets.len(),
        MAX_WALLET_ADDRESSES
    );
    assert_eq!(widget_ref(&h).config_ref().wallets[9].alias, "Desk Ten");
    assert_eq!(widget_ref(&h).config_ref().wallets[9].color_index, 4);
    assert_contains_text(h.window(), "Maximum of 10 monitored wallets reached");

    let add_btn = find_node_by_text(h.window(), "Add wallet").expect("add button");
    h.click(
        add_btn.x + add_btn.width * 0.5,
        add_btn.y + add_btn.height * 0.5,
    );
    h.pump_until_idle(30);
    assert_eq!(
        widget_ref(&h).config_ref().wallets.len(),
        MAX_WALLET_ADDRESSES
    );

    let res_11 = widget_ref(&h)
        .config_ref()
        .validate_add_address(w11.to_hex().as_str());
    assert!(res_11.is_err());

    h.click_a11y(accesskit::Role::Button, "Move down");
    h.pump_until_idle(30);
    assert_eq!(
        widget_ref(&h).config_ref().wallets[0].address,
        seeded[1].address
    );

    h.click_a11y(accesskit::Role::Button, "Edit wallet");
    h.pump_until_idle(30);
    let edit_inputs = find_modal_inputs(&h);
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(edit_inputs[1], "Edited Two", true);
        win.set_editor_text_undoable(edit_inputs[2], "whale, gate2tag", true);
    }
    h.pump_until_idle(20);
    h.click_text("Save");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().wallets[0].alias, "Edited Two");
    assert!(
        widget_ref(&h).config_ref().wallets[0]
            .tags
            .iter()
            .any(|t| t.as_str() == "gate2tag")
    );

    h.click_a11y(
        accesskit::Role::Button,
        &format!("Remove monitored address {}", seeded[9].address.to_hex()),
    );
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().wallets.len(), 9);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).is_manage_dialog_open());

    select_dropdown_option(&mut h, "All tags", "whale");
    assert_eq!(
        widget_ref(&h).config_ref().tag_filter.as_deref(),
        Some("whale")
    );
    let cfg_snap = widget_ref(&h).config_ref().clone();
    let filtered = widget_mut(&mut h)
        .engine_mut()
        .sorted_filtered_wallets(&cfg_snap);
    assert!(filtered.len() < 9);
    select_dropdown_option(&mut h, "whale", "All tags");
    assert_eq!(widget_ref(&h).config_ref().tag_filter, None);
    select_dropdown_option(&mut h, "All tags", "gate2tag");
    assert_eq!(
        widget_ref(&h).config_ref().tag_filter.as_deref(),
        Some("gate2tag")
    );
    select_dropdown_option(&mut h, "gate2tag", "All tags");
    assert_eq!(widget_ref(&h).config_ref().tag_filter, None);

    for (cur_lbl, next_lbl, expected_key) in [
        ("Manual order", "Total equity", WalletSortKey::Equity),
        (
            "Total equity",
            "Unrealized PnL",
            WalletSortKey::UnrealizedPnl,
        ),
        ("Unrealized PnL", "Period PnL", WalletSortKey::PeriodPnl),
    ] {
        select_dropdown_option(&mut h, cur_lbl, next_lbl);
        assert_eq!(widget_ref(&h).config_ref().wallet_sort_key, expected_key);
    }
    h.click_a11y(accesskit::Role::Button, "Sort");
    h.pump_until_idle(30);
    let cfg_snap = widget_ref(&h).config_ref().clone();
    let ordered = widget_mut(&mut h)
        .engine_mut()
        .sorted_filtered_wallets(&cfg_snap);
    assert_eq!(ordered[0], seeded[0].address);

    h.click_text("Edited Two");
    h.pump_until_idle(40);
    let detail_addr = match widget_ref(&h).stage() {
        WorkspaceStage::Detail(a) => a,
        other => panic!("expected detail, got {other:?}"),
    };
    h.click_a11y(accesskit::Role::Button, "Open in Hyperliquid Explorer");
    h.pump_until_idle(30);
    assert!(h.spy.open_urls().iter().any(|u| {
        u.starts_with("https://app.hyperliquid.xyz/explorer/address/")
            && u.contains(detail_addr.to_hex().as_str())
    }));

    h.click_a11y(accesskit::Role::Button, "Copy address");
    h.pump_until_idle(30);
    assert!(
        h.spy
            .clipboard()
            .iter()
            .any(|c| c.as_str() == detail_addr.to_hex().as_str())
    );

    h.resize(420.0, 700.0);
    h.pump_until_idle(30);
    h.click_text("Back to overview");
    h.pump_until_idle(30);
    h.resize(1280.0, 800.0);
    h.pump_until_idle(30);
    select_dropdown_option(&mut h, "Hyperliquid Explorer", "HypurrScan");
    h.click_text("Edited Two");
    h.pump_until_idle(40);
    h.click_a11y(accesskit::Role::Button, "Open in HypurrScan");
    h.pump_until_idle(30);
    assert!(
        h.spy
            .open_urls()
            .iter()
            .any(|u| u.starts_with("https://hypurrscan.io/address/"))
    );
}

#[test]
fn hl_overview_summary_and_dual_mode_card_charts() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let wallets = seed_10_wallets(&hub, DEFAULT_NOW_MS, 20);
    let cfg = HyperliquidWalletConfig {
        wallets: wallets[..2].to_vec(),
        ..HyperliquidWalletConfig::default()
    };
    let mut h = make_wallet_harness(hub, clock, audio, cfg, (1280.0, 800.0), None);
    wait_until_wallets_loaded(&mut h, &[wallets[0].address, wallets[1].address]);

    assert_contains_text(h.window(), "Total equity");
    assert_contains_text(h.window(), "Unrealized PnL");
    assert_contains_text(h.window(), "Period PnL");
    assert_contains_text(h.window(), "Long / Short");

    for (lbl, range) in [
        ("24H", PortfolioRange::Day),
        ("30D", PortfolioRange::Month),
        ("All", PortfolioRange::All),
        ("7D", PortfolioRange::Week),
    ] {
        click_exact_text(&mut h, lbl);
        h.pump_until_idle(30);
        assert_eq!(widget_ref(&h).config_ref().portfolio_range, range);
    }

    h.click_text("Activity timeline");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().overview_chart_mode,
        OverviewChartMode::ActivityTimeline
    );

    let ov_root = widget_ref(&h).overview().root();
    let chart_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.kind == "Chart"
                && n.width > 120.0
                && crate::fixtures::is_descendant(h.window(), n.id, ov_root)
        })
        .expect("overview card chart");
    h.hover(
        chart_node.x + chart_node.width * 0.94,
        chart_node.y + chart_node.height * 0.5,
    );
    h.pump_until_idle(30);
    assert_contains_text(h.window(), "Notional");

    h.hover(4.0, 4.0);
    h.pump_until_idle(30);
    h.click_text("Equity curve");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().overview_chart_mode,
        OverviewChartMode::EquityCurve
    );
}

#[test]
fn hl_detail_kpi_tabs_6_charts_crosshair_and_timeline_jump() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let w1 = addr(1);
    seed_rich_wallet(&hub, w1, DEFAULT_NOW_MS, 40, 1.0);
    let mut cfg = HyperliquidWalletConfig::default();
    cfg.wallets.push(WalletEntry {
        address: w1,
        alias: SmolStr::new_static("Chart Trader"),
        note: SmolStr::new_static(""),
        tags: Vec::new(),
        color_index: 2,
        alerts_enabled: true,
    });

    let mut h = make_wallet_harness(Arc::clone(&hub), clock, audio, cfg, (1280.0, 800.0), None);
    wait_until_wallets_loaded(&mut h, &[w1]);
    push_fast_prices(&hub, &[(&hype_spot(), 24.5), (&purr_spot(), 0.2)]);
    h.pump_frames(4, 16.6);

    h.click_text("Chart Trader");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).stage() == WorkspaceStage::Detail(w1)
            && widget_ref(harness)
                .engine()
                .wallets
                .get(&w1)
                .is_some_and(|st| !st.fundings.is_empty())
    });
    h.pump_until_idle(60);

    assert_eq!(widget_ref(&h).detail_tab(), PrimaryDetailTab::Analytics);
    let kpi_eq = find_node_by_text(h.window(), "Total equity").expect("kpi equity");
    let kpi_card = h
        .window()
        .parent(kpi_eq.id)
        .and_then(|p| h.window().parent(p))
        .expect("kpi bar");
    let kpi_rect = h.rect_of(kpi_card);
    assert!((kpi_rect.size.height.value() - 48.0).abs() <= 1.0);

    for title in [
        "Equity & cumulative PnL",
        "Underwater drawdown",
        "Exposure & asset allocation",
        "Trader Alpha profile",
        "Per-coin PnL attribution",
        "Execution timeline",
    ] {
        assert_contains_text(h.window(), title);
    }

    let img = h.readback();
    assert_not_blank(&img);

    let eq_box = find_chart_box_by_title(&h, "Equity & cumulative PnL");
    let dd_box = find_chart_box_by_title(&h, "Underwater drawdown");
    let eq_rect = h.rect_of(eq_box);
    let dd_rect = h.rect_of(dd_box);
    assert_region_non_uniform(&img, eq_rect);
    assert_region_non_uniform(&img, dd_rect);

    let treemap =
        find_node_by_a11y(h.window(), accesskit::Role::Group, "treemap").expect("treemap");
    let treemap_rect = h.rect_of(treemap.id);
    assert_region_non_uniform(&img, treemap_rect);

    assert_contains_text(h.window(), "P ");
    assert_contains_text(h.window(), "S ");
    assert_contains_text(h.window(), "V ");
    assert_contains_text(h.window(), "Maint. margin");
    assert_contains_text(h.window(), "Net exposure");
    assert_contains_text(h.window(), "Risk score");
    let exp_risk = {
        let eng = widget_mut(&mut h).engine_mut();
        eng.wallets
            .get_mut(&w1)
            .expect("w1")
            .exposure(&eng.price_book)
            .clone()
    };
    assert_ne!(exp_risk.risk_score, exp_risk.margin_usage_pct.round() as u8);
    assert_contains_text(h.window(), &exp_risk.risk_score.to_string());
    for alpha_lbl in [
        "Win rate",
        "Profit factor",
        "Avg win",
        "Avg loss",
        "Realized PnL",
        "Funding PnL",
        "Fees",
        "Net PnL",
        "Long PnL",
        "Short PnL",
    ] {
        assert_contains_text(h.window(), alpha_lbl);
    }

    h.hover(
        eq_rect.origin.x.value() + eq_rect.size.width.value() * 0.45,
        eq_rect.origin.y.value() + eq_rect.size.height.value() * 0.5,
    );
    h.pump_until_idle(30);
    assert_contains_text(h.window(), "Drawdown");
    assert_contains_text(h.window(), "Equity");

    reset_wallet_render_counters();
    h.click_text("Cumulative PnL");
    h.pump_until_idle(30);
    h.click_text("Perp only");
    h.pump_until_idle(30);
    click_exact_text(&mut h, "24H");
    h.pump_until_idle(30);
    click_exact_text(&mut h, "7D");
    h.pump_until_idle(30);
    assert!(wallet_render_counters().chart_base_rebuilds >= 4);

    let prev_btc_val = exp_risk.live_perp_equity;
    push_fast_prices(&hub, &[(&btc_perp(), 80_000.0)]);
    h.pump_until(Duration::from_secs(2), |harness| {
        let eng = &harness
            .manager
            .stage()
            .pane_widget_ref::<HyperliquidWalletWidget>(&harness.primary_pane)
            .expect("widget")
            .engine();
        eng.price_book
            .listing_price(&btc_perp())
            .is_some_and(|p| p == dec(80_000.0))
    });
    h.pump_until_idle(30);
    let next_exp = {
        let eng = widget_mut(&mut h).engine_mut();
        eng.wallets
            .get_mut(&w1)
            .expect("w1")
            .exposure(&eng.price_book)
            .clone()
    };
    assert!(next_exp.live_perp_equity > prev_btc_val);
    assert_contains_text(h.window(), "BTC");

    let tl_fills = widget_ref(&h)
        .engine()
        .wallets
        .get(&w1)
        .expect("w1")
        .fills
        .clone();
    let tl_model = build_execution_timeline(&tl_fills, TimelineWindow::H24, DEFAULT_NOW_MS, 24);
    let mut tl_scratch = SceneScratch::default();
    let tl_masked = build_timeline_base(
        &tl_model,
        TimelineMetric::Notional,
        320.0,
        120.0,
        time::UtcOffset::UTC,
        true,
        &Theme::dark(),
        &mut tl_scratch,
    );
    assert!(
        tl_masked
            .y_ticks
            .iter()
            .all(|tick| tick.label.as_str() == PRIVACY_MASK)
    );

    h.wheel_px(700.0, 400.0, 0.0, -500.0, Modifiers::empty());
    h.pump_until_idle(60);

    let tl_box = find_chart_box_by_title(&h, "Execution timeline");
    let tl_rect = h.window().node_screen_rect(tl_box);
    let tl_y = tl_rect.origin.y.value() + tl_rect.size.height.value() * 0.5;
    let tl_x = tl_rect.origin.x.value() + tl_rect.size.width.value() * 0.92;
    let mut jumped = false;
    for step in 0..8 {
        let probe_x =
            tl_rect.origin.x.value() + tl_rect.size.width.value() * (0.95 - step as f32 * 0.08);
        if widget_ref(&h)
            .detail()
            .analytics()
            .hit_test_timeline_bucket(
                h.window(),
                ui::math::LogicalPoint::new(ui::math::px(probe_x), ui::math::px(tl_y)),
            )
            .is_some()
        {
            h.click(probe_x, tl_y);
            h.pump_until_idle(40);
            jumped = true;
            break;
        }
    }
    if !jumped {
        h.click(tl_x, tl_y);
        h.pump_until_idle(40);
    }
    assert_eq!(widget_ref(&h).detail_tab(), PrimaryDetailTab::Fills);
    assert_contains_text(h.window(), "Window:");
    h.click_text("Clear time filter");
    h.pump_until_idle(30);
    assert_not_contains_text(h.window(), "Clear time filter");
    let _ = LogicalRect::default();
}

#[test]
fn hl_detail_positions_orders_fills_ledger_2k_sort_search_context_menu() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let w1 = addr(1);
    seed_rich_wallet(&hub, w1, DEFAULT_NOW_MS, 2_000, 1.0);
    let mut cfg = HyperliquidWalletConfig::default();
    cfg.wallets.push(WalletEntry {
        address: w1,
        alias: SmolStr::new_static("Table Master"),
        note: SmolStr::new_static(""),
        tags: Vec::new(),
        color_index: 1,
        alerts_enabled: true,
    });

    let mut h = make_wallet_harness(Arc::clone(&hub), clock, audio, cfg, (1280.0, 800.0), None);
    wait_until_wallets_loaded(&mut h, &[w1]);
    push_fast_prices(&hub, &[(&hype_spot(), 24.5), (&purr_spot(), 0.2)]);
    h.pump_frames(4, 16.6);

    h.click_text("Table Master");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).stage() == WorkspaceStage::Detail(w1)
            && widget_ref(harness)
                .engine()
                .wallets
                .get(&w1)
                .is_some_and(|st| !st.fundings.is_empty() && !st.merged_open_orders.is_empty())
    });
    h.pump_until_idle(60);

    h.click_text("Positions");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "BTC/USDC:USDC");
    assert_contains_text(h.window(), "xyz");
    assert_contains_text(h.window(), "SOL/USDC:USDC");
    assert_contains_text(h.window(), "3.08%");
    assert_contains_text(h.window(), "10.00%");

    select_dropdown_option(&mut h, "All DEXes", "xyz");
    assert_contains_text(h.window(), "SOL/USDC:USDC");
    assert_not_contains_text(h.window(), "BTC/USDC:USDC");
    select_dropdown_option(&mut h, "xyz", "All DEXes");

    h.click_text("Spot");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "USDC");
    assert_contains_text(h.window(), "HYPE");
    assert_contains_text(h.window(), "PURR");
    h.click_text("Hide dust (<$1)");
    h.pump_until_idle(120);
    assert_not_contains_text(h.window(), "PURR");

    h.click_text("Vaults");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "2d 0h");

    h.click_text("Orders");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "HYPE/USDC");
    assert_contains_text(h.window(), "xyz");
    h.click_text("Historical");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Filled");
    h.click_text("TWAP");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "#777");

    h.click_text("Fills");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Open Long");
    assert_contains_text(h.window(), "Liquidated");
    assert_contains_text(h.window(), "Auto-Deleveraged");

    select_dropdown_option(&mut h, "30D", "90D");
    assert_eq!(
        widget_ref(&h).config_ref().history_window,
        HistoryWindow::D90
    );
    select_dropdown_option(&mut h, "90D", "30D");
    select_dropdown_option(&mut h, "30D", "90D");
    select_dropdown_option(&mut h, "90D", "30D");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().history_window,
        HistoryWindow::D30
    );

    h.click_text("Positions");
    h.pump_until_idle(40);
    h.click_text("Perps");
    h.pump_until_idle(40);
    h.click_text("Size");
    h.pump_until_idle(30);
    let first_coin_desc = find_node_by_text(h.window(), "BTC/USDC:USDC")
        .map(|n| n.y)
        .expect("btc row");
    h.click_text("Size");
    h.pump_until_idle(30);
    let first_coin_asc = find_node_by_text(h.window(), "BTC/USDC:USDC")
        .map(|n| n.y)
        .expect("btc row");
    assert_ne!(first_coin_desc, first_coin_asc);

    h.click_text("Fills");
    h.pump_until_idle(40);
    h.click_text("Coin");
    h.pump_until_idle(30);
    h.click_text("Coin");
    h.pump_until_idle(30);

    let vp = widget_ref(&h).detail().table().viewport_node();
    let vp_rect = h.rect_of(vp);
    h.wheel_px(
        vp_rect.origin.x.value() + 40.0,
        vp_rect.origin.y.value() + 40.0,
        0.0,
        -560.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(120);

    right_click_at(
        &mut h,
        vp_rect.origin.x.value() + 80.0,
        vp_rect.origin.y.value() + 14.0,
    );
    assert!(h.window().open_overlay_count() >= 1);
    h.click_text("Open wallet in Hyperliquid Explorer");
    h.pump_until_idle(120);
    assert!(
        h.spy
            .open_urls()
            .iter()
            .any(|u| u.starts_with("https://app.hyperliquid.xyz/explorer/address/"))
    );

    h.click_text("Ledger");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Deposit");
    let ledger_vp = h.rect_of(widget_ref(&h).detail().table().viewport_node());
    right_click_at(
        &mut h,
        ledger_vp.origin.x.value() + 80.0,
        ledger_vp.origin.y.value() + 14.0,
    );
    h.click_text("Open Tx in Hyperliquid Explorer");
    h.pump_until_idle(120);
    assert!(
        h.spy
            .open_urls()
            .iter()
            .any(|u| u.starts_with("https://app.hyperliquid.xyz/explorer/tx/"))
    );

    h.click_text("Funding");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "+0.0125%");
}

#[test]
fn hl_cross_wallet_live_feed_and_configurable_alerts() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let wallets = seed_10_wallets(&hub, DEFAULT_NOW_MS, 10);
    let w1 = wallets[0].address;
    let w2 = wallets[1].address;
    let cfg = HyperliquidWalletConfig {
        wallets: wallets[..2].to_vec(),
        ..HyperliquidWalletConfig::default()
    };
    assert!(!cfg.alerts.enabled);

    let mut h = make_wallet_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        cfg,
        (1280.0, 800.0),
        None,
    );
    wait_until_wallets_loaded(&mut h, &[w1, w2]);

    assert!(h.spy.toasts().is_empty());
    assert!(audio.recorded_cues().is_empty());

    let feed_hash = tx_hash(0x00fe_ed12_3456);
    let push_fill_to = |addr_target: data_core::address::EvmAddress,
                        tid: u64,
                        is_snapshot: bool,
                        notional_qty: f64,
                        liq: bool| {
        let fill = HyperliquidUserFill {
            address: addr_target,
            listing: btc_perp(),
            tid,
            oid: tid,
            hash: Some(feed_hash),
            timestamp: ts(DEFAULT_NOW_MS + tid as i64 * 100),
            side: TradeSide::Buy,
            quantity: dec(notional_qty),
            price: dec(65_000.0),
            start_position: Decimal::ZERO,
            closed_pnl: dec(1_500.0),
            fee: dec(12.0),
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: liq,
            direction: if liq {
                Some(HyperliquidFillDirection::LiquidatedCrossLong)
            } else {
                Some(HyperliquidFillDirection::OpenLong)
            },
        };
        let st = hub.state.read();
        for prod in &st.hl_user_fills_producers {
            let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
                is_snapshot,
                fills: vec![fill.clone()],
            });
        }
    };

    push_fill_to(w1, 90_001, false, 3.0, false);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness)
            .engine()
            .live_feed
            .entries()
            .iter()
            .any(|e| e.tx_hash == Some(feed_hash))
    });
    assert!(h.spy.toasts().is_empty());
    assert!(audio.recorded_cues().is_empty());

    h.click_text("Alerts");
    h.pump_until_idle(30);
    assert!(h.window().open_overlay_count() >= 1);
    h.click_a11y(accesskit::Role::Switch, "switch");
    h.pump_until_idle(120);
    assert!(widget_ref(&h).config_ref().alerts.enabled);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(30);

    push_fill_to(w1, 90_002, true, 4.0, false);
    h.pump_frames(6, 16.6);
    assert!(h.spy.toasts().is_empty());
    assert!(audio.recorded_cues().is_empty());

    push_fill_to(w1, 90_003, false, 4.0, false);
    h.pump_until(Duration::from_secs(2), |harness| {
        !harness.spy.toasts().is_empty()
    });
    assert_eq!(h.spy.toasts()[0].tone, ToastTone::Info);
    assert!(
        audio
            .recorded_cues()
            .iter()
            .any(|c| c.as_str() == CUE_WALLET_LARGE_FILL.as_str())
    );

    h.spy.clear_toasts();
    audio.clear_recorded_cues();
    let orig_ws_id = h.manager.active_id().clone();
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let second_ws = h
            .manager
            .add_workspace("TempWorkspace", win, reactive, &h.registry, &h.host)
            .expect("add workspace");
        assert_ne!(second_ws, orig_ws_id);
        h.manager
            .switch_workspace(&orig_ws_id, win, reactive, &h.registry, &h.host);
    }
    push_fill_to(w1, 90_004, false, 4.0, false);
    std::thread::sleep(Duration::from_millis(15));
    h.pump_frames(3, 16.6);
    assert!(h.spy.toasts().is_empty());
    assert!(audio.recorded_cues().is_empty());
    wait_until_wallets_loaded(&mut h, &[w1, w2]);
    assert!(h.spy.toasts().is_empty());
    assert!(audio.recorded_cues().is_empty());
    push_fill_to(w1, 90_005, false, 4.0, false);
    h.pump_until(Duration::from_secs(2), |harness| {
        !harness.spy.toasts().is_empty()
    });
    h.spy.clear_toasts();
    audio.clear_recorded_cues();

    h.click_text("Live activity");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::LiveFeed);

    let feed_count_before = widget_ref(&h).engine().live_feed.len();
    for prod in &hub.state.read().hl_open_orders_producers {
        let _ = prod.try_push(HyperliquidWalletUpdate::OpenOrders {
            address: w1,
            dex: None,
            is_snapshot: false,
            orders: vec![HyperliquidOpenOrder {
                listing: btc_perp(),
                dex: None,
                order_id: 55_555,
                side: TradeSide::Buy,
                quantity: dec(1.0),
                orig_quantity: None,
                price: dec(60_000.0),
                kind: HyperliquidOrderKind::Limit,
                reduce_only: false,
                is_trigger: false,
                is_position_tpsl: false,
                timestamp: ts(DEFAULT_NOW_MS + 999),
            }],
        });
    }
    h.pump_frames(6, 16.6);
    assert_eq!(widget_ref(&h).engine().live_feed.len(), feed_count_before);

    h.click_text("Transfers");
    h.pump_until_idle(30);
    h.click_text("Liquidations & flips");
    h.pump_until_idle(30);
    h.click_text("All events");
    h.pump_until_idle(30);

    let feed_vp = h.rect_of(widget_ref(&h).live_feed_view().table().viewport_node());
    h.click(
        feed_vp.origin.x.value() + 60.0,
        feed_vp.origin.y.value() + 14.0,
    );
    h.pump_until_idle(40);
    assert!(matches!(widget_ref(&h).stage(), WorkspaceStage::Detail(_)));
}

#[test]
fn hl_gap_recovery_debounce_periodic_refresh_privacy_and_waiting_reconnect() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let w1 = addr(1);
    seed_rich_wallet(&hub, w1, DEFAULT_NOW_MS, 10, 1.0);
    let cfg = HyperliquidWalletConfig {
        wallets: vec![WalletEntry {
            address: w1,
            alias: SmolStr::new_static("Privacy Whale"),
            note: SmolStr::new_static(""),
            tags: Vec::new(),
            color_index: 0,
            alerts_enabled: true,
        }],
        alerts: AlertConfig {
            enabled: true,
            min_notional_usd: 50_000,
            ..AlertConfig::default()
        },
        ..HyperliquidWalletConfig::default()
    };

    let mut h = make_wallet_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        cfg,
        (1280.0, 800.0),
        None,
    );
    wait_until_wallets_loaded(&mut h, &[w1]);

    h.spy.clear_toasts();
    audio.clear_recorded_cues();

    {
        let mut st = hub.state.write();
        st.hl_vault_equities.insert(
            w1,
            Ok(vec![HyperliquidVaultEquity {
                vault_address: addr(99),
                equity: dec(44_444.0),
                locked_until: None,
            }]),
        );
        let updated_port = make_full_portfolio(199_999.0, 22_000.0, DEFAULT_NOW_MS);
        st.hl_portfolios.insert(w1, Ok(updated_port));
    }
    for prod in &hub.state.read().hl_user_fills_producers {
        prod.mark_gap();
    }
    for prod in &hub.state.read().hl_clearinghouse_producers {
        prod.mark_gap();
    }
    h.pump_frames(8, 16.6);
    assert!(h.spy.toasts().is_empty());
    assert!(audio.recorded_cues().is_empty());

    let live_fill = HyperliquidUserFill {
        address: w1,
        listing: btc_perp(),
        tid: 77_777,
        oid: 77_777,
        hash: Some(tx_hash(77_777)),
        timestamp: ts(DEFAULT_NOW_MS + 1_000),
        side: TradeSide::Buy,
        quantity: dec(2.0),
        price: dec(65_000.0),
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: dec(5.0),
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: false,
        direction: Some(HyperliquidFillDirection::OpenLong),
    };
    for prod in &hub.state.read().hl_user_fills_producers {
        let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
            is_snapshot: false,
            fills: vec![live_fill.clone()],
        });
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        !harness.spy.toasts().is_empty()
    });

    clock.advance_ms(POST_ACTIVITY_DEBOUNCE_MS);
    if let Some(svc) = widget_mut(&mut h).service_mut() {
        svc.notify_clock_changed();
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .wallets
            .get(&w1)
            .and_then(|st| st.vaults.first())
            .is_some_and(|v| v.equity == dec(44_444.0))
    });

    {
        let mut st = hub.state.write();
        st.hl_vault_equities.insert(
            w1,
            Ok(vec![HyperliquidVaultEquity {
                vault_address: addr(99),
                equity: dec(55_555.0),
                locked_until: None,
            }]),
        );
    }
    clock.advance_ms(PORTFOLIO_REFRESH_INTERVAL_MS);
    if let Some(svc) = widget_mut(&mut h).service_mut() {
        svc.notify_clock_changed();
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .wallets
            .get(&w1)
            .and_then(|st| st.vaults.first())
            .is_some_and(|v| v.equity == dec(55_555.0))
    });

    h.click_a11y(accesskit::Role::Button, "Hide balances (Privacy mode)");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().privacy_mode);
    assert_contains_text(h.window(), PRIVACY_MASK);

    h.spy.clear_toasts();
    let masked_fill = HyperliquidUserFill {
        address: w1,
        listing: btc_perp(),
        tid: 77_778,
        oid: 77_778,
        hash: Some(tx_hash(77_778)),
        timestamp: ts(DEFAULT_NOW_MS + 2_000),
        side: TradeSide::Sell,
        quantity: dec(2.0),
        price: dec(66_000.0),
        start_position: dec(2.0),
        closed_pnl: dec(2_000.0),
        fee: dec(5.0),
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: false,
        direction: Some(HyperliquidFillDirection::CloseLong),
    };
    for prod in &hub.state.read().hl_user_fills_producers {
        let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
            is_snapshot: false,
            fills: vec![masked_fill.clone()],
        });
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        !harness.spy.toasts().is_empty()
    });
    let toasts = h.spy.toasts();
    let toast_detail = toasts[0].detail.as_deref().unwrap_or("");
    assert!(toast_detail.contains(PRIVACY_MASK));

    h.click_text("Privacy Whale");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), PRIVACY_MASK);
    h.click_text("Positions");
    h.pump_until_idle(40);
    assert_contains_text(h.window(), PRIVACY_MASK);
    assert_contains_text(h.window(), "%");
    assert_contains_text(h.window(), "10x C");

    h.runtime.block_on(hub.disconnect(VenueId::Hyperliquid));
    h.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Unloaded);
    h.bump_catalog();
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Hyperliquid Disconnected");
    assert_eq!(hub.hl_sub_counts().clearinghouse.active, 0);
    assert_eq!(widget_ref(&h).config_ref().wallets.len(), 1);

    h.runtime
        .block_on(hub.load(VenueId::Hyperliquid))
        .expect("reload");
    h.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    h.bump_catalog();
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .wallets
            .get(&w1)
            .is_some_and(|st| st.initial_loaded)
    });
    assert!(hub.hl_sub_counts().clearinghouse.active > 0);
    assert_eq!(widget_ref(&h).config_ref().wallets.len(), 1);

    push_fast_prices(&hub, &[(&btc_perp(), 67_000.0), (&hype_spot(), 26.0)]);
    h.pump_frames(4, 16.6);
}

#[test]
fn hl_gate2_unaliased_wallet_dropdown_privacy_mask() {
    let hub = setup_hl_hub();
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let w1 = addr(1);
    let w2 = addr(2);
    seed_rich_wallet(&hub, w1, DEFAULT_NOW_MS, 10, 1.0);
    seed_rich_wallet(&hub, w2, DEFAULT_NOW_MS, 10, 0.8);
    let mut cfg = HyperliquidWalletConfig {
        privacy_mode: true,
        ..HyperliquidWalletConfig::default()
    };
    cfg.wallets.push(WalletEntry {
        address: w1,
        alias: SmolStr::new_static(""),
        note: SmolStr::new_static(""),
        tags: Vec::new(),
        color_index: 0,
        alerts_enabled: true,
    });
    cfg.wallets.push(WalletEntry {
        address: w2,
        alias: SmolStr::new_static("Named Two"),
        note: SmolStr::new_static(""),
        tags: Vec::new(),
        color_index: 1,
        alerts_enabled: true,
    });

    let mut h = make_wallet_harness(hub, clock, audio, cfg, (1280.0, 800.0), None);
    wait_until_wallets_loaded(&mut h, &[w1, w2]);

    h.click_text("Live activity");
    h.pump_until_idle(40);
    h.click_text("All wallets");
    h.pump_until_idle(30);
    assert_contains_text(h.window(), PRIVACY_MASK);
    assert_not_contains_text(h.window(), "0x0101");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    h.click_text("Named Two");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).stage(), WorkspaceStage::Detail(w2));
    let select_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some("Named Two") && n.width > 80.0)
        .expect("detail wallet select");
    h.click(
        select_btn.x + select_btn.width * 0.5,
        select_btn.y + select_btn.height * 0.5,
    );
    h.pump_until_idle(30);
    assert_contains_text(h.window(), PRIVACY_MASK);
    assert_not_contains_text(h.window(), "0x0101");
}
