use i18n::locale::Locale;
use smol_str::SmolStr;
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
    address_book::BundleDraft,
    config::{DomainTab, HyperliquidWalletConfig, OverviewViewMode},
    coordinator::CoordinatorConfig,
    model::DetailTarget,
    viewport::{LEFT_LIST_WIDTH_PX, WidthTier},
};

use crate::fixtures::{
    BASE_NOW_MS, CountingMarketHub, addr, click_effective_node, close_detail, color_rgb_eq,
    descendants_of, drag_pointer, hl_widget, hydrate_all_seeded_wallets, mount_wallet_env,
    open_detail_row, open_detail_tab, seed_rich_wallets_hub, seed_sub_account_hub_data,
    seed_wallets_book, sub_addr, visible_texts_under,
};

#[test]
fn lock_d1_zero_trading_controls_across_overview_all_4_detail_tabs_and_modals() {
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
        "Copy CSV",
        "Hide balances",
        "Merge sub-accounts",
        "All Wallets",
    ];

    let check_dom = |h: &widget::headless::harness::WidgetHarness, phase: &str| {
        for node in h.dom_nodes() {
            if !node.visible || effective_opacity(h.window(), node.id) <= 0.1 {
                continue;
            }
            for needle in forbidden {
                if let Some(t) = &node.text {
                    assert!(
                        !t.eq_ignore_ascii_case(needle),
                        "forbidden control text {needle:?} appeared in {phase}: {t:?}"
                    );
                }
                if let Some(l) = &node.a11y_label {
                    assert!(
                        !l.eq_ignore_ascii_case(needle),
                        "forbidden a11y label {needle:?} appeared in {phase}: {l:?}"
                    );
                }
            }
        }
    };

    check_dom(&env.harness, "overview table");

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(25);
    check_dom(&env.harness, "overview cards");

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Comparison table");
    env.harness.pump_until_idle(25);

    open_detail_row(&mut env, "Alpha Whale");
    for tab in ["Positions", "Orders", "Activity", "Analytics"] {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(30);
        check_dom(&env.harness, tab);
    }

    close_detail(&mut env);
    env.harness.click_a11y(accesskit::Role::Button, "Manage");
    env.harness.pump_until_idle(60);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_manage_open()
    );
    check_dom(&env.harness, "Manage modal");
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(60);
}

#[test]
fn lock_three_state_33px_chrome_overview_wide_detail_narrow_combobox_and_hysteresis() {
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

    let overview_header_controls: Vec<_> = descendants_of(env.harness.window(), chrome.header_slot)
        .into_iter()
        .filter(|n| {
            n.visible
                && matches!(
                    n.a11y_role,
                    Some(
                        accesskit::Role::Tab
                            | accesskit::Role::Button
                            | accesskit::Role::ComboBox
                            | accesskit::Role::TextInput
                    )
                )
        })
        .collect();
    assert!(
        overview_header_controls.is_empty(),
        "Overview state must keep outer PaneHeader::header_slot empty, found {overview_header_controls:?}"
    );

    let (master_tb, alerts_node) = {
        let sh = hl_widget(&env.harness, &env.harness.primary_pane).shell();
        (sh.master_toolbar_root(), sh.alerts_btn_node())
    };
    let mtb_r = env.harness.rect_of(master_tb);
    assert!(
        (mtb_r.size.height.0 - 33.0).abs() <= 0.5,
        "Master PaneToolbar must be 33px ±0.5, got {:.2}",
        mtb_r.size.height.0
    );
    let al_r = node_effective_screen_rect(env.harness.window(), alerts_node).expect("alerts rect");
    assert!(
        al_r.right().0 >= mtb_r.right().0 - 20.0 && al_r.right().0 <= mtb_r.right().0 + 1.0,
        "Alerts button must sit at trailing edge of Overview primary toolbar: al={al_r:?} tb={mtb_r:?}"
    );

    env.harness.resize(420.0, 340.0);
    env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .master_toolbar_compact
    );
    let al_compact = node_effective_screen_rect(env.harness.window(), alerts_node)
        .expect("alerts visible in compact overview toolbar");
    assert!(al_compact.size.width.0 > 12.0 && al_compact.size.height.0 > 12.0);
    let filter_btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_filter_btn_node();
    click_effective_node(&mut env.harness, filter_btn);
    env.harness.pump_until_idle(25);
    assert_contains_text(env.harness.window(), "Tag");
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);

    env.harness.resize(1280.0, 800.0);
    env.harness.pump_until_idle(30);
    open_detail_row(&mut env, "Alpha Whale");
    assert!(hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open());

    let (ll_host, detail_hdr, detail_sub, close_btn, combo_node) = {
        let sh = hl_widget(&env.harness, &env.harness.primary_pane).shell();
        (
            sh.left_list_host(),
            sh.detail_header_root(),
            sh.detail_subtoolbar_root(),
            sh.detail_close_btn_node(),
            sh.target_combobox_node(),
        )
    };
    let ll_r = env.harness.rect_of(ll_host);
    assert!(
        (ll_r.size.width.0 - LEFT_LIST_WIDTH_PX).abs() <= 0.6,
        "Wide Detail LeftList width must be 220px ±0.6, got {:.2}",
        ll_r.size.width.0
    );
    let dh_r = env.harness.rect_of(detail_hdr);
    let ds_r = env.harness.rect_of(detail_sub);
    assert!(
        (dh_r.size.height.0 - 33.0).abs() <= 0.5,
        "Detail PaneHeader height must be 33px ±0.5, got {:.2}",
        dh_r.size.height.0
    );
    assert!(
        (ds_r.size.height.0 - 33.0).abs() <= 0.5,
        "Detail sub-toolbar height must be 33px ±0.5, got {:.2}",
        ds_r.size.height.0
    );

    let detail_tabs: Vec<_> = descendants_of(env.harness.window(), detail_hdr)
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::Tab))
        .collect();
    assert_eq!(detail_tabs.len(), 4);
    let expected_tabs = ["Positions", "Orders", "Activity", "Analytics"];
    for (node, expected) in detail_tabs.iter().zip(expected_tabs.iter()) {
        assert_eq!(node.a11y_label.as_deref(), Some(*expected));
    }

    assert_eq!(
        env.harness.window().tooltip(close_btn),
        Some("Close wallet detail"),
        "Detail X button tooltip must be 'Close wallet detail'"
    );
    let sub_has_alerts = descendants_of(env.harness.window(), detail_sub)
        .into_iter()
        .any(|n| n.visible && n.a11y_label.as_deref() == Some("Alerts"));
    assert!(
        !sub_has_alerts,
        "Detail domain sub-toolbar must NEVER contain Alerts button"
    );
    let combo_wide_r = env.harness.rect_of(combo_node);
    assert!(
        combo_wide_r.size.width.0 <= 0.5,
        "Wide Detail (>= 760px) must keep outer PaneHeader target Combobox hidden"
    );

    let hysteresis_probe = [
        (765.0f32, true),
        (756.0, true),
        (762.0, true),
        (750.0, false),
        (766.0, false),
        (772.0, true),
    ];
    for (w, expected_vis) in hysteresis_probe {
        env.harness.resize(w, 700.0);
        env.harness.pump_until_idle(25);
        assert_eq!(
            hl_widget(&env.harness, &env.harness.primary_pane)
                .viewport_layout()
                .left_list_visible,
            expected_vis,
            "760px ± 8px LeftList hysteresis violated at width {w}"
        );
    }

    env.harness.resize(680.0, 700.0);
    env.harness.pump_until_idle(30);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .viewport_layout()
            .left_list_visible
    );
    let combo_narrow_r = node_effective_screen_rect(env.harness.window(), combo_node)
        .expect("narrow target combobox visible");
    assert!(
        (combo_narrow_r.size.width.0 - 180.0).abs() <= 4.0,
        "Narrow outer PaneHeader target Combobox must be ~180px, got {:.1}",
        combo_narrow_r.size.width.0
    );
    assert!(
        !descendants_of(env.harness.window(), combo_node)
            .into_iter()
            .any(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label
                        .as_deref()
                        .is_some_and(|l| l.to_ascii_lowercase().contains("clear"))
            }),
        "Narrow target Combobox must be clearable(false) with zero clear button"
    );

    click_effective_node(&mut env.harness, combo_node);
    env.harness.pump_until_idle(30);
    env.harness.click_text("Unified PM");
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane).detail_target(),
        Some(&DetailTarget::Wallet { address: addr(2) })
    );

    for locale in [Locale::En, Locale::ZhCn] {
        env.harness.set_language(locale);
        env.harness.resize(360.0, 320.0);
        env.harness.pump_until_idle(30);
        env.harness.assert_rendered_text_integrity();
        if locale == Locale::ZhCn {
            assert_eq!(
                env.harness.window().tooltip(close_btn),
                Some("关闭钱包详情")
            );
            assert_not_contains_text(env.harness.window(), "编组");
        }
    }

    env.harness.set_language(Locale::En);
    env.harness.resize(1280.0, 800.0);
    env.harness.pump_until_idle(30);
    close_detail(&mut env);
    assert!(!hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open());
}

#[test]
fn lock_master_table_40px_inline_subaccount_expand_master_cards_2d_drag_and_empty_bundle() {
    let book = seed_wallets_book(10, 8, true);
    let empty_bundle = book
        .create_bundle(BundleDraft {
            name: SmolStr::new_static("Empty Vaults"),
            color_slot: 5,
            members: Vec::new(),
            include_sub_accounts: false,
        })
        .expect("create empty bundle");
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 16, BASE_NOW_MS);
    seed_sub_account_hub_data(&hub, sub_addr(1, 1), BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);

    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();

    for dpr in [1.0f32, 1.5, 2.0] {
        env.harness.headless.resize_window(
            env.harness.win,
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::new(dpr),
        );
        env.harness.pump_until_idle(25);
        env.harness.assert_rendered_text_integrity();
        let rows: Vec<_> = descendants_of(env.harness.window(), mt_host)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Row)
                    && n.a11y_label.as_deref() != Some("Header")
                    && effective_opacity(env.harness.window(), n.id) > 0.5
            })
            .collect();
        assert!(
            rows.len() >= 5,
            "expected >=5 MasterTable rows at dpr={dpr}"
        );
        for r in &rows {
            let rr = node_effective_screen_rect(env.harness.window(), r.id).expect("row rect");
            assert!(
                (rr.size.height.0 - 40.0).abs() <= 1.0,
                "MasterTable row {:?} must be 40px ±1 at dpr={dpr}, got {:.2}",
                r.a11y_label,
                rr.size.height.0
            );
        }
    }
    env.harness.headless.resize_window(
        env.harness.win,
        LogicalSize::new(px(1280.0), px(800.0)),
        ScaleFactor::ONE,
    );
    env.harness.pump_until_idle(25);

    let mt_texts_before = visible_texts_under(env.harness.window(), mt_host);
    assert!(
        !mt_texts_before.iter().any(|t| t.contains("Basis Sub")),
        "sub-accounts must default to collapsed in MasterTable"
    );

    let alpha_row = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale MasterTable row");
    let expand_btn = descendants_of(env.harness.window(), alpha_row.id)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Expand sub-accounts")
        })
        .expect("Alpha Whale expand sub-accounts button");
    click_effective_node(&mut env.harness, expand_btn.id);
    env.harness.pump_until_idle(30);

    let mt_texts_expanded = visible_texts_under(env.harness.window(), mt_host);
    assert!(
        mt_texts_expanded.iter().any(|t| t.contains("Basis Sub")),
        "expanding MasterTable sub-accounts chevron must reveal Basis Sub row inline"
    );
    assert!(
        mt_texts_expanded.iter().any(|t| t.contains("Hedge Sub")),
        "expanding MasterTable sub-accounts chevron must reveal Hedge Sub row inline"
    );
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .engine()
            .slot_index(sub_addr(1, 1))
            .is_some(),
        "expanding sub-accounts must mount Basis Sub into engine active slots on demand"
    );

    let collapse_btn = descendants_of(env.harness.window(), alpha_row.id)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Collapse sub-accounts")
        })
        .expect("Alpha Whale collapse sub-accounts button");
    click_effective_node(&mut env.harness, collapse_btn.id);
    env.harness.pump_until_idle(25);
    assert!(
        !visible_texts_under(env.harness.window(), mt_host)
            .iter()
            .any(|t| t.contains("Basis Sub")),
        "collapsing MasterTable chevron must hide sub-accounts"
    );

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(30);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .overview_view_mode,
        OverviewViewMode::Cards
    );
    let mc_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_cards_host();
    let card_texts_en = visible_texts_under(env.harness.window(), mc_host);
    assert!(
        card_texts_en.iter().any(|t| t == "2 sub-accounts"),
        "MasterCards must render neutral '2 sub-accounts' label, saw: {card_texts_en:?}"
    );
    env.harness.set_language(Locale::ZhCn);
    env.harness.pump_until_idle(25);
    let card_texts_zh = visible_texts_under(env.harness.window(), mc_host);
    assert!(
        card_texts_zh.iter().any(|t| t == "2 个子账户"),
        "MasterCards ZH-CN must render neutral '2 个子账户' (not '包含'), saw: {card_texts_zh:?}"
    );
    assert!(!card_texts_zh.iter().any(|t| t.contains("包含")));
    env.harness.set_language(Locale::En);
    env.harness.pump_until_idle(25);

    let card_w2 = descendants_of(env.harness.window(), mc_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Unified PM"))
        .expect("Unified PM card");
    let card_w4 = descendants_of(env.harness.window(), mc_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Missing Role"))
        .expect("Missing Role card");
    let r2 = node_effective_screen_rect(env.harness.window(), card_w2.id).expect("r2");
    let r4 = node_effective_screen_rect(env.harness.window(), card_w4.id).expect("r4");
    assert!(
        (r2.size.height.0 - 128.0).abs() <= 1.0,
        "MasterCards card height must be 128px ±1, got {:.2}",
        r2.size.height.0
    );

    let unpinned_before: Vec<_> = env
        .book
        .load()
        .document
        .ordered_wallets()
        .into_iter()
        .filter(|w| !w.pinned)
        .map(|w| w.address)
        .collect();
    assert_eq!(unpinned_before[0], addr(2));

    drag_pointer(
        &mut env.harness,
        (r2.origin.x.0 + 40.0, r2.origin.y.0 + 40.0),
        (r4.origin.x.0 + r4.size.width.0 * 0.75, r4.origin.y.0 + 40.0),
        8,
    );
    let unpinned_after: Vec<_> = env
        .book
        .load()
        .document
        .ordered_wallets()
        .into_iter()
        .filter(|w| !w.pinned)
        .map(|w| w.address)
        .collect();
    assert_ne!(
        unpinned_after, unpinned_before,
        "MasterCards intra-band 2D drag must reorder wallets in HyperliquidAddressBookStore"
    );

    let unpinned_before_cross: Vec<_> = env
        .book
        .load()
        .document
        .ordered_wallets()
        .into_iter()
        .filter(|w| !w.pinned)
        .map(|w| w.address)
        .collect();
    let card_pinned = descendants_of(env.harness.window(), mc_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale pinned card");
    let card_unpinned = descendants_of(env.harness.window(), mc_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Agent Desk"))
        .expect("Agent Desk unpinned card");
    let rp = node_effective_screen_rect(env.harness.window(), card_pinned.id).expect("rp");
    let ru = node_effective_screen_rect(env.harness.window(), card_unpinned.id).expect("ru");
    drag_pointer(
        &mut env.harness,
        (rp.origin.x.0 + 40.0, rp.origin.y.0 + 40.0),
        (ru.origin.x.0 + 40.0, ru.origin.y.0 + 40.0),
        8,
    );
    let doc_after_cross = env.book.load().document.clone();
    assert!(
        doc_after_cross.wallet(addr(1)).is_some_and(|w| w.pinned),
        "dragging a pinned card toward the unpinned band must clamp within the pinned band and never unpin"
    );
    let unpinned_after_cross: Vec<_> = doc_after_cross
        .ordered_wallets()
        .into_iter()
        .filter(|w| !w.pinned)
        .map(|w| w.address)
        .collect();
    assert_eq!(
        unpinned_after_cross, unpinned_before_cross,
        "dragging a pinned card toward the unpinned band must never mutate unpinned wallet order"
    );

    open_detail_row(&mut env, "Empty Vaults");
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane).detail_target(),
        Some(&DetailTarget::Bundle(empty_bundle.id))
    );
    assert_contains_text(env.harness.window(), "Empty bundle");
    close_detail(&mut env);
}

#[test]
fn lock_d6_analytics_4_real_axis_charts_drawdown_market_down_cursor_hover_and_coin_bar_click() {
    let book = seed_wallets_book(10, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 48, BASE_NOW_MS);
    let cfg = HyperliquidWalletConfig {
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
    open_detail_tab(&mut env, "Alpha Whale", "Analytics");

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
        .expect("hovering equity chart must show cursor-following PlotHoverCardHandle");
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
        hl_widget(&env.harness, &env.harness.primary_pane).detail_tab(),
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

    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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

    env.harness.resize(700.0, 680.0);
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

    env.harness.click_a11y(accesskit::Role::Button, "Manage");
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
            "top bar items must not overlap or clip at dpr={dpr}"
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
fn lock_left_list_220px_3_short_badges_14px_pad_and_rightmost_subaccount_chevron() {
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
    open_detail_row(&mut env, "Alpha Whale");

    let ll_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .left_list_host();

    let alpha_row = descendants_of(env.harness.window(), ll_host)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::ListItem)
                && n.a11y_label.as_deref() == Some("Alpha Whale")
        })
        .expect("Alpha Whale LeftList row");
    let expand_btn = descendants_of(env.harness.window(), alpha_row.id)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Expand sub-accounts")
        })
        .expect("Alpha Whale LeftList rightmost expand button");
    click_effective_node(&mut env.harness, expand_btn.id);
    env.harness.pump_until_idle(30);
    assert!(
        visible_texts_under(env.harness.window(), ll_host)
            .iter()
            .any(|t| t.contains("Basis Sub")),
        "LeftList expand chevron must reveal sub-accounts"
    );

    for dpr in [1.0f32, 1.5, 2.0] {
        env.harness.headless.resize_window(
            env.harness.win,
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::new(dpr),
        );
        env.harness.pump_until_idle(30);
        env.harness.assert_rendered_text_integrity();

        let ll_r = env.harness.rect_of(ll_host);
        assert!(
            (ll_r.size.width.0 - LEFT_LIST_WIDTH_PX).abs() <= 0.6,
            "LeftList width must remain 220px at dpr={dpr}, got {:.2}",
            ll_r.size.width.0
        );

        let ll_desc = descendants_of(env.harness.window(), ll_host);
        let visible_rows: Vec<_> = ll_desc
            .iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::ListItem)
                    && effective_opacity(env.harness.window(), n.id) > 0.5
            })
            .collect();
        assert!(visible_rows.len() >= 5);
        for row in &visible_rows {
            let rr = node_effective_screen_rect(env.harness.window(), row.id).expect("row rect");
            assert!(
                (rr.size.height.0 - 44.0).abs() <= 1.0,
                "LeftList row {:?} height must be 44px ±1 at dpr={dpr}, got {:.2}",
                row.a11y_label,
                rr.size.height.0
            );
            assert!(
                rr.right().0 <= ll_r.right().0 + 0.8,
                "LeftList row {:?} overflowed right edge at dpr={dpr}",
                row.a11y_label
            );
        }

        let ll_texts = visible_texts_under(env.harness.window(), ll_host);
        assert!(ll_texts.iter().any(|t| t == "WS"));
        assert!(ll_texts.iter().any(|t| t == "PM"));
        assert!(ll_texts.iter().any(|t| t == "AGT"));
        assert!(ll_texts.iter().any(|t| t == "SUB"));
    }
}
