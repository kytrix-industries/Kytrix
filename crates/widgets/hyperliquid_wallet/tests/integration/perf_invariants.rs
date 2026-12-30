use std::time::Duration;

use i18n::locale::Locale;
use market_model::{
    hyperliquid::{HyperliquidFillDirection, HyperliquidUserFill, HyperliquidWalletUpdate},
    market::TradeSide,
};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers},
    headless::{effective_opacity, node_effective_screen_rect},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme,
};
use widget::{
    headless::assertions::{assert_no_zero_size_canvases, assert_not_blank},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_hyperliquid_wallet::{
    config::{
        ActiveScope, ActivitySubTab, DomainTab, HistoryWindow, HyperliquidWalletConfig,
        OrdersSubTab, PositionsSubTab,
    },
    coordinator::CoordinatorConfig,
    model::ACTIVITY_RING_CAP,
    view::actions::{reset_telemetry_counters, telemetry_counters},
    widget::{HyperliquidWalletWidget, WIDGET_ID},
};

use crate::fixtures::{
    BASE_NOW_MS, CountingMarketHub, MountedWalletEnv, addr, click_effective_node, dec,
    descendants_of, hl_widget, hydrate_all_seeded_wallets, make_fast_ctxs, mount_wallet_env,
    perp_listing, right_click_node, seed_rich_wallets_hub, seed_wallets_book, ts, tx_hash,
};

fn spawn_50_wallet_env(config: HyperliquidWalletConfig, fills_w1: usize) -> MountedWalletEnv {
    let book = seed_wallets_book(50, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 50, fills_w1, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        config,
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
    env
}

#[test]
fn inv_01_idle_60_frames_zero_layout_zero_paint() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 48);
    env.harness.pump_until_idle(60);
    let nodes0 = env.harness.dom_nodes().len();
    for i in 0..60 {
        let out = env.harness.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "AllWallets Overview idle frame {i} was not idle: {out:?}"
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }

    let mut an_env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Analytics,
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    an_env.harness.pump_until_idle(60);
    let an_nodes0 = an_env.harness.dom_nodes().len();
    for i in 0..60 {
        let out = an_env.harness.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "SingleWallet Analytics idle frame {i} was not idle: {out:?}"
        );
        assert_eq!(an_env.harness.dom_nodes().len(), an_nodes0);
    }
}

#[test]
fn inv_02_50_wallet_fast_tick_zero_node_churn_zero_layout() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 24);
    env.harness.pump_until_idle(60);
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for step in 1..=20u64 {
        env.coord.inject_fast_contexts(make_fast_ctxs(step));
        let out = env.harness.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "50-wallet fast tick step {step} triggered layout: {out:?}"
        );
        assert_eq!(
            env.harness.dom_nodes().len(),
            nodes0,
            "50-wallet fast tick step {step} caused DOM node churn"
        );
    }
    let c = telemetry_counters();
    assert_eq!(c.header_rebuilds, 0);
    assert_eq!(c.sidebar_rebuilds, 0);
    assert_eq!(c.toolbar_rebuilds, 0);
    assert_eq!(c.kpi_rebuilds, 0);
    assert_eq!(c.overview_table_rebuilds, 0);
    assert_eq!(c.overview_card_rebuilds, 0);
    assert_eq!(c.table_rebuilds, 0);
    assert_eq!(c.analytics_rebuilds, 0);
    assert_eq!(c.incremental_coin_revals, 20);
}

#[test]
fn inv_03_50_wallet_single_fast_ctx_and_8_slot_ws_hard_cap() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        let counts = env.hub.inner.hl_sub_counts();
        counts.fast_ctx.active == 1 && counts.clearinghouse.active == 8
    });
    let counts = env.hub.inner.hl_sub_counts();
    assert_eq!(
        counts.fast_ctx.active, 1,
        "must keep exactly 1 fast_ctx stream"
    );
    assert!(
        counts.clearinghouse.active <= 8,
        "unique-user WS clearinghouse streams must never exceed 8, got {}",
        counts.clearinghouse.active
    );
    let snap = env.coord.slot_snapshot();
    assert_eq!(snap.active_ws_count, 8);
    assert_eq!(snap.permanent_ws.len(), 8);
    assert_eq!(snap.rest_background.len(), 42);
}

#[test]
fn inv_04_draw_calls_bounded_all_5_tabs_wide_and_narrow() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    let tabs = [
        ("Overview", 64usize, 48usize),
        ("Positions & Assets", 64, 48),
        ("Orders & TWAP", 64, 48),
        ("Activity & Flows", 64, 48),
        ("Analytics", 72, 48),
    ];
    for (tab, wide_cap, narrow_cap) in tabs {
        env.harness.resize(1280.0, 800.0);
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(40);
        let wide_dc = env.harness.window().last_render_stats().draw_calls;
        assert!(
            wide_dc > 0 && wide_dc <= wide_cap,
            "wide tab {tab:?} draw_calls={wide_dc} out of (0, {wide_cap}]"
        );

        env.harness.resize(420.0, 340.0);
        env.harness.pump_until_idle(40);
        let narrow_dc = env.harness.window().last_render_stats().draw_calls;
        assert!(
            narrow_dc > 0 && narrow_dc <= narrow_cap,
            "narrow tab {tab:?} draw_calls={narrow_dc} out of (0, {narrow_cap}]"
        );
    }
}

#[test]
fn inv_05_2k_row_table_scroll_zero_node_churn_zero_layout() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Activity,
            activity_subtab: ActivitySubTab::Fills,
            ..HyperliquidWalletConfig::default()
        },
        2_000,
    );
    env.harness.pump_until_idle(40);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len(),
        2_000
    );
    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();
    let tr = env.harness.rect_of(table_host);
    let sx = tr.origin.x.0 + tr.size.width.0 * 0.5;
    let sy = tr.origin.y.0 + tr.size.height.0 * 0.5;
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    let mut layout_frames = 0usize;
    for _ in 0..20 {
        env.harness.wheel_px(sx, sy, 0.0, 140.0, Modifiers::empty());
        let out = env.harness.pump_frame(16.6);
        if out.did_layout {
            layout_frames += 1;
        }
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .scroll_y()
            > 100.0
    );
    assert_eq!(
        layout_frames, 0,
        "2k-row table scroll must trigger 0 layout frames"
    );
    assert_eq!(telemetry_counters().table_rebuilds, 0);
}

#[test]
fn inv_06_50_wallet_overview_table_and_cards_scroll_zero_churn() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(40);
    let ov_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .overview_host();
    let ov_r = env.harness.rect_of(ov_host);
    let sx = ov_r.origin.x.0 + ov_r.size.width.0 * 0.5;
    let sy = ov_r.origin.y.0 + ov_r.size.height.0 * 0.5;

    let nodes_t0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..15 {
        env.harness.wheel_px(sx, sy, 0.0, 120.0, Modifiers::empty());
        assert_eq!(env.harness.dom_nodes().len(), nodes_t0);
    }
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .overview()
            .scroll_y()
            > 50.0
    );
    assert_eq!(telemetry_counters().overview_table_rebuilds, 0);

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(40);
    let nodes_c0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..15 {
        env.harness.wheel_px(sx, sy, 0.0, 120.0, Modifiers::empty());
        assert_eq!(env.harness.dom_nodes().len(), nodes_c0);
    }
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .overview()
            .scroll_y()
            > 50.0
    );
    assert_eq!(telemetry_counters().overview_card_rebuilds, 0);
}

#[test]
fn inv_07_sidebar_50_wallet_scroll_and_search_filter_zero_churn() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(40);
    let (sb_list, search_root, search_text) = {
        let sh = hl_widget(&env.harness, &env.harness.primary_pane).shell();
        (
            sh.sidebar_list_host(),
            sh.sidebar_search_input().root(),
            sh.sidebar_search_input().text_node(),
        )
    };
    let sbr = env.harness.rect_of(sb_list);
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..15 {
        env.harness.wheel_px(
            sbr.origin.x.0 + sbr.size.width.0 * 0.5,
            sbr.origin.y.0 + sbr.size.height.0 * 0.5,
            0.0,
            100.0,
            Modifiers::empty(),
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .shell()
            .sidebar_scroll_y()
            > 50.0
    );
    env.harness.click_node(search_text);
    env.harness.type_text("Wallet 2");
    env.harness.pump_until_idle(30);
    let clear_btn = descendants_of(env.harness.window(), search_root)
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::Button))
        .expect("search clear button");
    env.harness.click(
        clear_btn.x + clear_btn.width * 0.5,
        clear_btn.y + clear_btn.height * 0.5,
    );
    env.harness.pump_until_idle(30);
    let c = telemetry_counters();
    assert_eq!(c.sidebar_rebuilds, 0);
    assert_eq!(c.header_rebuilds, 0);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
}

#[test]
fn inv_08_chart_hover_crosshair_scrub_zero_base_rebuild_zero_layout_zero_churn() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Analytics,
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    env.harness.pump_until_idle(40);
    let (eq_host, daily_host, coin_host) = {
        let an = hl_widget(&env.harness, &env.harness.primary_pane).analytics();
        (an.eq_host(), an.daily_host(), an.coin_host())
    };
    let eq_r = node_effective_screen_rect(env.harness.window(), eq_host).expect("eq rect");
    let daily_r = node_effective_screen_rect(env.harness.window(), daily_host).expect("daily rect");
    let coin_r = node_effective_screen_rect(env.harness.window(), coin_host).expect("coin rect");

    env.harness.hover(
        eq_r.origin.x.0 + 70.0,
        eq_r.origin.y.0 + eq_r.size.height.0 * 0.5,
    );
    env.harness.pump_until_idle(20);
    assert!(
        descendants_of(env.harness.window(), env.harness.window().portal_root())
            .into_iter()
            .any(|n| {
                n.visible
                    && n.text.as_deref() == Some("Drawdown")
                    && effective_opacity(env.harness.window(), n.id) > 0.5
            }),
        "inv_08 requires equity hover card to be genuinely visible before scrub"
    );
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();

    for rect in [eq_r, daily_r, coin_r] {
        let y = rect.origin.y.0 + rect.size.height.0 * 0.5;
        let x0 = rect.origin.x.0 + 66.0;
        let span = (rect.size.width.0 - 84.0).max(20.0);
        for step in 0..20 {
            let x = x0 + span * (step as f32 / 19.0);
            env.harness.headless.inject_input(
                env.harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = env.harness.pump_frame(16.6);
            assert!(
                !out.did_layout,
                "chart crosshair scrub step {step} caused layout: {out:?}"
            );
            assert_eq!(env.harness.dom_nodes().len(), nodes0);
        }
    }
    let c = telemetry_counters();
    assert_eq!(c.chart_base_rebuilds, 0);
    assert_eq!(c.hover_card_rebuilds, 0);
}

#[test]
fn inv_09_chart_hover_same_bucket_y_follow_motion_only_zero_batch_rebuild() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Analytics,
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    env.harness.pump_until_idle(40);
    let eq_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .analytics()
        .eq_host();
    let eq_r = node_effective_screen_rect(env.harness.window(), eq_host).expect("eq rect");
    let x = eq_r.origin.x.0 + eq_r.size.width.0 * 0.5;
    let y0 = eq_r.origin.y.0 + eq_r.size.height.0 * 0.35;
    env.harness.hover(x, y0);
    env.harness.pump_until_idle(20);
    let portal_dd = descendants_of(env.harness.window(), env.harness.window().portal_root())
        .into_iter()
        .find(|n| {
            n.visible
                && n.text.as_deref() == Some("Drawdown")
                && effective_opacity(env.harness.window(), n.id) > 0.5
        });
    assert!(
        portal_dd.is_some(),
        "hovering eq_host at ({x}, {y0}) (eq_r={eq_r:?}) must reveal equity hover card in portal"
    );
    let hc_rect_0 = node_effective_screen_rect(
        env.harness.window(),
        portal_dd.expect("portal hover card").id,
    );
    let batch0 = env.harness.headless.batch_rebuilds(env.harness.win);
    for step in 1..=8 {
        let y = y0 + (step as f32) * 5.0;
        env.harness.headless.inject_input(
            env.harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = env.harness.pump_frame(16.6);
        assert!(
            out.motion_only_update && !out.did_layout && !out.did_paint,
            "same-bucket Y follow step {step} must be pure motion_only_update (eq_r={eq_r:?}, x={x}, y={y}, hc_rect_0={hc_rect_0:?}), got {out:?}"
        );
    }
    assert_eq!(
        env.harness.headless.batch_rebuilds(env.harness.win) - batch0,
        0,
        "same-bucket Y follow must trigger 0 batch rebuilds"
    );
}

#[test]
fn inv_10_chart_hover_subpixel_jitter_noop() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Analytics,
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    env.harness.pump_until_idle(40);
    let eq_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .analytics()
        .eq_host();
    let eq_r = node_effective_screen_rect(env.harness.window(), eq_host).expect("eq rect");
    let cx = eq_r.origin.x.0 + eq_r.size.width.0 * 0.5;
    let cy = eq_r.origin.y.0 + eq_r.size.height.0 * 0.5;
    env.harness.hover(cx, cy);
    env.harness.pump_until_idle(20);

    for step in 0..10 {
        let dx = if step % 2 == 0 { 0.15 } else { -0.15 };
        let dy = if step % 2 == 0 { -0.15 } else { 0.15 };
        env.harness.headless.inject_input(
            env.harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(cx + dx), px(cy + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = env.harness.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "±0.15px subpixel jitter step {step} must be a no-op, got {out:?}"
        );
    }
}

#[test]
fn inv_11_treemap_hover_sweep_zero_node_churn_zero_base_rebuild() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Analytics,
            analytics_show_drawdown: false,
            ..HyperliquidWalletConfig::default()
        },
        36,
    );
    env.harness.pump_until_idle(40);
    let an_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .analytics_host();
    let treemap_tile = descendants_of(env.harness.window(), an_host)
        .into_iter()
        .find(|n| {
            n.visible && n.text.as_deref() == Some("BTC") && n.width > 10.0 && n.height > 10.0
        })
        .expect("treemap BTC tile");
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for step in 0..10 {
        env.harness.hover(
            treemap_tile.x + (step as f32) * 18.0,
            treemap_tile.y + treemap_tile.height * 0.5,
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }
    let c = telemetry_counters();
    assert_eq!(c.analytics_rebuilds, 0);
    assert_eq!(c.hover_card_rebuilds, 0);
}

#[test]
fn inv_12_sidebar_collapse_expand_roundtrip_zero_leak_zero_header_rebuild() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(40);
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..10 {
        env.harness
            .click_a11y(accesskit::Role::Button, "Collapse sidebar");
        env.harness.pump_until_idle(25);
        env.harness
            .click_a11y(accesskit::Role::Button, "Expand sidebar");
        env.harness.pump_until_idle(25);
    }
    let c = telemetry_counters();
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
    assert_eq!(c.header_rebuilds, 0);
    assert_eq!(c.toolbar_rebuilds, 0);
}

#[test]
fn inv_13_overview_dual_view_switch_zero_node_leak() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(40);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(30);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Comparison table");
    env.harness.pump_until_idle(30);

    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..10 {
        env.harness
            .click_a11y(accesskit::Role::RadioButton, "Card grid");
        env.harness.pump_until_idle(25);
        env.harness
            .click_a11y(accesskit::Role::RadioButton, "Comparison table");
        env.harness.pump_until_idle(25);
    }
    let c = telemetry_counters();
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
    assert_eq!(c.header_rebuilds, 0);
    assert_eq!(c.overview_table_rebuilds, 0);
    assert_eq!(c.overview_card_rebuilds, 0);
}

#[test]
fn inv_14_5_domain_tab_cycle_bounded_nodes_zero_overlay_leak() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 32);
    let tabs = [
        "Overview",
        "Positions & Assets",
        "Orders & TWAP",
        "Activity & Flows",
        "Analytics",
    ];
    for tab in tabs {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(30);
    }
    env.harness.click_a11y(accesskit::Role::Tab, "Overview");
    env.harness.pump_until_idle(30);

    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..3 {
        for tab in tabs {
            env.harness.click_a11y(accesskit::Role::Tab, tab);
            env.harness.pump_until_idle(25);
            if tab == "Positions & Assets" {
                for sub in PositionsSubTab::ALL {
                    let lbl = match sub {
                        PositionsSubTab::Perps => "Perps",
                        PositionsSubTab::Spot => "Spot",
                        PositionsSubTab::VaultsAndStaking => "Vaults & Staking",
                        PositionsSubTab::BorrowLend => "Borrow / Lend",
                    };
                    env.harness.click_a11y(accesskit::Role::RadioButton, lbl);
                    env.harness.pump_until_idle(20);
                }
            } else if tab == "Orders & TWAP" {
                for sub in OrdersSubTab::ALL {
                    let lbl = match sub {
                        OrdersSubTab::OpenOrders => "Open orders",
                        OrdersSubTab::Twap => "TWAP",
                        OrdersSubTab::HistoricalOrders => "Historical",
                    };
                    env.harness.click_a11y(accesskit::Role::RadioButton, lbl);
                    env.harness.pump_until_idle(20);
                }
            } else if tab == "Activity & Flows" {
                for sub in ActivitySubTab::ALL {
                    let lbl = match sub {
                        ActivitySubTab::LiveFeed => "Live feed",
                        ActivitySubTab::Fills => "Fills",
                        ActivitySubTab::Funding => "Funding",
                        ActivitySubTab::Ledger => "Transfers & Ledger",
                    };
                    env.harness.click_a11y(accesskit::Role::RadioButton, lbl);
                    env.harness.pump_until_idle(20);
                }
            }
        }
    }
    env.harness.click_a11y(accesskit::Role::Tab, "Overview");
    env.harness.pump_until_idle(30);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
    assert_eq!(env.harness.window().open_overlay_count(), 0);
    assert_eq!(telemetry_counters().header_rebuilds, 0);
}

#[test]
fn inv_15_privacy_toggle_zero_node_churn_zero_layout() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 32);
    let privacy_btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .privacy_btn()
        .root();

    for tab in ["Overview", "Positions & Assets", "Analytics"] {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(30);
        let nodes0 = env.harness.dom_nodes().len();
        reset_telemetry_counters();
        for _ in 0..4 {
            let pr = node_effective_screen_rect(env.harness.window(), privacy_btn)
                .expect("privacy btn rect");
            env.harness.headless.click(
                env.harness.win,
                pr.origin.x.0 + pr.size.width.0 * 0.5,
                pr.origin.y.0 + pr.size.height.0 * 0.5,
            );
            let out = env.harness.pump_frame(16.6);
            assert!(
                !out.did_layout,
                "privacy toggle on tab {tab:?} triggered layout: {out:?}"
            );
            assert_eq!(env.harness.dom_nodes().len(), nodes0);
        }
        let c = telemetry_counters();
        assert_eq!(c.header_rebuilds, 0);
        assert_eq!(c.sidebar_rebuilds, 0);
        assert_eq!(c.toolbar_rebuilds, 0);
        assert_eq!(c.table_rebuilds, 0);
        assert_eq!(c.analytics_rebuilds, 0);
    }
}

#[test]
fn inv_16_live_feed_500_ring_burst_bounded_memory_zero_churn() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            active_tab: DomainTab::Activity,
            activity_subtab: ActivitySubTab::LiveFeed,
            ..HyperliquidWalletConfig::default()
        },
        16,
    );
    env.harness.pump_until(Duration::from_secs(2), |_| {
        !env.hub
            .inner
            .state
            .read()
            .hl_user_fills_producers
            .is_empty()
    });
    env.harness.pump_until_idle(30);
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();

    let mut tid = 700_000u64;
    for burst in 0..10u64 {
        let mut batch = Vec::with_capacity(60);
        for j in 0..60u64 {
            tid += 1;
            batch.push(HyperliquidUserFill {
                address: addr(1),
                listing: perp_listing("BTC"),
                tid,
                oid: tid,
                hash: Some(tx_hash(tid)),
                timestamp: ts(BASE_NOW_MS + (burst * 60 + j) as i64 * 100),
                side: TradeSide::Buy,
                quantity: dec(0.25),
                price: dec(95_000.0),
                start_position: dec(1.0),
                closed_pnl: dec(150.0),
                fee: dec(5.0),
                fee_token: SmolStr::new_static("USDC"),
                builder_fee: None,
                twap_id: None,
                crossed: true,
                liquidation: None,
                direction: Some(HyperliquidFillDirection::OpenLong),
            });
        }
        {
            let st = env.hub.inner.state.read();
            if let Some(prod) = st.hl_user_fills_producers.first() {
                let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
                    is_snapshot: false,
                    fills: batch,
                });
            }
        }
        env.harness.pump_until(Duration::from_secs(2), |_| {
            env.coord
                .read_state(|s| s.activity_seq >= ((burst + 1) * 60))
        });
        env.harness.pump_frames(2, 16.6);
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }
    let ring_len = env.coord.read_state(|s| s.activity_ring.len());
    assert_eq!(ring_len, ACTIVITY_RING_CAP);
    assert_eq!(telemetry_counters().table_rebuilds, 0);
}

#[test]
fn inv_17_freeze_sort_on_hover_zero_sort_recompute_until_leave() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Positions,
            ..HyperliquidWalletConfig::default()
        },
        16,
    );
    env.harness.pump_until_idle(30);
    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();
    let row0 = descendants_of(env.harness.window(), table_host)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .expect("row0");
    let r0 = node_effective_screen_rect(env.harness.window(), row0.id).expect("r0");
    env.harness
        .hover(r0.origin.x.0 + 40.0, r0.origin.y.0 + r0.size.height.0 * 0.5);
    env.harness.pump_until_idle(20);
    assert!(hl_widget(&env.harness, &env.harness.primary_pane).is_table_hover_frozen());

    reset_telemetry_counters();
    for step in 1..=10u64 {
        env.coord.inject_fast_contexts(make_fast_ctxs(step));
        env.harness.pump_frame(16.6);
    }
    assert_eq!(
        telemetry_counters().sort_recomputes,
        0,
        "hover-frozen ticks must trigger 0 sort recomputes"
    );

    env.harness.hover(4.0, 4.0);
    env.harness.pump_until_idle(25);
    assert!(!hl_widget(&env.harness, &env.harness.primary_pane).is_table_hover_frozen());
}

#[test]
fn inv_18_focus_borrow_ws_teardown_and_full_8_no_eviction() {
    let book_5 = seed_wallets_book(12, 5, false);
    let hub_5 = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub_5, 12, 12, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book_5,
        hub_5,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[]);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.hub.inner.hl_sub_counts().clearinghouse.active == 5
    });

    let sb_list = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .sidebar_list_host();
    let rest_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest row");
    click_effective_node(&mut env.harness, rest_row.id);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.hub.inner.hl_sub_counts().clearinghouse.active == 6
    });

    let rest_row_2 = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest row to leave");
    click_effective_node(&mut env.harness, rest_row_2.id);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.hub.inner.hl_sub_counts().clearinghouse.active == 5
    });

    let mut env8 = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 12);
    env8.harness.pump_until(Duration::from_secs(2), |_| {
        env8.hub.inner.hl_sub_counts().clearinghouse.active == 8
    });
    let perm_before = env8.coord.slot_snapshot().permanent_ws;
    let sb8 = hl_widget(&env8.harness, &env8.harness.primary_pane)
        .shell()
        .sidebar_list_host();
    let r9 = descendants_of(env8.harness.window(), sb8)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest at 8/8");
    click_effective_node(&mut env8.harness, r9.id);
    env8.harness.pump_until_idle(30);
    assert_eq!(env8.coord.slot_snapshot().permanent_ws, perm_before);
    assert_eq!(env8.hub.inner.hl_sub_counts().clearinghouse.active, 8);
}

#[test]
fn inv_19_covering_history_window_cache_zero_extra_rpc() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Activity,
            activity_subtab: ActivitySubTab::Fills,
            history_window: HistoryWindow::D90,
            ..HyperliquidWalletConfig::default()
        },
        32,
    );
    let c = env.coord.clone();
    env.harness.runtime.block_on(async move {
        let _ = c.ensure_history_window(addr(1), HistoryWindow::D90).await;
    });
    env.harness.pump_until_idle(30);

    let rpcs_after_90d = env.hub.rpc_counts().user_fills_by_time;
    let windows = [
        ("30D", HistoryWindow::D30),
        ("7D", HistoryWindow::D7),
        ("24H", HistoryWindow::H24),
    ];
    let mut cur_lbl = "90D";
    for (next_lbl, expected_win) in windows {
        env.harness.click_text(cur_lbl);
        env.harness.pump_until_idle(20);
        env.harness.click_text(next_lbl);
        env.harness.pump_until_idle(30);
        assert_eq!(
            hl_widget(&env.harness, &env.harness.primary_pane)
                .config_ref()
                .history_window,
            expected_win
        );
        cur_lbl = next_lbl;
    }
    env.harness.pump_frames(6, 16.6);
    assert_eq!(
        env.hub.rpc_counts().user_fills_by_time,
        rpcs_after_90d,
        "narrowing 90D -> 30D -> 7D -> 24H must issue ZERO extra user_fills_by_time RPCs"
    );
}

#[test]
fn inv_20_hidden_workspace_and_unmount_zero_work_zero_popup_leak() {
    let book = seed_wallets_book(10, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 16, BASE_NOW_MS);

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HyperliquidWalletWidget>()
        .expect("register widget");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(
                VersionedWidgetConfig::encode(&HyperliquidWalletConfig::default()).expect("enc"),
            ),
        },
        follow_group: None,
    };
    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let empty_pane = PaneSpec::empty();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a,
                name: SmolStr::new_static("HL-WS"),
                layout: WorkspaceLayout::Pane { pane },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Empty-WS"),
                layout: WorkspaceLayout::Pane { pane: empty_pane },
            },
        ],
        widget_defaults: Default::default(),
    };

    let coord_cell: std::sync::Arc<
        parking_lot::Mutex<
            Option<
                std::sync::Arc<
                    widget_hyperliquid_wallet::coordinator::HyperliquidWalletCoordinator,
                >,
            >,
        >,
    > = std::sync::Arc::new(parking_lot::Mutex::new(None));
    let coord_cb = std::sync::Arc::clone(&coord_cell);
    let hub_cb = std::sync::Arc::clone(&hub);
    let book_cb = std::sync::Arc::clone(&book);
    let clock = std::sync::Arc::new(widget_hyperliquid_wallet::clock::ManualWalletClock::new(
        BASE_NOW_MS,
    ));
    let clock_cb = std::sync::Arc::clone(&clock);
    let mut h = widget::headless::harness::WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        ui::headless::HeadlessBackend::Auto,
        move |rt, services, host| {
            host.venue_states.sync_from_directory(hub_cb.as_ref());
            services.insert::<dyn market_model::ports::HyperliquidWalletSource>(
                std::sync::Arc::clone(&hub_cb)
                    as std::sync::Arc<dyn market_model::ports::HyperliquidWalletSource>,
            );
            services.insert::<dyn market_model::ports::MarketDataSource>(std::sync::Arc::clone(
                &hub_cb,
            )
                as std::sync::Arc<dyn market_model::ports::MarketDataSource>);
            services
                .insert::<dyn market_model::ports::CatalogReader>(std::sync::Arc::clone(&hub_cb)
                    as std::sync::Arc<dyn market_model::ports::CatalogReader>);
            services
                .insert::<dyn market_model::ports::VenueDirectory>(std::sync::Arc::clone(&hub_cb)
                    as std::sync::Arc<dyn market_model::ports::VenueDirectory>);
            services
                .insert::<widget_hyperliquid_wallet::address_book::HyperliquidAddressBookStore>(
                    std::sync::Arc::clone(&book_cb),
                );
            let coord = widget_hyperliquid_wallet::coordinator::HyperliquidWalletCoordinator::new(
                CoordinatorConfig::deterministic_test(),
                rt.clone(),
                book_cb,
                hub_cb.sources(),
                Some(clock_cb as std::sync::Arc<dyn widget_hyperliquid_wallet::clock::WalletClock>),
            );
            *coord_cb.lock() = Some(std::sync::Arc::clone(&coord));
            services
                .insert::<widget_hyperliquid_wallet::coordinator::HyperliquidWalletCoordinator>(
                    coord,
                );
        },
    );
    let coord = coord_cell.lock().clone().expect("coord");
    h.pump_until_idle(30);

    let alerts_btn = hl_widget(&h, &h.primary_pane).shell().alerts_btn().root();
    click_effective_node(&mut h, alerts_btn);
    h.pump_until_idle(20);
    assert!(h.window().has_open_popups());

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws_b, window, reactive, &h.registry, &h.host,)
        );
    }
    h.pump_until_idle(30);
    assert!(
        !h.window().has_open_popups(),
        "switching away from workspace must dismiss open popups"
    );

    let rpcs_before = hub.rpc_counts();
    clock.advance_secs(120);
    for _ in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(!out.did_paint, "hidden workspace must perform 0 paints");
    }
    assert_eq!(
        hub.rpc_counts().perp_state,
        rpcs_before.perp_state,
        "hidden workspace must issue 0 REST polls"
    );

    coord.shutdown();
    h.pump_until(Duration::from_secs(2), |_| {
        hub.inner.hl_sub_counts().clearinghouse.active == 0
    });
}

#[test]
fn inv_21_overlays_open_close_zero_dom_leak() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(40);
    let nodes0 = env.harness.dom_nodes().len();

    let alerts_btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .alerts_btn()
        .root();
    click_effective_node(&mut env.harness, alerts_btn);
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_alerts_open()
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);

    env.harness
        .click_a11y(accesskit::Role::Button, "Add / Manage");
    env.harness.pump_until_idle(60);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_manage_open()
    );
    let manage_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .manage_modal_root()
        .expect("manage root");
    let edit_btn = descendants_of(env.harness.window(), manage_root)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Edit wallet")
        })
        .expect("edit wallet button");
    click_effective_node(&mut env.harness, edit_btn.id);
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_edit_wallet_open()
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_edit_wallet_open()
    );
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_manage_open()
    );

    env.harness.click_a11y(accesskit::Role::Tab, "Bundles");
    env.harness.pump_until_idle(25);
    env.harness
        .click_a11y(accesskit::Role::Button, "New bundle");
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_bundle_modal_open()
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_bundle_modal_open()
    );
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_manage_open()
    );

    env.harness.click_a11y(accesskit::Role::Tab, "Wallets");
    env.harness.pump_until_idle(25);
    let del_btn = descendants_of(env.harness.window(), manage_root)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Delete wallet")
        })
        .expect("delete wallet button");
    click_effective_node(&mut env.harness, del_btn.id);
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_confirm_open()
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);

    let sb_list = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .sidebar_list_host();
    let rest_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest row");
    right_click_node(&mut env.harness, rest_row.id);
    env.harness.pump_until_idle(20);
    env.harness.click_text("Upgrade to live WS");
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_swap_open()
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);

    right_click_node(&mut env.harness, rest_row.id);
    env.harness.pump_until_idle(20);
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);

    assert_eq!(env.harness.window().open_overlay_count(), 0);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
}

#[test]
fn inv_22_theme_scheme_and_locale_switch_zero_node_churn() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            active_tab: DomainTab::Positions,
            ..HyperliquidWalletConfig::default()
        },
        32,
    );
    env.harness.pump_until_idle(40);
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();

    env.harness.set_market_scheme(MarketColorScheme::Asia);
    env.harness.pump_until_idle(30);
    env.harness
        .set_market_scheme(MarketColorScheme::International);
    env.harness.pump_until_idle(30);
    env.harness.set_language(Locale::ZhCn);
    env.harness.pump_until_idle(30);
    env.harness.set_language(Locale::En);
    env.harness.pump_until_idle(30);

    let c = telemetry_counters();
    assert_eq!(
        env.harness.dom_nodes().len(),
        nodes0,
        "theme/locale switch must cause 0 net DOM node churn"
    );
    assert_eq!(
        c.header_rebuilds, 0,
        "theme/locale switch must update header in place with 0 header_rebuilds"
    );
    assert_eq!(
        c.table_rebuilds, 0,
        "theme/locale switch must cause 0 table_rebuilds"
    );
}

#[test]
fn inv_23_3_tier_resize_storm_and_dpr_zero_overlap() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Positions,
            ..HyperliquidWalletConfig::default()
        },
        32,
    );
    env.harness.pump_until_idle(40);
    let nodes0 = env.harness.dom_nodes().len();

    let storm = [
        (1280.0f32, 800.0f32, 1.0f32),
        (740.0, 680.0, 1.75),
        (420.0, 340.0, 1.0),
        (360.0, 280.0, 1.75),
        (1280.0, 800.0, 1.75),
        (1280.0, 800.0, 1.0),
    ];
    for (w, h, dpr) in storm {
        env.harness.headless.resize_window(
            env.harness.win,
            LogicalSize::new(px(w), px(h)),
            ScaleFactor::new(dpr),
        );
        env.harness.pump_until_idle(35);
        assert_not_blank(&env.harness.readback());
        env.harness.assert_rendered_text_integrity();
        assert_no_zero_size_canvases(env.harness.window());
    }
    assert!(
        env.harness.dom_nodes().len() <= nodes0 + 32,
        "3-tier resize storm must keep DOM nodes tightly bounded (start={nodes0}, end={})",
        env.harness.dom_nodes().len()
    );
}

#[test]
fn inv_24_reduce_motion_zero_flash_spring_tail() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.set_reduce_motion(true);
    env.harness.pump_until_idle(30);

    env.coord.inject_fast_contexts(make_fast_ctxs(1));
    let out1 = env.harness.pump_frame(16.6);
    assert!(out1.did_paint);
    assert!(
        !env.harness.window().has_active_animations(),
        "reduce_motion must leave zero active flash animations"
    );
    let out2 = env.harness.pump_frame(16.6);
    assert!(
        out2.idle && !out2.did_layout && !out2.did_paint,
        "reduce_motion tick must settle to idle on the very next frame, got {out2:?}"
    );
}

#[test]
fn inv_25_table_row_hover_same_row_cursor_follow_motion_only_zero_churn() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Positions,
            ..HyperliquidWalletConfig::default()
        },
        16,
    );
    env.harness.pump_until_idle(30);
    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();
    let row0 = descendants_of(env.harness.window(), table_host)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .expect("row0");
    let r0 = node_effective_screen_rect(env.harness.window(), row0.id).expect("r0");
    let start_x = r0.origin.x.0 + 60.0;
    let cy = r0.origin.y.0 + r0.size.height.0 * 0.5;
    env.harness.hover(start_x, cy);
    env.harness.pump_until_idle(40);

    let card_root = env
        .harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.parent == Some(env.harness.window().portal_root())
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .expect("table hover card visible in portal")
        .id;

    let base_nodes = env.harness.dom_nodes().len();
    let batch0 = env.harness.headless.batch_rebuilds(env.harness.win);
    let mut prev_rect = env.harness.visual_rect_of(card_root);

    for step in 1..=8usize {
        let px_x = start_x + (step as f32) * 24.0;
        let px_y = cy + ((step % 3) as f32 - 1.0) * 2.0;
        env.harness.headless.inject_input(
            env.harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = env.harness.pump_frame(16.6);
        assert!(
            out.motion_only_update && !out.did_layout && !out.did_paint,
            "table same-row follow step {step} expected motion_only_update, got {out:?}"
        );
        let next_rect = env.harness.visual_rect_of(card_root);
        assert!((next_rect.origin.x.0 - (px_x + 12.0)).abs() <= 1.0);
        assert_ne!(next_rect.origin.x, prev_rect.origin.x);
        prev_rect = next_rect;
    }

    assert_eq!(env.harness.dom_nodes().len(), base_nodes);
    assert_eq!(env.harness.headless.batch_rebuilds(env.harness.win), batch0);
}
