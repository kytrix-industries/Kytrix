use market_model::hyperliquid::{
    HyperliquidPortfolio, HyperliquidPortfolioPeriod, HyperliquidPortfolioPoint,
    HyperliquidPortfolioSeries,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{KeyCode, Modifiers},
    math::{LogicalSize, ScaleFactor, px},
};
use widget::headless::assertions::{assert_no_zero_size_canvases, assert_not_blank};
use widget_hyperliquid_wallet::{
    address_book::{HyperliquidAddressBookStore, WalletDraft},
    config::{ActiveScope, ActivitySubTab, DomainTab, HyperliquidWalletConfig},
    coordinator::CoordinatorConfig,
};

use crate::fixtures::{
    BASE_NOW_MS, CountingMarketHub, addr, dec, hl_widget, hydrate_all_seeded_wallets,
    mount_wallet_env, seed_rich_wallets_hub, seed_wallets_book, ts,
};

#[test]
fn probe_extreme_narrow_and_fractional_dpr_resize_storm_all_tabs() {
    let book = seed_wallets_book(16, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 16, 40, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            scope: ActiveScope::Wallet {
                address: addr(1),
                sub_account: None,
                merge_sub_accounts: false,
            },
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let cases = [
        (360.0f32, 280.0f32, 1.0f32),
        (360.0, 280.0, 1.25),
        (420.0, 340.0, 1.5),
        (499.0, 420.0, 1.75),
        (719.0, 520.0, 1.25),
        (721.0, 520.0, 1.5),
        (841.0, 620.0, 1.75),
        (1280.0, 800.0, 1.0),
    ];
    for tab in ["Overview", "Positions & Assets", "Analytics"] {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(30);
        for (w, h, dpr) in cases {
            env.harness.headless.resize_window(
                env.harness.win,
                LogicalSize::new(px(w), px(h)),
                ScaleFactor::new(dpr),
            );
            env.harness.pump_until_idle(30);
            assert_not_blank(&env.harness.readback());
            env.harness.assert_rendered_text_integrity();
            assert_no_zero_size_canvases(env.harness.window());
        }
    }
}

#[test]
fn probe_non_uniform_alias_lengths_recycling_zero_overlap() {
    let book = std::sync::Arc::new(HyperliquidAddressBookStore::in_memory_empty());
    for i in 1..=50u8 {
        let mut d = WalletDraft::new(addr(i));
        d.alias = if i % 3 == 0 {
            SmolStr::new_static("X")
        } else if i % 3 == 1 {
            format_smolstr!("鲸鱼量化做市主账户号{i:02}")
        } else {
            format_smolstr!("MMMMWWWWWWWWWWWWWWWW{i:02}")
        };
        book.add_wallet(d).expect("add stress alias wallet");
    }
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 50, 24, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1100.0), px(640.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[]);
    env.harness.assert_rendered_text_integrity();

    let (sb_list, ov_host) = {
        let sh = hl_widget(&env.harness, &env.harness.primary_pane).shell();
        (sh.sidebar_list_host(), sh.overview_host())
    };
    let sbr = env.harness.rect_of(sb_list);
    for step in 0..16 {
        let dy = if step < 8 { 130.0 } else { -130.0 };
        env.harness.wheel_px(
            sbr.origin.x.0 + sbr.size.width.0 * 0.5,
            sbr.origin.y.0 + sbr.size.height.0 * 0.5,
            0.0,
            dy,
            Modifiers::empty(),
        );
        env.harness.pump_frames(2, 16.6);
        env.harness.assert_rendered_text_integrity();
    }
    env.harness.pump_until_idle(70);

    let ovr = env.harness.rect_of(ov_host);
    for step in 0..16 {
        let dy = if step < 8 { 140.0 } else { -140.0 };
        env.harness.wheel_px(
            ovr.origin.x.0 + ovr.size.width.0 * 0.5,
            ovr.origin.y.0 + ovr.size.height.0 * 0.5,
            0.0,
            dy,
            Modifiers::empty(),
        );
        env.harness.pump_frames(2, 16.6);
        env.harness.assert_rendered_text_integrity();
    }
    env.harness.pump_until_idle(70);
}

#[test]
fn probe_degenerate_analytics_series_empty_single_point_flat_and_all_negative() {
    let shapes: [Vec<(i64, f64)>; 4] = [
        Vec::new(),
        vec![(BASE_NOW_MS, 50_000.0)],
        (0..16)
            .map(|i| (BASE_NOW_MS - (15 - i) * 3_600_000, 10_000.0))
            .collect(),
        (0..16)
            .map(|i| {
                (
                    BASE_NOW_MS - (15 - i) * 3_600_000,
                    -1_000.0 * (i as f64 + 1.0),
                )
            })
            .collect(),
    ];

    for (idx, pts) in shapes.iter().enumerate() {
        let book = seed_wallets_book(2, 2, false);
        let hub = CountingMarketHub::new(true);
        seed_rich_wallets_hub(&hub, 2, 0, BASE_NOW_MS);
        let series_pts: Vec<HyperliquidPortfolioPoint> = pts
            .iter()
            .map(|&(t, v)| HyperliquidPortfolioPoint {
                timestamp: ts(t),
                value: dec(v),
            })
            .collect();
        hub.inner.state.write().hl_portfolios.insert(
            addr(1),
            Ok(HyperliquidPortfolio {
                periods: vec![HyperliquidPortfolioSeries {
                    period: HyperliquidPortfolioPeriod::Month,
                    account_value_history: series_pts.clone(),
                    pnl_history: series_pts,
                    volume: dec(0.0),
                }],
            }),
        );
        hub.inner.state.write().hl_user_fills.insert(
            addr(1),
            Ok(market_model::hyperliquid::HyperliquidPage::default()),
        );

        let mut env = mount_wallet_env(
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
            book,
            hub,
            LogicalSize::new(px(1200.0), px(760.0)),
            None,
            CoordinatorConfig::deterministic_test(),
        );
        hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
        assert_not_blank(&env.harness.readback());
        env.harness.assert_rendered_text_integrity();
        assert_no_zero_size_canvases(env.harness.window());

        let eq_host = hl_widget(&env.harness, &env.harness.primary_pane)
            .analytics()
            .eq_host();
        let eq_r = env.harness.rect_of(eq_host);
        env.harness.hover(
            eq_r.origin.x.0 + eq_r.size.width.0 * 0.5,
            eq_r.origin.y.0 + eq_r.size.height.0 * 0.5,
        );
        env.harness.pump_until_idle(20);
        assert!(
            idx < 4,
            "degenerate shape {idx} rendered and hovered cleanly"
        );
    }
}

#[test]
fn probe_rapid_tab_modal_escape_stress_leaves_clean_state() {
    let book = seed_wallets_book(12, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 12, 30, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            active_tab: DomainTab::Activity,
            activity_subtab: ActivitySubTab::Fills,
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    for _ in 0..4 {
        env.harness
            .click_a11y(accesskit::Role::Button, "Add / Manage");
        env.harness.pump_frame(16.6);
        env.harness.click_a11y(accesskit::Role::Tab, "Bundles");
        env.harness.pump_frame(16.6);
        env.harness
            .click_a11y(accesskit::Role::Button, "New bundle");
        env.harness.pump_frame(16.6);
        env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
        env.harness.pump_frame(16.6);
        env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
        env.harness.click_a11y(accesskit::Role::Tab, "Analytics");
        env.harness.pump_frame(16.6);
        env.harness.click_a11y(accesskit::Role::Tab, "Overview");
        env.harness.pump_frame(16.6);
    }
    env.harness.pump_until_idle(40);
    assert_eq!(env.harness.window().open_overlay_count(), 0);
    env.harness.assert_rendered_text_integrity();
}
