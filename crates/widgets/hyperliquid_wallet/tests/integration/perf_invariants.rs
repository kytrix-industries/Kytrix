use std::time::Duration;

use i18n::locale::Locale;
use market_model::{
    hyperliquid::{HyperliquidFillDirection, HyperliquidUserFill, HyperliquidWalletUpdate},
    market::TradeSide,
};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton},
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
        ActivitySubTab, HistoryWindow, HyperliquidWalletConfig, OrdersSubTab, PositionsSubTab,
    },
    coordinator::CoordinatorConfig,
    model::ACTIVITY_RING_CAP,
    view::actions::{reset_telemetry_counters, telemetry_counters},
    widget::{HyperliquidWalletWidget, WIDGET_ID},
};

use crate::fixtures::{
    BASE_NOW_MS, CountingMarketHub, MountedWalletEnv, addr, click_effective_node, close_detail,
    dec, descendants_of, hl_widget, hydrate_all_seeded_wallets, make_fast_ctxs, mount_wallet_env,
    open_detail_row, open_detail_tab, perp_listing, right_click_node, seed_rich_wallets_hub,
    seed_wallets_book, ts, tx_hash,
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

fn assert_zero_ghost_tab_stops(h: &mut widget::headless::harness::WidgetHarness, steps: usize) {
    for step in 0..steps {
        h.key_tap(KeyCode::Tab, Modifiers::empty());
        h.pump_frame(16.6);
        if let Some(focused) = h.window().focused_node() {
            assert!(
                effective_opacity(h.window(), focused) > 0.5,
                "Tab step {step} focused parked/invisible node {focused:?}"
            );
            let r =
                node_effective_screen_rect(h.window(), focused).expect("focused node screen rect");
            assert!(
                r.origin.y.0 > -500.0,
                "Tab step {step} focused offscreen parked slot {focused:?} at {r:?}"
            );
        }
    }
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
            "Overview MasterTable idle frame {i} was not idle: {out:?}"
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }

    let mut an_env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    open_detail_tab(&mut an_env, "Alpha Whale", "Analytics");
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
    assert_eq!(c.left_list_rebuilds, 0);
    assert_eq!(c.toolbar_rebuilds, 0);
    assert_eq!(c.master_table_rebuilds, 0);
    assert_eq!(c.master_cards_rebuilds, 0);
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
    assert_eq!(counts.fast_ctx.active, 1);
    assert!(counts.clearinghouse.active <= 8);
    let snap = env.coord.slot_snapshot();
    assert_eq!(snap.active_ws_count, 8);
    assert_eq!(snap.permanent_ws.len(), 8);
    assert_eq!(snap.rest_background.len(), 42);
}

#[test]
fn inv_04_draw_calls_bounded_overview_and_4_detail_tabs_wide_and_narrow() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    for (w, h, cap) in [(1280.0f32, 800.0f32, 64usize), (420.0, 340.0, 48)] {
        env.harness.resize(w, h);
        env.harness.pump_until_idle(35);
        let dc = env.harness.window().last_render_stats().draw_calls;
        assert!(
            dc > 0 && dc <= cap,
            "overview {w}x{h} draw_calls={dc} out of (0, {cap}]"
        );
    }

    env.harness.resize(1280.0, 800.0);
    env.harness.pump_until_idle(30);
    open_detail_row(&mut env, "Alpha Whale");
    let tabs = [
        ("Positions", 64usize, 48usize),
        ("Orders", 64, 48),
        ("Activity", 64, 48),
        ("Analytics", 72, 48),
    ];
    for (tab, wide_cap, narrow_cap) in tabs {
        env.harness.resize(1280.0, 800.0);
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(40);
        let wide_dc = env.harness.window().last_render_stats().draw_calls;
        assert!(
            wide_dc > 0 && wide_dc <= wide_cap,
            "wide detail tab {tab:?} draw_calls={wide_dc} out of (0, {wide_cap}]"
        );

        env.harness.resize(420.0, 340.0);
        env.harness.pump_until_idle(40);
        let narrow_dc = env.harness.window().last_render_stats().draw_calls;
        assert!(
            narrow_dc > 0 && narrow_dc <= narrow_cap,
            "narrow detail tab {tab:?} draw_calls={narrow_dc} out of (0, {narrow_cap}]"
        );
    }
}

#[test]
fn inv_05_2k_row_table_scroll_zero_node_churn_zero_layout() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            activity_subtab: ActivitySubTab::Fills,
            ..HyperliquidWalletConfig::default()
        },
        2_000,
    );
    open_detail_tab(&mut env, "Alpha Whale", "Activity");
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
fn inv_06_50_wallet_master_table_and_cards_scroll_zero_churn_zero_layout_zero_ghost_tabstops() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(40);
    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();
    let mtr = env.harness.rect_of(mt_host);
    let sx = mtr.origin.x.0 + mtr.size.width.0 * 0.5;
    let sy = mtr.origin.y.0 + mtr.size.height.0 * 0.5;

    env.harness.wheel_px(sx, sy, 0.0, 80.0, Modifiers::empty());
    env.harness.pump_until_idle(75);
    let nodes_t0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for step in 0..15 {
        env.harness.wheel_px(sx, sy, 0.0, 120.0, Modifiers::empty());
        let out = env.harness.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "MasterTable scroll step {step} triggered layout: {out:?}"
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes_t0);
    }
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .master_table()
            .scroll_y()
            > 150.0
    );
    assert_eq!(telemetry_counters().master_table_rebuilds, 0);
    assert_zero_ghost_tab_stops(&mut env.harness, 12);

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(80);
    let mc_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_cards_host();
    let mcr = env.harness.rect_of(mc_host);
    let csx = mcr.origin.x.0 + mcr.size.width.0 * 0.5;
    let csy = mcr.origin.y.0 + mcr.size.height.0 * 0.5;

    env.harness
        .wheel_px(csx, csy, 0.0, 80.0, Modifiers::empty());
    env.harness.pump_until_idle(75);
    let nodes_c0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for step in 0..15 {
        env.harness
            .wheel_px(csx, csy, 0.0, 140.0, Modifiers::empty());
        let out = env.harness.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "MasterCards scroll step {step} triggered layout: {out:?}"
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes_c0);
    }
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .master_cards()
            .scroll_y()
            > 150.0
    );
    assert_eq!(telemetry_counters().master_cards_rebuilds, 0);
    assert_zero_ghost_tab_stops(&mut env.harness, 12);
}

#[test]
fn inv_07_left_list_50_wallet_scroll_and_search_filter_zero_churn() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    open_detail_row(&mut env, "Alpha Whale");
    env.harness.pump_until_idle(40);
    let (ll_host, search_root, search_text) = {
        let w = hl_widget(&env.harness, &env.harness.primary_pane);
        (
            w.shell().left_list_host(),
            w.left_list().search_input().root(),
            w.left_list().search_input().text_node(),
        )
    };
    let llr = env.harness.rect_of(ll_host);
    let sx = llr.origin.x.0 + llr.size.width.0 * 0.5;
    let sy = llr.origin.y.0 + llr.size.height.0 * 0.5;

    env.harness.wheel_px(sx, sy, 0.0, 60.0, Modifiers::empty());
    env.harness.pump_until_idle(75);
    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for step in 0..15 {
        env.harness.wheel_px(sx, sy, 0.0, 100.0, Modifiers::empty());
        let out = env.harness.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "LeftList scroll step {step} triggered layout: {out:?}"
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .left_list()
            .scroll_y()
            > 80.0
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
    assert_eq!(c.left_list_rebuilds, 0);
    assert_eq!(c.header_rebuilds, 0);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
}

#[test]
fn inv_08_chart_hover_crosshair_scrub_zero_base_rebuild_zero_layout_zero_churn() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    open_detail_tab(&mut env, "Alpha Whale", "Analytics");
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
            })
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
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    open_detail_tab(&mut env, "Alpha Whale", "Analytics");
    env.harness.pump_until_idle(40);
    let eq_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .analytics()
        .eq_host();
    let eq_r = node_effective_screen_rect(env.harness.window(), eq_host).expect("eq rect");
    let x = eq_r.origin.x.0 + eq_r.size.width.0 * 0.5;
    let y0 = eq_r.origin.y.0 + eq_r.size.height.0 * 0.35;
    env.harness.hover(x, y0);
    env.harness.pump_until_idle(20);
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
            "same-bucket Y follow step {step} must be pure motion_only_update, got {out:?}"
        );
    }
    assert_eq!(
        env.harness.headless.batch_rebuilds(env.harness.win) - batch0,
        0
    );
}

#[test]
fn inv_10_chart_hover_subpixel_jitter_noop() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        48,
    );
    open_detail_tab(&mut env, "Alpha Whale", "Analytics");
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
            analytics_show_drawdown: false,
            ..HyperliquidWalletConfig::default()
        },
        36,
    );
    open_detail_tab(&mut env, "Alpha Whale", "Analytics");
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
fn inv_12_master_detail_open_close_roundtrip_zero_dom_leak_and_scroll_restore() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(40);
    open_detail_row(&mut env, "Alpha Whale");
    close_detail(&mut env);
    env.harness.pump_until_idle(30);

    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();
    let mtr = env.harness.rect_of(mt_host);
    env.harness.wheel_px(
        mtr.origin.x.0 + mtr.size.width.0 * 0.5,
        mtr.origin.y.0 + mtr.size.height.0 * 0.5,
        0.0,
        180.0,
        Modifiers::empty(),
    );
    env.harness.pump_until_idle(75);
    let saved_scroll = hl_widget(&env.harness, &env.harness.primary_pane)
        .master_table()
        .scroll_y();
    assert!(saved_scroll > 50.0);

    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..8 {
        let vis_row = descendants_of(env.harness.window(), mt_host)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Row)
                    && n.a11y_label.as_deref() != Some("Header")
                    && effective_opacity(env.harness.window(), n.id) > 0.5
            })
            .expect("visible MasterTable row");
        let vr = node_effective_screen_rect(env.harness.window(), vis_row.id).expect("vr");
        env.harness
            .click(vr.origin.x.0 + 48.0, vr.origin.y.0 + vr.size.height.0 * 0.5);
        env.harness.pump_until_idle(25);
        assert!(hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open());
        close_detail(&mut env);
        assert!(!hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open());
    }
    let restored_scroll = hl_widget(&env.harness, &env.harness.primary_pane)
        .master_table()
        .scroll_y();
    assert!(
        (restored_scroll - saved_scroll).abs() <= 2.0,
        "closing detail must restore MasterTable scroll_y ({saved_scroll} -> {restored_scroll})"
    );
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
    assert_eq!(telemetry_counters().header_rebuilds, 0);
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
    assert_eq!(c.master_table_rebuilds, 0);
    assert_eq!(c.master_cards_rebuilds, 0);
}

#[test]
fn inv_14_4_detail_tab_cycle_bounded_nodes_zero_overlay_leak() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 32);
    open_detail_row(&mut env, "Alpha Whale");
    let tabs = ["Positions", "Orders", "Activity", "Analytics"];
    for tab in tabs {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(30);
    }
    env.harness.click_a11y(accesskit::Role::Tab, "Positions");
    env.harness.pump_until_idle(30);

    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..3 {
        for tab in tabs {
            env.harness.click_a11y(accesskit::Role::Tab, tab);
            env.harness.pump_until_idle(25);
            if tab == "Positions" {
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
            } else if tab == "Orders" {
                for sub in OrdersSubTab::ALL {
                    let lbl = match sub {
                        OrdersSubTab::OpenOrders => "Open orders",
                        OrdersSubTab::Twap => "TWAP",
                        OrdersSubTab::HistoricalOrders => "Historical",
                    };
                    env.harness.click_a11y(accesskit::Role::RadioButton, lbl);
                    env.harness.pump_until_idle(20);
                }
            } else if tab == "Activity" {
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
    env.harness.click_a11y(accesskit::Role::Tab, "Positions");
    env.harness.pump_until_idle(30);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
    assert_eq!(env.harness.window().open_overlay_count(), 0);
    assert_eq!(telemetry_counters().header_rebuilds, 0);
}

#[test]
fn inv_15_master_cards_drag_reorder_zero_layout_zero_node_churn() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(35);

    let mc_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_cards_host();
    let card_u0 = descendants_of(env.harness.window(), mc_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Unified PM"))
        .expect("Unified PM card");
    let card_u2 = descendants_of(env.harness.window(), mc_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Missing Role"))
        .expect("Missing Role card");
    let r0 = node_effective_screen_rect(env.harness.window(), card_u0.id).expect("r0");
    let r2 = node_effective_screen_rect(env.harness.window(), card_u2.id).expect("r2");

    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();

    let p0 = LogicalPoint::new(px(r0.origin.x.0 + 40.0), px(r0.origin.y.0 + 40.0));
    env.harness.headless.inject_input(
        env.harness.win,
        InputKind::PointerMove {
            position: p0,
            modifiers: Modifiers::empty(),
        },
    );
    env.harness.headless.inject_input(
        env.harness.win,
        InputKind::PointerDown {
            position: p0,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    env.harness.pump_frame(16.6);
    for step in 1..=10 {
        let t = step as f32 / 10.0;
        let x = p0.x.0 + (r2.origin.x.0 + r2.size.width.0 * 0.7 - p0.x.0) * t;
        let y = p0.y.0 + (r2.origin.y.0 + 40.0 - p0.y.0) * t;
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
            "MasterCards 2D drag motion step {step} must trigger 0 layout frames: {out:?}"
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }
    env.harness.headless.inject_input(
        env.harness.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(
                px(r2.origin.x.0 + r2.size.width.0 * 0.7),
                px(r2.origin.y.0 + 40.0),
            ),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    env.harness.pump_until_idle(25);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
    assert_eq!(telemetry_counters().master_cards_rebuilds, 0);
}

#[test]
fn inv_16_live_feed_500_ring_burst_bounded_memory_zero_churn() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            activity_subtab: ActivitySubTab::LiveFeed,
            ..HyperliquidWalletConfig::default()
        },
        16,
    );
    open_detail_tab(&mut env, "Alpha Whale", "Activity");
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
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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

    open_detail_row(&mut env, "Pinned Rest");
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.hub.inner.hl_sub_counts().clearinghouse.active == 6
    });

    close_detail(&mut env);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.hub.inner.hl_sub_counts().clearinghouse.active == 5
    });

    let mut env8 = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 12);
    env8.harness.pump_until(Duration::from_secs(2), |_| {
        env8.hub.inner.hl_sub_counts().clearinghouse.active == 8
    });
    let perm_before = env8.coord.slot_snapshot().permanent_ws;
    open_detail_row(&mut env8, "Pinned Rest");
    env8.harness.pump_until_idle(30);
    assert_eq!(env8.coord.slot_snapshot().permanent_ws, perm_before);
    assert_eq!(env8.hub.inner.hl_sub_counts().clearinghouse.active, 8);
}

#[test]
fn inv_19_covering_history_window_cache_zero_extra_rpc() {
    let mut env = spawn_50_wallet_env(
        HyperliquidWalletConfig {
            activity_subtab: ActivitySubTab::Fills,
            history_window: HistoryWindow::D90,
            ..HyperliquidWalletConfig::default()
        },
        32,
    );
    open_detail_tab(&mut env, "Alpha Whale", "Activity");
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

    let alerts_btn = hl_widget(&h, &h.primary_pane).shell().alerts_btn_node();
    click_effective_node(&mut h, alerts_btn);
    h.pump_until_idle(20);
    assert!(h.window().has_open_popups());

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws_b, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_until_idle(30);
    assert!(!h.window().has_open_popups());

    let rpcs_before = hub.rpc_counts();
    clock.advance_secs(120);
    for _ in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(!out.did_paint);
    }
    assert_eq!(hub.rpc_counts().perp_state, rpcs_before.perp_state);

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
        .alerts_btn_node();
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

    env.harness.click_a11y(accesskit::Role::Button, "Manage");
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
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);

    env.harness.click_a11y(accesskit::Role::Tab, "Bundles");
    env.harness.pump_until_idle(25);
    env.harness
        .click_a11y(accesskit::Role::Button, "New bundle");
    env.harness.pump_until_idle(25);
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);

    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();
    let rest_row = descendants_of(env.harness.window(), mt_host)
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

    assert_eq!(env.harness.window().open_overlay_count(), 0);
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
}

#[test]
fn inv_22_theme_scheme_and_locale_switch_zero_node_churn() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 32);
    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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
    assert_eq!(env.harness.dom_nodes().len(), nodes0);
    assert_eq!(c.header_rebuilds, 0);
    assert_eq!(c.table_rebuilds, 0);
}

#[test]
fn inv_23_3_tier_resize_storm_and_dpr_zero_overlap() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 32);
    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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
    assert!(env.harness.dom_nodes().len() <= nodes0 + 32);
}

#[test]
fn inv_24_reduce_motion_zero_flash_spring_tail() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.set_reduce_motion(true);
    env.harness.pump_until_idle(30);

    env.coord.inject_fast_contexts(make_fast_ctxs(1));
    let out1 = env.harness.pump_frame(16.6);
    assert!(out1.did_paint);
    assert!(!env.harness.window().has_active_animations());
    let out2 = env.harness.pump_frame(16.6);
    assert!(out2.idle && !out2.did_layout && !out2.did_paint);
}

#[test]
fn inv_25_table_row_hover_same_row_cursor_follow_motion_only_zero_churn() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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

#[test]
fn inv_26_preview_card_same_target_cursor_follow_motion_only_zero_churn() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(30);
    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();
    let alpha_row = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale MasterTable row");
    let r = node_effective_screen_rect(env.harness.window(), alpha_row.id).expect("row rect");
    let start_x = r.origin.x.0 + 70.0;
    let cy = r.origin.y.0 + r.size.height.0 * 0.5;
    env.harness.hover(start_x, cy);
    env.harness.pump_frames(15, 16.6);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .preview_card()
            .is_visible(),
        "PreviewCard must become visible after 180ms dwell"
    );

    let nodes0 = env.harness.dom_nodes().len();
    let batch0 = env.harness.headless.batch_rebuilds(env.harness.win);
    for step in 1..=8usize {
        let px_x = start_x + (step as f32) * 20.0;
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
            "PreviewCard same-target cursor follow step {step} expected pure motion_only_update, got {out:?}"
        );
        assert_eq!(env.harness.dom_nodes().len(), nodes0);
    }
    assert_eq!(env.harness.headless.batch_rebuilds(env.harness.win), batch0);
}

#[test]
fn inv_27_master_table_subaccount_expand_collapse_zero_node_churn_zero_ghost_tabstops() {
    let mut env = spawn_50_wallet_env(HyperliquidWalletConfig::default(), 16);
    env.harness.pump_until_idle(30);
    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();

    let toggle_alpha_subs = |h: &mut widget::headless::harness::WidgetHarness,
                             expected_lbl: &str| {
        let alpha_row = descendants_of(h.window(), mt_host)
            .into_iter()
            .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
            .expect("Alpha Whale row");
        let btn = descendants_of(h.window(), alpha_row.id)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some(expected_lbl)
            })
            .unwrap_or_else(|| panic!("missing {expected_lbl:?} button"));
        click_effective_node(h, btn.id);
        h.pump_until_idle(25);
    };

    toggle_alpha_subs(&mut env.harness, "Expand sub-accounts");
    toggle_alpha_subs(&mut env.harness, "Collapse sub-accounts");

    let nodes0 = env.harness.dom_nodes().len();
    reset_telemetry_counters();
    for _ in 0..8 {
        toggle_alpha_subs(&mut env.harness, "Expand sub-accounts");
        toggle_alpha_subs(&mut env.harness, "Collapse sub-accounts");
    }
    assert_eq!(
        env.harness.dom_nodes().len(),
        nodes0,
        "repeated MasterTable sub-account expand/collapse must cause 0 net DOM churn"
    );
    assert_eq!(telemetry_counters().master_table_rebuilds, 0);
    assert_zero_ghost_tab_stops(&mut env.harness, 10);
}
