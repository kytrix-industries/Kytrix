use std::time::Duration;

use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidLedgerEvent, HyperliquidTransferDirection,
        HyperliquidTwapStatusKind, HyperliquidUserFill, HyperliquidWalletUpdate,
    },
    market::TradeSide,
    ports::VenueDirectory,
    venue::VenueId,
};
use smol_str::SmolStr;
use ui::{
    controls::feedback::BadgeTone,
    event::{KeyCode, Modifiers},
    headless::{effective_opacity, node_effective_screen_rect, node_text_style},
    math::{LogicalSize, px},
    theme::MarketColorScheme,
};
use widget::{
    headless::assertions::{assert_contains_text, find_node_by_a11y},
    persistence::FollowGroup,
};
use widget_hyperliquid_wallet::{
    address_book::{HyperliquidAddressBookStore, WalletDraft},
    config::{
        ActiveScope, AlertConfig, DomainTab, DustFilter, HyperliquidWalletConfig, OverviewViewMode,
        PositionsSubTab,
    },
    coordinator::CoordinatorConfig,
    format::PRIVACY_MASK,
    model::{EffectiveStreamKind, StreamHealth},
    sound::{CUE_WALLET_LARGE_FILL, CUE_WALLET_LARGE_TRANSFER, CUE_WALLET_LIQUIDATION},
};

use crate::fixtures::{
    BASE_NOW_MS, CountingMarketHub, addr, click_effective_node, color_rgb_eq, dec, descendants_of,
    hip3_listing, hl_widget, hydrate_all_seeded_wallets, make_liq_fill, make_twap_history_entry,
    mount_two_pane_wallet_env, mount_wallet_env, perp_listing, push_active_twap_for_wallet1,
    right_click_node, seed_rich_wallets_hub, seed_wallets_book, spot_listing, ts, tx_hash,
    visible_texts_under,
};

fn assert_badge_visual_matches_tone(
    window: &ui::app::Window,
    theme: &ui::theme::Theme,
    badge_root: ui::tree::NodeId,
    expected_label: &str,
    expected_tone: BadgeTone,
    expect_dot: bool,
) {
    let desc = descendants_of(window, badge_root);
    let lbl_node = desc
        .iter()
        .find(|n| n.visible && n.kind == "Text" && n.text.as_deref() == Some(expected_label))
        .unwrap_or_else(|| {
            panic!("expected visible badge label {expected_label:?} under {badge_root:?}")
        });
    let expected_fg = match expected_tone {
        BadgeTone::Success => theme.palette.success,
        BadgeTone::Info => theme.palette.info,
        BadgeTone::Warning => theme.palette.warning,
        BadgeTone::Danger => theme.palette.danger,
        _ => theme.palette.text_secondary,
    };
    let expected_bg = match expected_tone {
        BadgeTone::Success => theme.palette.success_soft,
        BadgeTone::Info => theme.palette.info_soft,
        BadgeTone::Warning => theme.palette.warning_soft,
        BadgeTone::Danger => theme.palette.danger_soft,
        _ => theme.palette.chrome_well,
    };
    let ts = node_text_style(window, lbl_node.id).expect("badge label text style");
    assert!(
        color_rgb_eq(ts.color, expected_fg),
        "badge {expected_label:?} fg color {:?} != expected {:?}",
        ts.color,
        expected_fg
    );
    let bg = window
        .visual_style(badge_root)
        .expect("badge root visual style")
        .background;
    assert!(
        color_rgb_eq(bg, expected_bg),
        "badge {expected_label:?} bg color {:?} != expected {:?}",
        bg,
        expected_bg
    );

    let dot_nodes: Vec<_> = desc
        .iter()
        .filter(|n| {
            n.visible
                && n.kind == "Box"
                && (n.width - 6.0).abs() <= 0.6
                && (n.height - 6.0).abs() <= 0.6
                && effective_opacity(window, n.id) > 0.5
        })
        .collect();
    if expect_dot {
        assert_eq!(
            dot_nodes.len(),
            1,
            "WS badge {expected_label:?} must have 1 visible 6x6 live_dot"
        );
    } else {
        assert_eq!(
            dot_nodes.len(),
            0,
            "non-WS badge {expected_label:?} must have 0 visible live_dot nodes"
        );
    }
}

#[test]
fn behavior_d3_d14_d15_ws_green_rest_blue_4_surfaces_pure_click_pin_decoupling_2_panes_borrow_and_swap()
 {
    let book = seed_wallets_book(50, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 50, 16, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let theme = env
        .harness
        .host
        .current_theme(env.harness.headless.reactive());

    let sb_list = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .sidebar_list_host();
    let sb_alpha_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale sidebar row");
    let sb_rest_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest sidebar row");
    assert!(
        sb_rest_row.y < sb_alpha_row.y + 120.0,
        "Pinned REST wallet must stay sorted in pinned top section"
    );
    assert_eq!(
        env.book.load().document.permanent_ws_count(),
        8,
        "pinning a REST wallet must never consume a WS slot"
    );

    let find_badge_root_in = |window: &ui::app::Window, container: ui::tree::NodeId, lbl: &str| {
        let text_n = descendants_of(window, container)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.text.as_deref() == Some(lbl)
                    && effective_opacity(window, n.id) > 0.5
                    && node_effective_screen_rect(window, n.id)
                        .is_some_and(|r| r.origin.y.0 > -500.0)
            })
            .unwrap_or_else(|| panic!("missing badge text {lbl:?} inside {container:?}"));
        window.parent(text_n.id).expect("badge root parent")
    };

    let sb_ws_badge = find_badge_root_in(env.harness.window(), sb_alpha_row.id, "WS");
    let sb_rest_badge = find_badge_root_in(env.harness.window(), sb_rest_row.id, "REST");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        sb_ws_badge,
        "WS",
        BadgeTone::Success,
        true,
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        sb_rest_badge,
        "REST",
        BadgeTone::Info,
        false,
    );
    assert!(
        env.harness
            .window()
            .tooltip(sb_ws_badge)
            .is_some_and(|t| t.contains("Permanent live WS")),
        "WS badge tooltip must describe permanent WS state and slots"
    );

    let ws_before_click = env.book.load().document.permanent_ws_addresses();
    let scope_before_click = hl_widget(&env.harness, &env.harness.primary_pane)
        .config_ref()
        .scope
        .clone();
    click_effective_node(&mut env.harness, sb_ws_badge);
    click_effective_node(&mut env.harness, sb_rest_badge);
    env.harness.pump_until_idle(20);
    assert_eq!(
        env.book.load().document.permanent_ws_addresses(),
        ws_before_click,
        "clicking WS/REST badge directly must never mutate stream_mode"
    );
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .scope,
        scope_before_click,
        "clicking WS/REST badge directly must be pure non-mutating status"
    );

    let ov_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .overview_host();
    let ov_ws_badge = find_badge_root_in(env.harness.window(), ov_host, "WS");
    let ov_rest_badge = find_badge_root_in(env.harness.window(), ov_host, "REST");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        ov_ws_badge,
        "WS",
        BadgeTone::Success,
        true,
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        ov_rest_badge,
        "REST",
        BadgeTone::Info,
        false,
    );

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(30);
    let card_ws_badge = find_badge_root_in(env.harness.window(), ov_host, "WS");
    let card_rest_badge = find_badge_root_in(env.harness.window(), ov_host, "REST");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        card_ws_badge,
        "WS",
        BadgeTone::Success,
        true,
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        card_rest_badge,
        "REST",
        BadgeTone::Info,
        false,
    );

    click_effective_node(&mut env.harness, sb_rest_row.id);
    env.harness.pump_until_idle(30);
    let full_snap = env.coord.slot_snapshot();
    assert_eq!(full_snap.permanent_ws.len(), 8);
    assert!(full_snap.temp_focus_ws.is_empty());
    assert_eq!(full_snap.rest_focused, vec![addr(9)]);
    assert_eq!(
        env.coord.effective_stream_status(addr(9)).effective,
        EffectiveStreamKind::RestFocused
    );
    let kpi_badge = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .kpi_stream_badge()
        .root();
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        kpi_badge,
        "REST",
        BadgeTone::Info,
        false,
    );

    env.harness
        .click_a11y(accesskit::Role::Button, "Upgrade to live WS");
    env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_swap_open(),
        "upgrading 9th REST wallet at 8/8 full must open Full-8-Slot WS Swap Picker"
    );
    assert_contains_text(env.harness.window(), "Replace a live WS slot");
    env.harness.click_text("Swap WS slot");
    env.harness.pump_until_idle(30);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_swap_open()
    );
    assert_eq!(env.book.load().document.permanent_ws_count(), 8);
    assert!(
        env.book
            .load()
            .document
            .permanent_ws_addresses()
            .contains(&addr(9)),
        "Full-8-Slot WS Swap Picker must atomically promote target wallet into WS slots"
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        kpi_badge,
        "WS",
        BadgeTone::Success,
        true,
    );

    env.harness
        .click_a11y(accesskit::Role::Button, "Add / Manage");
    env.harness.pump_until_idle(60);
    let manage_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .manage_modal_root()
        .expect("manage modal root");
    let modal_ws_badge = find_badge_root_in(env.harness.window(), manage_root, "WS");
    let modal_rest_badge = find_badge_root_in(env.harness.window(), manage_root, "REST");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        modal_ws_badge,
        "WS",
        BadgeTone::Success,
        true,
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        modal_rest_badge,
        "REST",
        BadgeTone::Info,
        false,
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(30);

    env.hub
        .inner
        .state
        .write()
        .hl_vault_equities
        .insert(addr(9), Err(MarketError::Timeout));
    let coord_c = env.coord.clone();
    env.harness
        .runtime
        .block_on(async move { coord_c.fetch_wallet_tier2(addr(9)).await });
    env.harness.pump_until_idle(30);
    assert_eq!(
        env.coord.effective_stream_status(addr(9)).health,
        StreamHealth::Degraded
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        kpi_badge,
        "DEGRADED",
        BadgeTone::Warning,
        false,
    );

    {
        let mut st = env.hub.inner.state.write();
        st.hl_perp_states.insert(addr(9), Err(MarketError::Timeout));
        st.hl_spot_states.insert(addr(9), Err(MarketError::Timeout));
    }
    let coord_f = env.coord.clone();
    env.harness
        .runtime
        .block_on(async move { coord_f.fetch_wallet_tier1(addr(9)).await });
    env.harness.pump_until_idle(30);
    assert_eq!(
        env.coord.effective_stream_status(addr(9)).health,
        StreamHealth::Failed
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        kpi_badge,
        "ERROR",
        BadgeTone::Danger,
        false,
    );

    let book_borrow = seed_wallets_book(10, 5, false);
    let hub_borrow = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub_borrow, 10, 12, BASE_NOW_MS);
    let mut borrow_env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book_borrow,
        hub_borrow,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut borrow_env, &[addr(1)]);
    assert_eq!(borrow_env.coord.slot_snapshot().permanent_ws.len(), 5);
    let b_sb = hl_widget(&borrow_env.harness, &borrow_env.harness.primary_pane)
        .shell()
        .sidebar_list_host();
    let w9_row = descendants_of(borrow_env.harness.window(), b_sb)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest row in borrow test");
    click_effective_node(&mut borrow_env.harness, w9_row.id);
    borrow_env.harness.pump_until_idle(30);
    assert_eq!(
        borrow_env.coord.effective_stream_status(addr(9)).effective,
        EffectiveStreamKind::TemporaryFocusWs,
        "focusing REST wallet with <8 permanent WS must borrow an idle WS slot"
    );
    let borrow_kpi = hl_widget(&borrow_env.harness, &borrow_env.harness.primary_pane)
        .shell()
        .kpi_stream_badge()
        .root();
    assert_badge_visual_matches_tone(
        borrow_env.harness.window(),
        &theme,
        borrow_kpi,
        "WS",
        BadgeTone::Success,
        true,
    );
    assert!(
        borrow_env
            .harness
            .window()
            .tooltip(borrow_kpi)
            .is_some_and(|t| t.contains("Temporary focus WS")),
        "temp borrowed WS tooltip must explain temporary focus borrow"
    );
    let w9_row_again = descendants_of(borrow_env.harness.window(), b_sb)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest row to deselect");
    click_effective_node(&mut borrow_env.harness, w9_row_again.id);
    borrow_env.harness.pump_until_idle(30);
    assert_eq!(
        borrow_env.coord.effective_stream_status(addr(9)).effective,
        EffectiveStreamKind::RestBackground,
        "leaving focused REST wallet must release temporary WS borrow"
    );

    let shared_book = seed_wallets_book(6, 4, true);
    let shared_hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&shared_hub, 10, 12, BASE_NOW_MS);
    let (mut dual_env, left_pane, right_pane) = mount_two_pane_wallet_env(
        HyperliquidWalletConfig::default(),
        HyperliquidWalletConfig::default(),
        shared_book,
        shared_hub,
        LogicalSize::new(px(1440.0), px(800.0)),
    );
    hydrate_all_seeded_wallets(&mut dual_env, &[]);
    let mut added = WalletDraft::new(addr(42));
    added.alias = SmolStr::new_static("Shared Sync Whale");
    dual_env.book.add_wallet(added).expect("add shared wallet");
    dual_env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&dual_env.harness, &left_pane)
            .engine()
            .state(addr(42))
            .is_some()
    );
    assert!(
        hl_widget(&dual_env.harness, &right_pane)
            .engine()
            .state(addr(42))
            .is_some()
    );
    assert_contains_text(dual_env.harness.window(), "Shared Sync Whale");
}

#[test]
fn behavior_d4_d5_d12_all_5_tabs_scopes_dual_overview_unified_hip3_twap_vaults_staking_subs_role_fees()
 {
    let book = seed_wallets_book(10, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 24, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(820.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
    push_active_twap_for_wallet1(&mut env);

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(25);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .overview_view_mode,
        OverviewViewMode::Cards
    );
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Comparison table");
    env.harness.pump_until_idle(25);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .overview_view_mode,
        OverviewViewMode::Table
    );

    let sb_list = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .sidebar_list_host();
    let bundle_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Core Whales"))
        .expect("Core Whales bundle row");
    click_effective_node(&mut env.harness, bundle_row.id);
    env.harness.pump_until_idle(25);
    for tab in [
        "Overview",
        "Positions & Assets",
        "Orders & TWAP",
        "Activity & Flows",
        "Analytics",
    ] {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(25);
        env.harness.assert_rendered_text_integrity();
    }

    let alpha_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale row");
    click_effective_node(&mut env.harness, alpha_row.id);
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "3.5bp");

    let alpha_chevron = descendants_of(env.harness.window(), alpha_row.id)
        .into_iter()
        .find(|n| {
            n.visible
                && n.kind == "Box"
                && (n.width - 14.0).abs() <= 1.5
                && (n.height - 14.0).abs() <= 1.5
                && effective_opacity(env.harness.window(), n.id) > 0.5
        })
        .expect("Alpha Whale sub-accounts expand chevron");
    click_effective_node(&mut env.harness, alpha_chevron.id);
    env.harness.pump_until_idle(30);
    assert!(
        visible_texts_under(env.harness.window(), sb_list)
            .iter()
            .any(|t| t.contains("Basis Sub")),
        "expanding sub-accounts chevron must show sub-account rows"
    );

    let eq_before_merge = hl_widget(&env.harness, &env.harness.primary_pane)
        .engine()
        .compute_scope_aggregate(
            &hl_widget(&env.harness, &env.harness.primary_pane)
                .config_ref()
                .scope,
            &env.book.load().document,
        )
        .total_equity;
    env.harness
        .click_a11y(accesskit::Role::Button, "Merge sub-accounts");
    env.harness.pump_until_idle(30);
    let eq_after_merge = hl_widget(&env.harness, &env.harness.primary_pane)
        .engine()
        .compute_scope_aggregate(
            &hl_widget(&env.harness, &env.harness.primary_pane)
                .config_ref()
                .scope,
            &env.book.load().document,
        )
        .total_equity;
    assert!(
        eq_after_merge > eq_before_merge + 50_000.0,
        "Master+Sub merge toggle must roll up sub-account equity ({eq_before_merge} -> {eq_after_merge})"
    );
    env.harness
        .click_a11y(accesskit::Role::Button, "Merge sub-accounts");
    env.harness.pump_until_idle(25);

    env.harness
        .click_a11y(accesskit::Role::Tab, "Positions & Assets");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "BTC");
    assert_contains_text(env.harness.window(), "TSLA");
    assert_contains_text(env.harness.window(), "All DEXes");
    env.harness.click_text("All DEXes");
    env.harness.pump_until_idle(20);
    env.harness.click_text("xyz");
    env.harness.pump_until_idle(25);
    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();
    let xyz_texts = visible_texts_under(env.harness.window(), table_host);
    assert!(xyz_texts.iter().any(|t| t.contains("TSLA")));
    assert!(!xyz_texts.iter().any(|t| t == "BTC"));
    env.harness.click_a11y(accesskit::Role::ComboBox, "xyz");
    env.harness.pump_until_idle(20);
    env.harness.click_text("All DEXes");
    env.harness.pump_until_idle(25);

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Vaults & Staking");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "Hyperliquidity Provider (HLP)");
    assert_contains_text(env.harness.window(), "Staked HYPE");
    assert_contains_text(env.harness.window(), "18.40%");

    env.harness
        .click_a11y(accesskit::Role::Tab, "Orders & TWAP");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "BTC");
    env.harness.click_a11y(accesskit::Role::RadioButton, "TWAP");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "Running");
    assert_contains_text(env.harness.window(), "37.50%");

    let pm_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Unified PM"))
        .expect("Unified PM row");
    click_effective_node(&mut env.harness, pm_row.id);
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "Unified");
    env.harness
        .click_a11y(accesskit::Role::Tab, "Positions & Assets");
    env.harness.pump_until_idle(25);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Borrow / Lend");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "USDC");
    assert_contains_text(env.harness.window(), "ETH");

    let agent_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Agent Desk"))
        .expect("Agent Desk row");
    click_effective_node(&mut env.harness, agent_row.id);
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "Agent");

    let missing_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Missing Role"))
        .expect("Missing Role row");
    click_effective_node(&mut env.harness, missing_row.id);
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "Unregistered");
}

#[test]
fn behavior_d7_accounting_conservation_upnl_split_carry_liq_severity_truncation_and_roi_notice() {
    let book = seed_wallets_book(4, 4, false);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 4, 30, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(2),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Overview,
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1), addr(2)]);

    let w2_metrics = hl_widget(&env.harness, &env.harness.primary_pane)
        .engine()
        .state(addr(2))
        .expect("w2 state")
        .metrics;
    assert!(w2_metrics.is_unified_or_pm);
    assert!(
        w2_metrics.total_equity < 130_000.0 && w2_metrics.total_equity > 65_000.0,
        "Unified/PM total_equity must NOT double-count perp account_value ({:.2})",
        w2_metrics.total_equity
    );

    let sb_list = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .sidebar_list_host();
    let alpha_row = descendants_of(env.harness.window(), sb_list)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale row");
    click_effective_node(&mut env.harness, alpha_row.id);
    env.harness.pump_until_idle(30);

    let w1_metrics = hl_widget(&env.harness, &env.harness.primary_pane)
        .engine()
        .state(addr(1))
        .expect("w1 state")
        .metrics;
    assert!(
        (w1_metrics.total_upnl - (w1_metrics.perp_upnl + w1_metrics.spot_upnl)).abs() < 1e-6,
        "Total uPnL must equal perp_upnl + spot_upnl"
    );
    assert!(w1_metrics.carry_24h_usd.abs() > 1.0);

    let kpi_strip = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .kpi_strip();
    assert!(
        visible_texts_under(env.harness.window(), kpi_strip)
            .iter()
            .any(|t| t.contains("10k fills")),
        "KPI strip must display 10k truncation badge when fills_truncated == true"
    );
    let upnl_card_tip = descendants_of(env.harness.window(), kpi_strip)
        .into_iter()
        .find_map(|n| {
            env.harness
                .window()
                .tooltip(n.id)
                .filter(|tip| tip.contains("Perp uPnL") && tip.contains("Spot uPnL"))
                .map(str::to_owned)
        });
    assert!(
        upnl_card_tip.is_some(),
        "Total uPnL KPI card tooltip must expose Perp uPnL & Spot uPnL split"
    );

    env.harness
        .click_a11y(accesskit::Role::Tab, "Positions & Assets");
    env.harness.pump_until_idle(30);
    let theme = env
        .harness
        .host
        .current_theme(env.harness.headless.reactive());
    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();
    let table_texts = descendants_of(env.harness.window(), table_host);
    let has_danger_liq = table_texts.iter().any(|n| {
        n.visible
            && n.text.as_deref().is_some_and(|t| t.ends_with('%'))
            && node_text_style(env.harness.window(), n.id)
                .is_some_and(|ts| color_rgb_eq(ts.color, theme.palette.danger))
    });
    let has_warning_liq = table_texts.iter().any(|n| {
        n.visible
            && n.text.as_deref().is_some_and(|t| t.ends_with('%'))
            && node_text_style(env.harness.window(), n.id)
                .is_some_and(|ts| color_rgb_eq(ts.color, theme.palette.warning))
    });
    assert!(
        has_danger_liq,
        "Liq Dist < 5% must render with Danger color"
    );
    assert!(
        has_warning_liq,
        "Liq Dist < 15% must render with Warning color"
    );

    env.harness.click_a11y(accesskit::Role::Tab, "Analytics");
    env.harness.pump_until_idle(30);
    let an_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .analytics_host();
    let has_roi_notice = descendants_of(env.harness.window(), an_host)
        .into_iter()
        .any(|n| {
            env.harness
                .window()
                .tooltip(n.id)
                .is_some_and(|tip| tip.contains("ROI reflects net cashflow transfers"))
        });
    assert!(
        has_roi_notice,
        "Analytics chart notice badge tooltip must display ROI cashflow distortion notice"
    );
    let an_texts = visible_texts_under(env.harness.window(), an_host);
    assert!(
        !an_texts.iter().any(|t| t == "No chart data in this range"),
        "Analytics charts must hydrate 30D fills using injected WalletClock, saw: {an_texts:?}"
    );
}

#[test]
fn behavior_d8_publish_only_follow_group_hover_card_and_context_menu() {
    let book = seed_wallets_book(4, 4, false);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 4, 16, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Positions,
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        Some(FollowGroup::GROUP_1),
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
    push_active_twap_for_wallet1(&mut env);

    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();

    let click_row_containing = |h: &mut widget::headless::harness::WidgetHarness, needle: &str| {
        let rows: Vec<_> = descendants_of(h.window(), table_host)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Row)
                    && effective_opacity(h.window(), n.id) > 0.5
            })
            .collect();
        let target = rows
            .into_iter()
            .find(|r| {
                visible_texts_under(h.window(), r.id)
                    .iter()
                    .any(|t| t.contains(needle))
            })
            .unwrap_or_else(|| panic!("no table row containing {needle:?}"));
        click_effective_node(h, target.id);
        h.pump_until_idle(25);
        target.id
    };

    let btc_row = click_row_containing(&mut env.harness, "BTC");
    assert_eq!(
        env.harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1)
            .map(|s| s.listing.clone()),
        Some(perp_listing("BTC"))
    );

    click_row_containing(&mut env.harness, "TSLA");
    assert_eq!(
        env.harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1)
            .map(|s| s.listing.clone()),
        Some(hip3_listing("TSLA"))
    );

    let btc_r = node_effective_screen_rect(env.harness.window(), btc_row).expect("btc row rect");
    env.harness.hover(
        btc_r.origin.x.0 + 40.0,
        btc_r.origin.y.0 + btc_r.size.height.0 * 0.5,
    );
    env.harness.pump_until_idle(20);
    let has_table_hover_card = env.harness.dom_nodes().into_iter().any(|n| {
        n.visible
            && n.text.as_deref() == Some("BTC (USDC)")
            && effective_opacity(env.harness.window(), n.id) > 0.5
    });
    assert!(
        has_table_hover_card,
        "hovering table row must display persistent HoverCard with BTC (USDC)"
    );

    env.harness.spy.clear_clipboard();
    env.harness.spy.clear_toasts();
    env.harness.spy.clear_open_urls();
    right_click_node(&mut env.harness, btc_row);
    env.harness.pump_until_idle(20);
    assert_contains_text(env.harness.window(), "Sync BTC to linked panes");
    env.harness.click_text("Copy BTC");
    env.harness.pump_until_idle(25);
    assert_eq!(
        env.harness.spy.clipboard().last().map(|s| s.as_str()),
        Some("BTC")
    );
    assert!(
        env.harness
            .spy
            .toasts()
            .iter()
            .any(|t| t.title.contains("Copied BTC"))
    );

    right_click_node(&mut env.harness, btc_row);
    env.harness.pump_until_idle(20);
    env.harness
        .click_text("Open wallet in Hyperliquid Explorer");
    env.harness.pump_until_idle(25);
    assert!(
        env.harness
            .spy
            .open_urls()
            .iter()
            .any(|u| u.contains("app.hyperliquid.xyz/explorer/address/"))
    );

    env.harness.click_a11y(accesskit::Role::RadioButton, "Spot");
    env.harness.pump_until_idle(30);
    click_row_containing(&mut env.harness, "HYPE");
    assert_eq!(
        env.harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1)
            .map(|s| s.listing.clone()),
        Some(spot_listing("HYPE"))
    );

    env.harness
        .click_a11y(accesskit::Role::Tab, "Orders & TWAP");
    env.harness.pump_until_idle(30);
    click_row_containing(&mut env.harness, "ETH");
    assert_eq!(
        env.harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1)
            .map(|s| s.listing.clone()),
        Some(perp_listing("ETH"))
    );

    env.harness.click_a11y(accesskit::Role::RadioButton, "TWAP");
    env.harness.pump_until_idle(30);
    click_row_containing(&mut env.harness, "BTC");
    assert_eq!(
        env.harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1)
            .map(|s| s.listing.clone()),
        Some(perp_listing("BTC"))
    );

    env.harness
        .click_a11y(accesskit::Role::Tab, "Activity & Flows");
    env.harness.pump_until_idle(30);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Fills");
    env.harness.pump_until_idle(30);
    click_row_containing(&mut env.harness, "SOL");
    assert_eq!(
        env.harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(FollowGroup::GROUP_1)
            .map(|s| s.listing.clone()),
        Some(perp_listing("SOL"))
    );
}

#[test]
fn behavior_d9_freeze_sort_on_hover_per_tab_independent_state_and_cross_day_timestamps() {
    let book = seed_wallets_book(4, 4, false);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 4, 24, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Positions,
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let order_before = hl_widget(&env.harness, &env.harness.primary_pane)
        .table()
        .current_projected_keys();
    assert!(order_before.len() >= 3);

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
        .expect("visible perp row 0");
    let r0 = node_effective_screen_rect(env.harness.window(), row0.id).expect("row0 rect");
    env.harness
        .hover(r0.origin.x.0 + 40.0, r0.origin.y.0 + r0.size.height.0 * 0.5);
    env.harness.pump_until_idle(20);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane).is_table_hover_frozen(),
        "hovering positions row must freeze table sort"
    );

    let spike_sol: std::sync::Arc<[market_model::hyperliquid::HyperliquidAssetContext]> =
        std::sync::Arc::from([market_model::hyperliquid::HyperliquidAssetContext {
            listing: perp_listing("SOL"),
            mark_price: Some(dec(2_500.0)),
            mid_price: Some(dec(2_500.0)),
        }]);
    env.coord.inject_fast_contexts(spike_sol);
    env.harness.pump_frames(4, 16.6);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .current_projected_keys(),
        order_before,
        "row order must remain frozen while pointer hovers table even when SOL notional overtakes BTC"
    );

    env.harness.hover(4.0, 4.0);
    env.harness.pump_until_idle(30);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane).is_table_hover_frozen(),
        "leaving table must unfreeze sort"
    );
    let order_after_leave = hl_widget(&env.harness, &env.harness.primary_pane)
        .table()
        .current_projected_keys();
    assert_ne!(
        order_after_leave, order_before,
        "deferred sort must commit immediately upon pointer leave"
    );

    let pos_search = find_node_by_a11y(
        env.harness.window(),
        accesskit::Role::TextInput,
        "Filter coin",
    )
    .expect("positions coin search");
    env.harness.click(
        pos_search.x + pos_search.width * 0.5,
        pos_search.y + pos_search.height * 0.5,
    );
    env.harness.type_text("ETH");
    env.harness.pump_until_idle(25);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len(),
        1
    );

    env.harness
        .click_a11y(accesskit::Role::Tab, "Orders & TWAP");
    env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len()
            >= 2,
        "Orders tab must have independent search filter from Positions tab"
    );

    env.harness
        .click_a11y(accesskit::Role::Tab, "Activity & Flows");
    env.harness.pump_until_idle(30);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Fills");
    env.harness.pump_until_idle(30);
    let fill_texts = visible_texts_under(env.harness.window(), table_host);
    let has_cross_day_ts = fill_texts.iter().any(|t| {
        t.len() == 11
            && t.as_bytes()[2] == b'-'
            && t.as_bytes()[5] == b' '
            && t.as_bytes()[8] == b':'
    });
    assert!(
        has_cross_day_ts,
        "Activity Fills must render cross-day MM-DD HH:MM timestamps, saw: {:?}",
        &fill_texts[..fill_texts.len().min(16)]
    );
}

#[test]
fn behavior_d10_all_5_alerts_3_audio_cues_420x340_reachable_partial_fault_isolation_and_disconnected_empty_state()
 {
    let book = seed_wallets_book(4, 4, false);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 4, 16, BASE_NOW_MS);
    let cfg = HyperliquidWalletConfig {
        alerts: AlertConfig {
            enabled: true,
            toast_enabled: true,
            sound_enabled: true,
            large_fill: true,
            position_flip: true,
            liquidation: true,
            liq_distance_warning: true,
            liq_distance_threshold_pct: 12,
            twap_lifecycle: true,
            large_transfer: true,
            min_notional_usd: 1_000,
        },
        ..HyperliquidWalletConfig::default()
    };
    let mut env = mount_wallet_env(
        cfg,
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        let st = env.hub.inner.state.read();
        !st.hl_user_fills_producers.is_empty()
            && !st.hl_user_ledger_producers.is_empty()
            && !st.hl_user_twap_history_producers.is_empty()
    });
    env.harness.spy.clear_toasts();
    env.audio.clear_recorded_cues();

    {
        let st = env.hub.inner.state.read();
        for p in &st.hl_user_fills_producers {
            let _ = p.try_push(HyperliquidWalletUpdate::UserFills {
                is_snapshot: false,
                fills: vec![HyperliquidUserFill {
                    address: addr(1),
                    listing: perp_listing("BTC"),
                    tid: 901_001,
                    oid: 901_001,
                    hash: Some(tx_hash(901_001)),
                    timestamp: ts(BASE_NOW_MS + 1_000),
                    side: TradeSide::Buy,
                    quantity: dec(1.0),
                    price: dec(95_000.0),
                    start_position: dec(0.0),
                    closed_pnl: dec(0.0),
                    fee: dec(20.0),
                    fee_token: SmolStr::new_static("USDC"),
                    builder_fee: None,
                    twap_id: None,
                    crossed: true,
                    liquidation: None,
                    direction: Some(HyperliquidFillDirection::OpenLong),
                }],
            });
        }
    }
    env.harness.pump_until(Duration::from_secs(2), |h| {
        h.spy.toasts().iter().any(|t| t.title.contains("Open Long"))
    });

    std::thread::sleep(Duration::from_millis(820));
    {
        let st = env.hub.inner.state.read();
        for p in &st.hl_user_fills_producers {
            let _ = p.try_push(HyperliquidWalletUpdate::UserFills {
                is_snapshot: false,
                fills: vec![make_liq_fill(addr(1), BASE_NOW_MS + 2_000, 901_002)],
            });
        }
    }
    env.harness.pump_until(Duration::from_secs(2), |h| {
        h.spy
            .toasts()
            .iter()
            .any(|t| t.title.contains("Liquidated"))
    });

    std::thread::sleep(Duration::from_millis(820));
    {
        let st = env.hub.inner.state.read();
        for p in &st.hl_user_twap_history_producers {
            let _ = p.try_push(HyperliquidWalletUpdate::UserTwapHistory {
                is_snapshot: false,
                history: vec![make_twap_history_entry(
                    addr(1),
                    BASE_NOW_MS + 3_000,
                    HyperliquidTwapStatusKind::Activated,
                )],
            });
        }
    }
    env.harness.pump_until(Duration::from_secs(2), |h| {
        h.spy.toasts().iter().any(|t| t.title.contains("TWAP"))
    });

    std::thread::sleep(Duration::from_millis(820));
    {
        let st = env.hub.inner.state.read();
        for p in &st.hl_user_ledger_producers {
            let _ = p.try_push(HyperliquidWalletUpdate::UserLedger {
                is_snapshot: false,
                events: vec![HyperliquidLedgerEvent {
                    address: addr(1),
                    hash: Some(tx_hash(901_004)),
                    kind: SmolStr::new_static("deposit"),
                    asset: Some(SmolStr::new_static("USDC")),
                    amount: Some(dec(75_000.0)),
                    value: Some(dec(75_000.0)),
                    transfer_direction: Some(HyperliquidTransferDirection::Incoming),
                    timestamp: ts(BASE_NOW_MS + 4_000),
                    detail: None,
                }],
            });
        }
    }
    env.harness.pump_until(Duration::from_secs(2), |h| {
        h.spy.toasts().iter().any(|t| t.title.contains("deposit"))
    });

    std::thread::sleep(Duration::from_millis(820));
    let liq_risk_ctx: std::sync::Arc<[market_model::hyperliquid::HyperliquidAssetContext]> =
        std::sync::Arc::from([market_model::hyperliquid::HyperliquidAssetContext {
            listing: perp_listing("SOL"),
            mark_price: Some(dec(128.0)),
            mid_price: Some(dec(128.0)),
        }]);
    env.coord.inject_fast_contexts(liq_risk_ctx);
    env.harness.pump_until(Duration::from_secs(2), |h| {
        h.spy
            .toasts()
            .iter()
            .any(|t| t.title.contains("Liquidation risk"))
    });

    let cues = env.audio.recorded_cues();
    assert!(
        cues.iter()
            .any(|c| c.as_str() == CUE_WALLET_LARGE_FILL.as_str()),
        "missing large_fill audio cue in {cues:?}"
    );
    assert!(
        cues.iter()
            .any(|c| c.as_str() == CUE_WALLET_LIQUIDATION.as_str()),
        "missing liquidation audio cue in {cues:?}"
    );
    assert!(
        cues.iter()
            .any(|c| c.as_str() == CUE_WALLET_LARGE_TRANSFER.as_str()),
        "missing large_transfer audio cue in {cues:?}"
    );

    env.harness.resize(420.0, 340.0);
    env.harness.pump_until_idle(30);
    let ovf_btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .overflow_btn()
        .root();
    click_effective_node(&mut env.harness, ovf_btn);
    env.harness.pump_until_idle(25);
    env.harness
        .click_a11y(accesskit::Role::Button, "Live alerts");
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_alerts_open()
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.resize(1280.0, 800.0);
    env.harness.pump_until_idle(30);

    env.hub
        .inner
        .state
        .write()
        .hl_vault_equities
        .insert(addr(1), Err(MarketError::Timeout));
    let c2 = env.coord.clone();
    env.harness
        .runtime
        .block_on(async move { c2.fetch_wallet_tier2(addr(1)).await });
    env.harness.pump_until_idle(30);
    env.harness
        .click_a11y(accesskit::Role::Tab, "Positions & Assets");
    env.harness.pump_until_idle(25);
    assert_contains_text(env.harness.window(), "BTC");
    assert_contains_text(env.harness.window(), "Retry");

    env.hub
        .inner
        .state
        .write()
        .hl_vault_equities
        .insert(addr(1), Ok(Vec::new()));
    env.harness.click_a11y(accesskit::Role::Button, "Retry");
    env.harness.pump_until(Duration::from_secs(2), |h| {
        hl_widget(h, &h.primary_pane)
            .engine()
            .state(addr(1))
            .is_some_and(|s| !s.faults.has_failures())
    });

    let empty_book = std::sync::Arc::new(HyperliquidAddressBookStore::in_memory_empty());
    let disc_hub = CountingMarketHub::new(false);
    let mut disc_env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        empty_book,
        disc_hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    disc_env.harness.pump_until_idle(30);
    assert_contains_text(disc_env.harness.window(), "No monitored wallets yet");
    disc_env
        .harness
        .click_a11y(accesskit::Role::Button, "Add / Import wallets");
    disc_env.harness.pump_until_idle(60);
    assert!(
        hl_widget(&disc_env.harness, &disc_env.harness.primary_pane)
            .modals()
            .is_manage_open(),
        "0-wallet guided EmptyState CTA must open Manage Modal even while disconnected"
    );
    let batch_node = hl_widget(&disc_env.harness, &disc_env.harness.primary_pane)
        .modals()
        .manage_batch_input_node()
        .expect("batch input node");
    disc_env.harness.click_node(batch_node);
    disc_env
        .harness
        .type_text(&format!("{}, Offline Whale", addr(7).to_hex()));
    disc_env
        .harness
        .click_a11y(accesskit::Role::Button, "Import wallets");
    disc_env.harness.pump_until_idle(60);
    assert_eq!(disc_env.book.load().document.wallets.len(), 1);
    assert_eq!(
        disc_env.hub.venue_state(VenueId::Hyperliquid),
        VenueLoadState::Unloaded
    );
}

#[test]
fn behavior_d11_privacy_csv_spot_dust_manage_modal_confirm_dialog_i18n_and_color_decoupling() {
    let book = seed_wallets_book(10, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 20, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            active_tab: DomainTab::Positions,
            positions_subtab: PositionsSubTab::Spot,
            dust_filter: DustFilter::Off,
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len(),
        6
    );
    env.harness.click_text("Show all");
    env.harness.pump_until_idle(20);
    env.harness.click_text("Hide under $1");
    env.harness.pump_until_idle(25);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len(),
        5
    );
    env.harness.click_text("Hide under $1");
    env.harness.pump_until_idle(20);
    env.harness.click_text("Hide under $10");
    env.harness.pump_until_idle(25);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len(),
        4
    );
    env.harness.click_text("Hide under $10");
    env.harness.pump_until_idle(20);
    env.harness.click_text("Hide under $100");
    env.harness.pump_until_idle(25);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len(),
        3
    );

    let privacy_btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .privacy_btn()
        .root();
    click_effective_node(&mut env.harness, privacy_btn);
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .privacy_mode
    );
    let kpi_strip = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .kpi_strip();
    let kpi_texts = visible_texts_under(env.harness.window(), kpi_strip);
    assert!(
        kpi_texts.iter().any(|t| t == PRIVACY_MASK),
        "privacy mode must mask USD values to ••••"
    );
    assert!(
        kpi_texts.iter().any(|t| t.ends_with('%')),
        "privacy mode must keep % risk ratios readable"
    );
    click_effective_node(&mut env.harness, privacy_btn);
    env.harness.pump_until_idle(25);

    env.harness.spy.clear_clipboard();
    env.harness.click_a11y(accesskit::Role::Button, "Copy CSV");
    env.harness.pump_until_idle(25);
    let csv = env
        .harness
        .spy
        .clipboard()
        .last()
        .expect("CSV in clipboard")
        .clone();
    assert!(csv.contains("\r\n"), "CSV must use RFC-4180 CRLF");
    assert!(csv.contains("Asset") && csv.contains("USDC"));

    env.harness
        .click_a11y(accesskit::Role::Button, "Add / Manage");
    env.harness.pump_until_idle(60);
    let manage_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .manage_modal_root()
        .expect("manage modal");
    let before_del_count = env.book.load().document.wallets.len();
    let del_btn = descendants_of(env.harness.window(), manage_root)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Delete")
        })
        .expect("wallet delete button in Manage Modal");
    click_effective_node(&mut env.harness, del_btn.id);
    env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_confirm_open(),
        "deleting a wallet must open ConfirmDialog"
    );
    let top_popup = env
        .harness
        .window()
        .top_popup_root()
        .expect("confirm dialog root");
    let dialog_r = env.harness.rect_of(top_popup);
    assert!(
        (dialog_r.size.width.0 - 400.0).abs() <= 4.0,
        "ConfirmDialog must be 400px wide, got {:.1}",
        dialog_r.size.width.0
    );
    env.harness.click_a11y(accesskit::Role::Button, "Cancel");
    env.harness.pump_until_idle(25);
    assert_eq!(env.book.load().document.wallets.len(), before_del_count);

    click_effective_node(&mut env.harness, del_btn.id);
    env.harness.pump_until_idle(25);
    let confirm_popup = env
        .harness
        .window()
        .top_popup_root()
        .expect("confirm popup");
    let confirm_del_btn = descendants_of(env.harness.window(), confirm_popup)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Delete")
        })
        .expect("confirm Delete button");
    click_effective_node(&mut env.harness, confirm_del_btn.id);
    env.harness.pump_until_idle(30);
    assert_eq!(env.book.load().document.wallets.len(), before_del_count - 1);

    env.harness.click_a11y(accesskit::Role::Tab, "Bundles");
    env.harness.pump_until_idle(25);
    env.harness
        .click_a11y(accesskit::Role::Button, "New bundle");
    env.harness.pump_until_idle(25);
    let b_name_in = find_node_by_a11y(
        env.harness.window(),
        accesskit::Role::TextInput,
        "Bundle name",
    )
    .expect("bundle name input");
    env.harness.click(
        b_name_in.x + b_name_in.width * 0.5,
        b_name_in.y + b_name_in.height * 0.5,
    );
    env.harness.type_text("Alpha Trio");
    env.harness.click_a11y(accesskit::Role::Button, "Save");
    env.harness.pump_until_idle(30);
    assert!(
        env.book
            .load()
            .document
            .bundles
            .iter()
            .any(|b| b.name == "Alpha Trio"),
        "Manage Modal Bundles editor must create new bundle"
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(30);

    env.harness.set_language(Locale::ZhCn);
    env.harness.pump_until_idle(30);
    env.harness.assert_rendered_text_integrity();
    for t in env.harness.visible_texts() {
        assert!(
            !t.contains("%{"),
            "ZH-CN locale must have zero unresolved interpolation tokens: {t:?}"
        );
    }
    env.harness.set_language(Locale::En);
    env.harness.pump_until_idle(30);

    let intl_palette = env
        .harness
        .host
        .current_theme(env.harness.headless.reactive())
        .palette;
    env.harness.set_market_scheme(MarketColorScheme::Asia);
    env.harness.pump_until_idle(30);
    let asia_palette = env
        .harness
        .host
        .current_theme(env.harness.headless.reactive())
        .palette;
    assert!(!color_rgb_eq(
        intl_palette.market_up,
        asia_palette.market_up
    ));
    assert!(!color_rgb_eq(
        intl_palette.market_down,
        asia_palette.market_down
    ));
    assert!(color_rgb_eq(intl_palette.success, asia_palette.success));
    assert!(color_rgb_eq(intl_palette.info, asia_palette.info));
    assert!(color_rgb_eq(intl_palette.warning, asia_palette.warning));
    assert!(color_rgb_eq(intl_palette.danger, asia_palette.danger));
    env.harness
        .set_market_scheme(MarketColorScheme::International);
    env.harness.pump_until_idle(25);
}
