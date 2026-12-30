use i18n::locale::Locale;
use ui::{
    event::{KeyCode, Modifiers},
    headless::{effective_opacity, node_effective_screen_rect},
    math::{CornerRadii, LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::headless::assertions::{
    ColAlign, assert_column_headers_aligned, assert_column_right_ink_aligned, assert_contains_text,
    assert_no_zero_size_canvases, assert_not_blank, assert_not_contains_text,
    assert_region_non_uniform,
};
use widget_hyperliquid_wallet::{
    config::{ActiveScope, DomainTab, HyperliquidWalletConfig},
    coordinator::CoordinatorConfig,
    viewport::WidthTier,
};

use crate::fixtures::{
    BASE_NOW_MS, CountingMarketHub, addr, click_effective_node, color_rgb_eq, descendants_of,
    hl_widget, hydrate_all_seeded_wallets, mount_wallet_env, seed_rich_wallets_hub,
    seed_wallets_book, visible_texts_under,
};

#[test]
fn lock_d1_zero_trading_controls_across_all_5_tabs_and_modals() {
    let book = seed_wallets_book(10, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 24, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let forbidden = [
        "Place Order",
        "Submit Order",
        "Buy / Long",
        "Sell / Short",
        "Cancel Order",
        "Cancel All",
        "Adjust Leverage",
        "Set Leverage",
        "Close Position",
        "Market Close",
        "Deposit Funds",
        "Withdraw Funds",
        "Transfer Margin",
        "Leaderboard",
        "Official Leaderboard",
        "排行榜",
    ];

    let tab_labels = [
        "Overview",
        "Positions & Assets",
        "Orders & TWAP",
        "Activity & Flows",
        "Analytics",
    ];
    for tab in tab_labels {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(30);
        for node in env.harness.dom_nodes() {
            if !node.visible {
                continue;
            }
            for needle in forbidden {
                if let Some(t) = &node.text {
                    assert!(
                        !t.eq_ignore_ascii_case(needle),
                        "forbidden control text {needle:?} appeared on tab {tab:?}: {t:?}"
                    );
                }
                if let Some(l) = &node.a11y_label {
                    assert!(
                        !l.eq_ignore_ascii_case(needle),
                        "forbidden a11y label {needle:?} appeared on tab {tab:?}: {l:?}"
                    );
                }
            }
        }
    }

    env.harness
        .click_a11y(accesskit::Role::Button, "Add / Manage");
    env.harness.pump_until_idle(60);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_manage_open()
    );
    for node in env.harness.dom_nodes() {
        if !node.visible {
            continue;
        }
        for needle in forbidden {
            if let Some(t) = &node.text {
                assert!(
                    !t.eq_ignore_ascii_case(needle),
                    "forbidden control text {needle:?} appeared inside Manage modal"
                );
            }
        }
    }
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(60);
}

#[test]
fn lock_d2_d13_pane_header_purity_33px_rail_toolbar_alignment_zero_x_drift_and_480_overflow() {
    let book = seed_wallets_book(12, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 12, 24, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let chrome = env
        .harness
        .manager
        .stage()
        .pane_chrome_nodes(&env.harness.primary_pane)
        .expect("pane chrome nodes");
    let header_root_r = env.harness.rect_of(chrome.header_row);
    assert!(
        (header_root_r.size.height.0 - 33.0).abs() <= 0.5,
        "PaneHeader height must be 33px ±0.5, got {:.2}",
        header_root_r.size.height.0
    );

    let header_desc = descendants_of(env.harness.window(), chrome.header_slot);
    let tabs: Vec<_> = header_desc
        .iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Tab))
        .collect();
    assert_eq!(
        tabs.len(),
        5,
        "PaneHeader header_slot must have exactly 5 Role::Tab nodes, got {}",
        tabs.len()
    );
    let expected_tabs = [
        "Overview",
        "Positions & Assets",
        "Orders & TWAP",
        "Activity & Flows",
        "Analytics",
    ];
    for (tab_node, expected) in tabs.iter().zip(expected_tabs.iter()) {
        assert_eq!(
            tab_node.a11y_label.as_deref(),
            Some(*expected),
            "unexpected header tab label"
        );
    }

    for n in &header_desc {
        if !n.visible {
            continue;
        }
        assert!(
            !matches!(
                n.a11y_role,
                Some(
                    accesskit::Role::Button
                        | accesskit::Role::Switch
                        | accesskit::Role::ComboBox
                        | accesskit::Role::TextInput
                        | accesskit::Role::Search
                )
            ),
            "PaneHeader header_slot must contain ZERO buttons/switches/comboboxes/inputs, found {:?} ({:?})",
            n.a11y_role,
            n.a11y_label
        );
    }

    let (sidebar_top_bar, toolbar_root, alerts_node, privacy_node) = {
        let w = hl_widget(&env.harness, &env.harness.primary_pane);
        let sh = w.shell();
        (
            sh.sidebar_top_bar(),
            sh.toolbar_root(),
            sh.alerts_btn().root(),
            sh.privacy_btn().root(),
        )
    };
    let sb_top_r = env.harness.rect_of(sidebar_top_bar);
    let tb_r = env.harness.rect_of(toolbar_root);
    assert!(
        (sb_top_r.origin.y.0 - tb_r.origin.y.0).abs() <= 0.5,
        "sidebar_top.y ({:.2}) != toolbar.y ({:.2})",
        sb_top_r.origin.y.0,
        tb_r.origin.y.0
    );
    assert!(
        (sb_top_r.size.height.0 - tb_r.size.height.0).abs() <= 0.5,
        "sidebar_top.h ({:.2}) != toolbar.h ({:.2})",
        sb_top_r.size.height.0,
        tb_r.size.height.0
    );
    assert!(
        (sb_top_r.size.height.0 - 33.0).abs() <= 0.5,
        "sidebar_top.h must be 33px ±0.5, got {:.2}",
        sb_top_r.size.height.0
    );
    assert!(
        (tb_r.size.height.0 - 33.0).abs() <= 0.5,
        "PaneToolbar must be single-row 33px ±0.5, got {:.2}",
        tb_r.size.height.0
    );

    let sb_top_desc = descendants_of(env.harness.window(), sidebar_top_bar);
    let sb_top_buttons: Vec<_> = sb_top_desc
        .iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Button))
        .collect();
    assert_eq!(
        sb_top_buttons.len(),
        2,
        "sidebar 33px top bar must contain exactly 2 buttons (+Add/Manage and Collapse)"
    );
    assert!(
        !sb_top_desc
            .iter()
            .any(|n| n.visible && n.a11y_role == Some(accesskit::Role::TextInput)),
        "sidebar 33px top bar must NOT contain a search input"
    );

    let alerts_x_expanded = env.harness.rect_of(alerts_node).origin.x.0;
    let privacy_x_expanded = env.harness.rect_of(privacy_node).origin.x.0;

    env.harness
        .click_a11y(accesskit::Role::Button, "Collapse sidebar");
    env.harness.pump_until_idle(30);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .sidebar_visible
    );

    let alerts_x_collapsed = env.harness.rect_of(alerts_node).origin.x.0;
    let privacy_x_collapsed = env.harness.rect_of(privacy_node).origin.x.0;
    assert!(
        (alerts_x_expanded - alerts_x_collapsed).abs() <= 0.5,
        "Alerts button X drifted across collapse: {:.2} -> {:.2}",
        alerts_x_expanded,
        alerts_x_collapsed
    );
    assert!(
        (privacy_x_expanded - privacy_x_collapsed).abs() <= 0.5,
        "Privacy button X drifted across collapse: {:.2} -> {:.2}",
        privacy_x_expanded,
        privacy_x_collapsed
    );

    env.harness
        .click_a11y(accesskit::Role::Button, "Expand sidebar");
    env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .sidebar_visible
    );
    assert!(
        (env.harness.rect_of(alerts_node).origin.x.0 - alerts_x_expanded).abs() <= 0.5,
        "Alerts button X drifted after re-expand"
    );
    assert!(
        (env.harness.rect_of(privacy_node).origin.x.0 - privacy_x_expanded).abs() <= 0.5,
        "Privacy button X drifted after re-expand"
    );

    env.harness.resize(420.0, 340.0);
    env.harness.pump_until_idle(30);
    let overflow_btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .overflow_btn()
        .root();
    let ovf_r = node_effective_screen_rect(env.harness.window(), overflow_btn)
        .expect("overflow button visible at 420px");
    assert!(ovf_r.size.width.0 > 12.0 && ovf_r.size.height.0 > 12.0);
    click_effective_node(&mut env.harness, overflow_btn);
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "Live alerts");
    assert_contains_text(env.harness.window(), "Hide balances");

    env.harness
        .click_a11y(accesskit::Role::Button, "Live alerts");
    env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_alerts_open()
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(30);
}

#[test]
fn lock_d16_full_width_search_below_33px_hairline_filters_bundles_and_wallets_and_clears() {
    let book = seed_wallets_book(12, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 12, 16, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let (sb_root, sb_top, search_root, sb_list) = {
        let sh = hl_widget(&env.harness, &env.harness.primary_pane).shell();
        (
            sh.sidebar_root(),
            sh.sidebar_top_bar(),
            sh.sidebar_search_input().root(),
            sh.sidebar_list_host(),
        )
    };
    let sb_r = env.harness.rect_of(sb_root);
    let top_r = env.harness.rect_of(sb_top);
    let sr = env.harness.rect_of(search_root);

    assert!(
        sr.origin.y.0 >= top_r.bottom().0 - 0.5,
        "SearchInput y ({:.2}) must sit below 33px sidebar_top bottom ({:.2})",
        sr.origin.y.0,
        top_r.bottom().0
    );
    assert!(
        sr.size.width.0 >= sb_r.size.width.0 - 24.0,
        "SearchInput width ({:.2}) must span full sidebar width ({:.2} - 24)",
        sr.size.width.0,
        sb_r.size.width.0
    );
    assert!(
        (sr.size.height.0 - 24.0).abs() <= 0.5,
        "SearchInput height ({:.2}) must be ControlSize::Xs (24px ±0.5)",
        sr.size.height.0
    );

    let initial_texts = visible_texts_under(env.harness.window(), sb_list);
    assert!(initial_texts.iter().any(|t| t.contains("Core Whales")));
    assert!(initial_texts.iter().any(|t| t.contains("HIP-3 Desks")));
    assert!(initial_texts.iter().any(|t| t.contains("Alpha Whale")));
    assert!(initial_texts.iter().any(|t| t.contains("Unified PM")));

    let search_text_node = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .sidebar_search_input()
        .text_node();
    env.harness.click_node(search_text_node);
    env.harness.type_text("HIP-3");
    env.harness.pump_until_idle(30);
    let filtered_bundle = visible_texts_under(env.harness.window(), sb_list);
    assert!(
        filtered_bundle.iter().any(|t| t.contains("HIP-3 Desks")),
        "search must match Bundle name"
    );
    assert!(
        !filtered_bundle.iter().any(|t| t.contains("Core Whales")),
        "search must hide non-matching Bundle"
    );
    assert!(
        !filtered_bundle.iter().any(|t| t.contains("Alpha Whale")),
        "search must hide non-matching Wallet"
    );

    let clear_btn = descendants_of(env.harness.window(), search_root)
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::Button))
        .expect("SearchInput trailing clear button");
    env.harness.click(
        clear_btn.x + clear_btn.width * 0.5,
        clear_btn.y + clear_btn.height * 0.5,
    );
    env.harness.pump_until_idle(30);
    let restored = visible_texts_under(env.harness.window(), sb_list);
    assert!(restored.iter().any(|t| t.contains("Core Whales")));
    assert!(restored.iter().any(|t| t.contains("Alpha Whale")));

    env.harness.click_node(search_text_node);
    env.harness.type_text("Basis Sub");
    env.harness.pump_until_idle(30);
    let filtered_sub = visible_texts_under(env.harness.window(), sb_list);
    assert!(
        filtered_sub.iter().any(|t| t.contains("Alpha Whale")),
        "search must match wallet by sub-account name"
    );
    assert!(!filtered_sub.iter().any(|t| t.contains("Unified PM")));

    let clear_btn2 = descendants_of(env.harness.window(), search_root)
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::Button))
        .expect("SearchInput clear button after sub search");
    env.harness.click(
        clear_btn2.x + clear_btn2.width * 0.5,
        clear_btn2.y + clear_btn2.height * 0.5,
    );
    env.harness.pump_until_idle(30);
}

#[test]
fn lock_d17_zero_all_wallets_sidebar_row_click_again_deselect_hysteresis_and_clearable_combobox() {
    let book = seed_wallets_book(12, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 12, 16, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let (sb_root, sb_list) = {
        let sh = hl_widget(&env.harness, &env.harness.primary_pane).shell();
        (sh.sidebar_root(), sh.sidebar_list_host())
    };
    let sb_texts = visible_texts_under(env.harness.window(), sb_root);
    for t in &sb_texts {
        assert!(
            !t.eq_ignore_ascii_case("All Wallets") && !t.contains("全部钱包"),
            "sidebar must contain ZERO permanent 'All Wallets' / '全部钱包' row, found {t:?}"
        );
    }

    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope,
        ActiveScope::AllWallets
    );
    let initial_selected = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .filter(|n| n.visible && n.a11y_selected == Some(true))
        .count();
    assert_eq!(
        initial_selected, 0,
        "initially 0 sidebar rows may be selected"
    );

    let alpha_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale sidebar row");
    click_effective_node(&mut env.harness, alpha_row.id);
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope,
        ActiveScope::Wallet {
            address: addr(1),
            sub_account: None,
            merge_sub_accounts: false,
        }
    );
    let alpha_selected = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("selected Alpha Whale row");
    assert_eq!(alpha_selected.a11y_selected, Some(true));
    assert!(
        env.harness
            .window()
            .tooltip(alpha_selected.id)
            .is_some_and(|tip| tip.contains("Click again")),
        "selected sidebar row must hint click-again to return to all wallets"
    );

    click_effective_node(&mut env.harness, alpha_selected.id);
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope,
        ActiveScope::AllWallets
    );

    let bundle_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Core Whales"))
        .expect("Core Whales bundle row");
    click_effective_node(&mut env.harness, bundle_row.id);
    env.harness.pump_until_idle(30);
    assert!(matches!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope,
        ActiveScope::Bundle { .. }
    ));
    let bundle_selected = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Core Whales"))
        .expect("selected bundle row");
    assert_eq!(bundle_selected.a11y_selected, Some(true));
    click_effective_node(&mut env.harness, bundle_selected.id);
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope,
        ActiveScope::AllWallets
    );

    let hysteresis_probe = [
        (725.0f32, true),
        (718.0, true),
        (722.0, true),
        (710.0, false),
        (726.0, false),
        (732.0, true),
    ];
    for (w, expected_vis) in hysteresis_probe {
        env.harness.resize(w, 700.0);
        env.harness.pump_until_idle(25);
        assert_eq!(
            hl_widget(&env.harness, &env.harness.primary_pane)
                .viewport_layout()
                .sidebar_visible,
            expected_vis,
            "8px sidebar hysteresis violated at width {w}"
        );
    }

    env.harness.resize(680.0, 700.0);
    env.harness.pump_until_idle(30);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .sidebar_visible
    );

    let combo_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .scope_combobox()
        .root();
    assert!(
        visible_texts_under(env.harness.window(), combo_root)
            .iter()
            .any(|t| t.contains("All wallets")),
        "collapsed scope Combobox must show 'All wallets' placeholder"
    );

    click_effective_node(&mut env.harness, combo_root);
    env.harness.pump_until_idle(30);
    env.harness.click_text("Alpha Whale");
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope
            .focused_wallet(),
        Some(addr(1))
    );

    let clear_combo_btn = descendants_of(env.harness.window(), combo_root)
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::Button))
        .expect("clearable Combobox × button");
    env.harness.click(
        clear_combo_btn.x + clear_combo_btn.width * 0.5,
        clear_combo_btn.y + clear_combo_btn.height * 0.5,
    );
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope,
        ActiveScope::AllWallets
    );
}

#[test]
fn lock_d6_analytics_4_real_axis_charts_drawdown_market_down_cursor_hover_and_coin_bar_click() {
    let book = seed_wallets_book(10, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 48, BASE_NOW_MS);
    let cfg = HyperliquidWalletConfig {
        scope: ActiveScope::Wallet {
            address: addr(1),
            sub_account: None,
            merge_sub_accounts: false,
        },
        active_tab: DomainTab::Analytics,
        analytics_show_drawdown: true,
        ..HyperliquidWalletConfig::default()
    };
    let mut env = mount_wallet_env(
        cfg,
        book,
        hub,
        LogicalSize::new(px(1280.0), px(820.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let all_texts = env.harness.visible_texts();
    assert!(
        all_texts
            .iter()
            .any(|t| t.contains("Equity & cumulative PnL"))
    );
    assert!(all_texts.iter().any(|t| t.contains("Exposure & risk")));
    assert!(
        all_texts
            .iter()
            .any(|t| t.contains("Net PnL attribution & daily PnL"))
    );
    assert!(all_texts.iter().any(|t| t.contains("Per-coin Net PnL")));
    assert_not_contains_text(env.harness.window(), "Execution Timeline");
    assert_not_contains_text(env.harness.window(), "24h Activity");

    let (eq_host, dd_host, daily_host, coin_host) = {
        let an = hl_widget(&env.harness, &env.harness.primary_pane).analytics();
        (an.eq_host(), an.dd_host(), an.daily_host(), an.coin_host())
    };
    for (name, host) in [
        ("equity", eq_host),
        ("drawdown", dd_host),
        ("daily_pnl", daily_host),
        ("coin_pnl", coin_host),
    ] {
        let ticks: Vec<_> = descendants_of(env.harness.window(), host)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.kind == "Text"
                    && effective_opacity(env.harness.window(), n.id) > 0.5
                    && n.text.as_deref().is_some_and(|t| !t.trim().is_empty())
            })
            .collect();
        assert!(
            ticks.len() >= 4,
            "chart {name} must render visible non-empty Y & X axis ticks, found {}",
            ticks.len()
        );
    }

    assert_no_zero_size_canvases(env.harness.window());
    let img = env.harness.readback();
    assert_not_blank(&img);
    let eq_rect = node_effective_screen_rect(env.harness.window(), eq_host).expect("eq rect");
    assert_region_non_uniform(&img, eq_rect);
    let dd_rect = node_effective_screen_rect(env.harness.window(), dd_host).expect("dd rect");
    assert_region_non_uniform(&img, dd_rect);

    let dd_chart_node = descendants_of(env.harness.window(), dd_host)
        .into_iter()
        .find(|n| n.visible && n.kind == "Canvas")
        .map(|n| n.id)
        .expect("drawdown chart node");
    let intl_down = env
        .harness
        .host
        .current_theme(env.harness.headless.reactive())
        .palette
        .market_down;
    let intl_stroke = env
        .harness
        .window()
        .canvas_content(dd_chart_node)
        .and_then(|c| {
            c.layers.iter().find_map(|layer| match layer {
                ui::canvas::CanvasLayer::Polyline(pl) => Some(pl.color),
                _ => None,
            })
        })
        .expect("drawdown polyline color");
    assert!(
        color_rgb_eq(intl_stroke, intl_down),
        "drawdown chart must use palette.market_down in International scheme"
    );

    env.harness.set_market_scheme(MarketColorScheme::Asia);
    env.harness.pump_until_idle(30);
    let asia_down = env
        .harness
        .host
        .current_theme(env.harness.headless.reactive())
        .palette
        .market_down;
    assert!(!color_rgb_eq(intl_down, asia_down));
    let asia_stroke = env
        .harness
        .window()
        .canvas_content(dd_chart_node)
        .and_then(|c| {
            c.layers.iter().find_map(|layer| match layer {
                ui::canvas::CanvasLayer::Polyline(pl) => Some(pl.color),
                _ => None,
            })
        })
        .expect("asia drawdown polyline color");
    assert!(
        color_rgb_eq(asia_stroke, asia_down),
        "drawdown chart color must flip with MarketColorScheme"
    );
    env.harness
        .set_market_scheme(MarketColorScheme::International);
    env.harness.pump_until_idle(30);

    let hover_x1 = eq_rect.origin.x.0 + eq_rect.size.width.0 * 0.40;
    let hover_y = eq_rect.origin.y.0 + eq_rect.size.height.0 * 0.50;
    env.harness.hover(hover_x1, hover_y);
    env.harness.pump_until_idle(20);
    let hover_lbl_1 = descendants_of(env.harness.window(), env.harness.window().portal_root())
        .into_iter()
        .find(|n| {
            n.visible
                && n.text.as_deref() == Some("Drawdown")
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .expect("hovering equity chart must show cursor-following PersistentHoverCardHandle");
    let hc_rect_1 =
        node_effective_screen_rect(env.harness.window(), hover_lbl_1.id).expect("hover card rect1");
    assert!(
        hc_rect_1.origin.x.0 >= 0.0
            && hc_rect_1.right().0 <= 1280.0
            && hc_rect_1.origin.y.0 >= 0.0
            && hc_rect_1.bottom().0 <= 820.0,
        "hover card must stay clamped within viewport: {hc_rect_1:?}"
    );

    let hover_x2 = eq_rect.origin.x.0 + eq_rect.size.width.0 * 0.72;
    env.harness.hover(hover_x2, hover_y);
    env.harness.pump_until_idle(20);
    let hc_rect_2 =
        node_effective_screen_rect(env.harness.window(), hover_lbl_1.id).expect("hover card rect2");
    assert!(
        (hc_rect_2.origin.x.0 - hc_rect_1.origin.x.0).abs() > 20.0,
        "hover card must follow cursor across buckets ({:.1} -> {:.1})",
        hc_rect_1.origin.x.0,
        hc_rect_2.origin.x.0
    );

    env.harness.hover(4.0, 4.0);
    env.harness.pump_until_idle(20);
    assert!(
        effective_opacity(env.harness.window(), hover_lbl_1.id) < 0.05,
        "hover card must hide on pointer leave"
    );

    let coin_rect = node_effective_screen_rect(env.harness.window(), coin_host).expect("coin rect");
    env.harness.click(
        coin_rect.origin.x.0 + 78.0,
        coin_rect.origin.y.0 + coin_rect.size.height.0 * 0.5,
    );
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .active_tab,
        DomainTab::Activity,
        "clicking Per-Coin PnL bar must filter/navigate to Activity Fills"
    );
}

#[test]
fn lock_d9_three_tier_responsive_table_alignment_and_standard_ui_gates() {
    let book = seed_wallets_book(14, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 14, 36, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    env.harness.run_standard_ui_gates();

    env.harness
        .click_a11y(accesskit::Role::Tab, "Positions & Assets");
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .width_tier,
        WidthTier::Wide
    );
    env.harness.assert_rendered_text_integrity();

    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();
    let table_desc = descendants_of(env.harness.window(), table_host);
    let header_texts: Vec<(&str, ColAlign)> = vec![
        ("Coin", ColAlign::Start),
        ("Size", ColAlign::End),
        ("Notional", ColAlign::End),
        ("Entry", ColAlign::End),
        ("Mark", ColAlign::End),
        ("uPnL", ColAlign::End),
        ("ROE%", ColAlign::End),
        ("Liq dist.", ColAlign::End),
    ];
    let mut header_nodes: Vec<(NodeId, ColAlign)> = Vec::new();
    for (lbl, align) in &header_texts {
        let node = table_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some(*lbl))
            .unwrap_or_else(|| panic!("missing wide table header {lbl:?}"));
        header_nodes.push((node.id, *align));
    }
    let visible_rows: Vec<_> = table_desc
        .iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .take(3)
        .collect();
    assert!(!visible_rows.is_empty(), "expected visible perp table rows");

    let mut row_cells: Vec<Vec<NodeId>> = Vec::new();
    let mut right_aligned_notional_cells: Vec<NodeId> = Vec::new();
    for row in &visible_rows {
        let cells: Vec<NodeId> = descendants_of(env.harness.window(), row.id)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.kind == "Text"
                    && effective_opacity(env.harness.window(), n.id) > 0.5
                    && n.text
                        .as_deref()
                        .is_some_and(|t| !t.is_empty() && t != "Long" && t != "Short")
            })
            .take(header_nodes.len())
            .map(|n| n.id)
            .collect();
        if cells.len() == header_nodes.len() {
            right_aligned_notional_cells.push(cells[2]);
            row_cells.push(cells);
        }
    }
    assert!(
        !row_cells.is_empty(),
        "expected matched cell rows for header alignment check"
    );
    assert_column_headers_aligned(env.harness.window(), &header_nodes, &row_cells, 2.5);
    let wide_img = env.harness.readback();
    assert_column_right_ink_aligned(
        env.harness.window(),
        &wide_img,
        &right_aligned_notional_cells,
        4,
    );

    env.harness.resize(740.0, 680.0);
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .width_tier,
        WidthTier::Medium
    );
    env.harness.assert_rendered_text_integrity();
    assert_no_zero_size_canvases(env.harness.window());

    env.harness.resize(420.0, 340.0);
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .width_tier,
        WidthTier::Narrow
    );
    let narrow_rows: Vec<_> = descendants_of(env.harness.window(), table_host)
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .collect();
    assert!(!narrow_rows.is_empty());
    let pane_r = env
        .harness
        .rect_of(hl_widget(&env.harness, &env.harness.primary_pane).body_root());
    for nr in &narrow_rows {
        let rr = node_effective_screen_rect(env.harness.window(), nr.id).expect("narrow row rect");
        assert!(
            (rr.size.height.0 - 48.0).abs() <= 1.0,
            "narrow table card row must be 48px high, got {:.2}",
            rr.size.height.0
        );
        assert!(
            rr.right().0 <= pane_r.right().0 + 1.0,
            "narrow card must not overflow horizontally ({:.1} > {:.1})",
            rr.right().0,
            pane_r.right().0
        );
    }
    env.harness.assert_rendered_text_integrity();
    assert_no_zero_size_canvases(env.harness.window());

    env.harness.resize(1280.0, 800.0);
    env.harness.pump_until_idle(30);
    env.harness.click_a11y(accesskit::Role::Tab, "Analytics");
    env.harness.pump_until_idle(30);
    env.harness.run_standard_ui_gates();
}

#[test]
fn lock_d21_manage_modal_640px_2tab_topbar_dynamic_quota_and_dpr() {
    let book = seed_wallets_book(12, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 12, 16, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    env.harness
        .click_a11y(accesskit::Role::Button, "Add / Manage");
    env.harness.pump_until_idle(60);

    let manage_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .manage_modal_root()
        .expect("manage modal root");
    let modal_r = node_effective_screen_rect(env.harness.window(), manage_root)
        .expect("manage modal screen rect");
    assert!(
        (modal_r.size.width.0 - 640.0).abs() <= 2.0,
        "Manage Modal width must be 640px ±2, got {:.2}",
        modal_r.size.width.0
    );
    assert!(
        modal_r.size.height.0 <= 581.0,
        "Manage Modal height must stay <= 580px, got {:.2}",
        modal_r.size.height.0
    );

    let desc = descendants_of(env.harness.window(), manage_root);
    let tabs: Vec<_> = desc
        .iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Tab))
        .collect();
    assert_eq!(
        tabs.len(),
        2,
        "Manage Modal must expose exactly 2 Role::Tab items, got {}",
        tabs.len()
    );
    assert_eq!(tabs[0].a11y_label.as_deref(), Some("Wallets"));
    assert_eq!(tabs[1].a11y_label.as_deref(), Some("Bundles"));

    let mut tab_strip_root = tabs[0].id;
    let mut found_33px_strip = false;
    while let Some(parent) = env.harness.window().parent(tab_strip_root) {
        if parent == manage_root {
            break;
        }
        let pr = env.harness.rect_of(parent);
        if (pr.size.height.0 - 33.0).abs() <= 1.0
            && (pr.size.width.0 - modal_r.size.width.0).abs() <= 2.5
        {
            found_33px_strip = true;
            assert!(
                (pr.origin.x.0 - modal_r.origin.x.0).abs() <= 2.0,
                "flush 33px TabBar must align with modal left edge ({:.2} vs {:.2})",
                pr.origin.x.0,
                modal_r.origin.x.0
            );
            break;
        }
        tab_strip_root = parent;
    }
    assert!(
        found_33px_strip,
        "Manage Modal must have a flush 33px full-width TabBar strip"
    );

    assert!(
        !desc
            .iter()
            .any(|n| n.visible && n.a11y_role == Some(accesskit::Role::ProgressIndicator)),
        "Manage Modal must contain ZERO ProgressBar nodes"
    );
    assert!(
        !desc
            .iter()
            .any(|n| n.visible && n.a11y_role == Some(accesskit::Role::ComboBox)),
        "Manage Modal must contain ZERO Explorer Select/ComboBox nodes"
    );

    let theme = env
        .harness
        .host
        .current_theme(env.harness.headless.reactive());

    for dpr in [1.0f32, 1.5, 2.0] {
        env.harness.headless.resize_window(
            env.harness.win,
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::new(dpr),
        );
        env.harness.pump_until_idle(30);
        env.harness.assert_rendered_text_integrity();

        let mr = node_effective_screen_rect(env.harness.window(), manage_root)
            .expect("manage modal rect at dpr");
        let cur_desc = descendants_of(env.harness.window(), manage_root);
        let ws_txt = cur_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some("WS 8/8"))
            .unwrap_or_else(|| panic!("missing WS 8/8 quota badge at dpr={dpr}"));
        let rest_txt = cur_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some("REST 4/42"))
            .unwrap_or_else(|| panic!("missing REST 4/42 quota badge at dpr={dpr}"));
        let ws_badge = env
            .harness
            .window()
            .parent(ws_txt.id)
            .expect("ws badge root");
        let rest_badge = env
            .harness
            .window()
            .parent(rest_txt.id)
            .expect("rest badge root");
        let input_node = cur_desc
            .iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::TextInput)
                    && n.a11y_label.as_deref() == Some("EVM address")
            })
            .unwrap_or_else(|| panic!("missing single 0x TextInput at dpr={dpr}"));
        let add_btn = cur_desc
            .iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some("Add")
            })
            .unwrap_or_else(|| panic!("missing Add button at dpr={dpr}"));

        for (name, b_root) in [("WS 8/8", ws_badge), ("REST 4/42", rest_badge)] {
            let vis = env
                .harness
                .window()
                .visual_style(b_root)
                .expect("quota badge visual");
            assert_eq!(
                vis.corner_radius,
                CornerRadii::all(theme.radius.base),
                "quota badge {name} must use radius.base at dpr={dpr}"
            );
            assert!(
                vis.border.width.0 <= 0.01,
                "quota badge {name} must be borderless at dpr={dpr}"
            );
            let br =
                node_effective_screen_rect(env.harness.window(), b_root).expect("quota badge rect");
            assert!(
                (br.size.height.0 - 20.0).abs() <= 0.8,
                "quota badge {name} height must be 20px at dpr={dpr}, got {:.2}",
                br.size.height.0
            );
        }

        let ws_r = node_effective_screen_rect(env.harness.window(), ws_badge).expect("ws r");
        let rest_r = node_effective_screen_rect(env.harness.window(), rest_badge).expect("rest r");
        let in_r =
            node_effective_screen_rect(env.harness.window(), input_node.id).expect("input r");
        let add_r = node_effective_screen_rect(env.harness.window(), add_btn.id).expect("add r");

        let cy = ws_r.origin.y.0 + ws_r.size.height.0 * 0.5;
        for (name, r) in [("REST", rest_r), ("Input", in_r), ("Add", add_r)] {
            let r_cy = r.origin.y.0 + r.size.height.0 * 0.5;
            assert!(
                (r_cy - cy).abs() <= 2.5,
                "top bar item {name} must stay on single row at dpr={dpr} ({r_cy:.2} vs {cy:.2})"
            );
        }
        assert!(
            ws_r.right().0 <= rest_r.origin.x.0 + 0.5
                && rest_r.right().0 <= in_r.origin.x.0 + 0.5
                && in_r.right().0 <= add_r.origin.x.0 + 0.5
                && add_r.right().0 <= mr.right().0 + 0.5,
            "top bar items must not overlap or clip at dpr={dpr}: ws={ws_r:?}, rest={rest_r:?}, in={in_r:?}, add={add_r:?}, modal={mr:?}"
        );
    }

    env.harness.headless.resize_window(
        env.harness.win,
        LogicalSize::new(px(1280.0), px(800.0)),
        ScaleFactor::ONE,
    );
    env.harness.set_language(Locale::ZhCn);
    env.harness.pump_until_idle(30);
    env.harness.assert_rendered_text_integrity();
    let zh_tabs: Vec<_> = descendants_of(env.harness.window(), manage_root)
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Tab))
        .collect();
    assert_eq!(zh_tabs.len(), 2);
    assert_eq!(zh_tabs[0].a11y_label.as_deref(), Some("钱包"));
    assert_eq!(zh_tabs[1].a11y_label.as_deref(), Some("组合"));

    env.harness.set_language(Locale::En);
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(30);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_manage_open()
    );
}

#[test]
fn lock_d25_42px_compact_2line_sidebar_rows_collapse_zero_width_stripe_and_dpr() {
    let book = seed_wallets_book(12, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 12, 16, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let (sb_root, sb_list) = {
        let sh = hl_widget(&env.harness, &env.harness.primary_pane).shell();
        (sh.sidebar_root(), sh.sidebar_list_host())
    };
    let alpha_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale row");
    let chevron = descendants_of(env.harness.window(), alpha_row.id)
        .into_iter()
        .find(|n| {
            n.visible
                && n.kind == "Box"
                && (n.width - 14.0).abs() <= 1.5
                && (n.height - 14.0).abs() <= 1.5
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .expect("Alpha Whale sub-account chevron");
    click_effective_node(&mut env.harness, chevron.id);
    env.harness.pump_until_idle(30);

    for dpr in [1.0f32, 1.5, 2.0] {
        env.harness.headless.resize_window(
            env.harness.win,
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::new(dpr),
        );
        env.harness.pump_until_idle(30);
        env.harness.assert_rendered_text_integrity();

        let sb_r = env.harness.rect_of(sb_root);
        assert!(
            (sb_r.size.width.0 - 216.0).abs() <= 0.6,
            "sidebar width must remain 216px at dpr={dpr}, got {:.2}",
            sb_r.size.width.0
        );

        let sb_desc = descendants_of(env.harness.window(), sb_list);
        let visible_rows: Vec<_> = sb_desc
            .iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::ListItem)
                    && effective_opacity(env.harness.window(), n.id) > 0.5
            })
            .collect();
        assert!(
            visible_rows.len() >= 5,
            "expected >=5 visible sidebar rows at dpr={dpr}"
        );
        for row in &visible_rows {
            let rr = node_effective_screen_rect(env.harness.window(), row.id)
                .expect("sidebar row effective rect");
            assert!(
                (rr.size.height.0 - 42.0).abs() <= 1.0,
                "sidebar row {:?} height must be 42px ±1 at dpr={dpr}, got {:.2}",
                row.a11y_label,
                rr.size.height.0
            );
            assert!(
                rr.right().0 <= sb_r.right().0 + 0.8,
                "sidebar row {:?} overflowed sidebar right edge at dpr={dpr} ({:.2} > {:.2})",
                row.a11y_label,
                rr.right().0,
                sb_r.right().0
            );
        }

        let unified_row = visible_rows
            .iter()
            .find(|n| n.a11y_label.as_deref() == Some("Unified PM"))
            .expect("Unified PM row");
        let u_rr =
            node_effective_screen_rect(env.harness.window(), unified_row.id).expect("unified rect");
        let u_desc = descendants_of(env.harness.window(), unified_row.id);

        let stripe = u_desc
            .iter()
            .find(|n| {
                n.visible
                    && n.kind == "Box"
                    && (n.width - 2.0).abs() <= 0.6
                    && (n.height - 24.0).abs() <= 1.0
            })
            .unwrap_or_else(|| {
                panic!("Unified PM must have absolute 2x24 color stripe at dpr={dpr}")
            });
        let stripe_r = node_effective_screen_rect(env.harness.window(), stripe.id)
            .expect("stripe effective rect");
        assert!(
            (stripe_r.origin.x.0 - u_rr.origin.x.0).abs() <= 0.8,
            "left 2px color stripe must sit flush at row left edge at dpr={dpr} ({:.2} vs {:.2})",
            stripe_r.origin.x.0,
            u_rr.origin.x.0
        );

        assert!(
            !u_desc.iter().any(|n| {
                n.visible
                    && n.kind == "Box"
                    && (n.width - 14.0).abs() <= 1.5
                    && (n.height - 14.0).abs() <= 1.5
            }),
            "absent chevron on Unified PM must genuinely collapse (display_none) at dpr={dpr}"
        );
        assert!(
            !u_desc.iter().any(|n| {
                n.visible
                    && n.kind == "Icon"
                    && (n.width - 10.0).abs() <= 1.5
                    && (n.height - 10.0).abs() <= 1.5
            }),
            "absent pin icon on Unified PM must genuinely collapse (display_none) at dpr={dpr}"
        );

        let u_name = u_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some("Unified PM"))
            .expect("Unified PM label text");
        let u_name_r =
            node_effective_screen_rect(env.harness.window(), u_name.id).expect("u_name rect");
        assert!(
            (u_name_r.origin.x.0 - (u_rr.origin.x.0 + 8.0)).abs() <= 1.2,
            "absolute 2px color stripe must consume 0px flex width (name x={:.2}, expected {:.2}) at dpr={dpr}",
            u_name_r.origin.x.0,
            u_rr.origin.x.0 + 8.0
        );
        assert!(
            u_name_r.size.width.0 >= 115.0,
            "Unified PM wallet name width must be >= 115px at dpr={dpr}, got {:.2}",
            u_name_r.size.width.0
        );

        let u_ws_text = u_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some("WS"))
            .expect("Unified PM WS badge text");
        let u_ws_badge = env
            .harness
            .window()
            .parent(u_ws_text.id)
            .expect("Unified PM WS badge root");
        let u_ws_r =
            node_effective_screen_rect(env.harness.window(), u_ws_badge).expect("u_ws rect");
        assert!(
            u_name_r.right().0 <= u_ws_r.origin.x.0 + 0.5,
            "Unified PM name must not overlap WS badge at dpr={dpr} ({:.2} > {:.2})",
            u_name_r.right().0,
            u_ws_r.origin.x.0
        );

        let alpha_cur = visible_rows
            .iter()
            .find(|n| n.a11y_label.as_deref() == Some("Alpha Whale"))
            .expect("Alpha Whale visible row");
        let a_desc = descendants_of(env.harness.window(), alpha_cur.id);
        let a_name = a_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some("Alpha Whale"))
            .expect("Alpha Whale label");
        let a_name_r =
            node_effective_screen_rect(env.harness.window(), a_name.id).expect("a_name rect");
        assert!(
            a_name_r.size.width.0 >= 115.0,
            "Alpha Whale wallet name width (even with chevron + pin + WS badge) must be >= 115px at dpr={dpr}, got {:.2}",
            a_name_r.size.width.0
        );

        let bundle_row = visible_rows
            .iter()
            .find(|n| n.a11y_label.as_deref() == Some("Core Whales"))
            .expect("Core Whales bundle row");
        let b_desc = descendants_of(env.harness.window(), bundle_row.id);
        assert!(
            !b_desc
                .iter()
                .any(|n| n.visible && matches!(n.text.as_deref(), Some("WS" | "REST"))),
            "Bundle row must collapse StreamBadge via display_none at dpr={dpr}"
        );
        let b_name = b_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some("Core Whales"))
            .expect("Core Whales label");
        let b_name_r =
            node_effective_screen_rect(env.harness.window(), b_name.id).expect("b_name rect");
        assert!(
            b_name_r.size.width.0 >= 140.0,
            "Bundle row name must reclaim collapsed badge width (>= 140px) at dpr={dpr}, got {:.2}",
            b_name_r.size.width.0
        );

        let sub_row = visible_rows
            .iter()
            .find(|n| {
                n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Basis Sub"))
            })
            .expect("Basis Sub sub-account row");
        let s_rr = node_effective_screen_rect(env.harness.window(), sub_row.id).expect("sub rect");
        let s_desc = descendants_of(env.harness.window(), sub_row.id);
        assert!(
            !s_desc
                .iter()
                .any(|n| n.visible && matches!(n.text.as_deref(), Some("WS" | "REST"))),
            "SubAccount row must collapse StreamBadge via display_none at dpr={dpr}"
        );
        assert!(
            !s_desc.iter().any(|n| {
                n.visible
                    && n.kind == "Box"
                    && (n.width - 2.0).abs() <= 0.6
                    && (n.height - 24.0).abs() <= 1.0
            }),
            "SubAccount row must hide left 2px color stripe via display_none at dpr={dpr}"
        );
        let s_name = s_desc
            .iter()
            .find(|n| n.visible && n.text.as_deref().is_some_and(|t| t.contains("Basis Sub")))
            .expect("Basis Sub label text");
        let s_name_r =
            node_effective_screen_rect(env.harness.window(), s_name.id).expect("s_name rect");
        assert!(
            s_name_r.origin.x.0 >= s_rr.origin.x.0 + 16.5,
            "SubAccount row must use 18px left indent at dpr={dpr} ({:.2} vs {:.2})",
            s_name_r.origin.x.0,
            s_rr.origin.x.0
        );
    }
}
