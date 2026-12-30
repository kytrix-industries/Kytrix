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
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{effective_opacity, node_effective_screen_rect, node_text_style},
    math::{CornerRadii, LogicalPoint, LogicalSize, px},
    theme::MarketColorScheme,
};
use widget::{
    headless::assertions::{assert_contains_text, assert_not_contains_text, find_node_by_a11y},
    persistence::FollowGroup,
};
use widget_hyperliquid_wallet::{
    address_book::{HyperliquidAddressBookStore, WalletDraft, WalletStreamMode},
    config::{
        ActivitySubTab, AlertConfig, DomainTab, DustFilter, HistoryWindow, HyperliquidWalletConfig,
        OrdersSubTab, OverviewViewMode, PositionsSubTab,
    },
    coordinator::CoordinatorConfig,
    model::{DetailTarget, EffectiveStreamKind, StreamHealth},
    sound::{CUE_WALLET_LARGE_FILL, CUE_WALLET_LARGE_TRANSFER, CUE_WALLET_LIQUIDATION},
    view::projections::table_columns,
};

use crate::fixtures::{
    BASE_NOW_MS, CountingMarketHub, addr, click_effective_node, close_detail, color_rgb_eq, dec,
    descendants_of, drag_pointer, hip3_listing, hl_widget, hydrate_all_seeded_wallets,
    make_liq_fill, make_twap_history_entry, mount_two_pane_wallet_env, mount_wallet_env,
    open_detail_row, open_detail_tab, perp_listing, push_active_twap_for_wallet1, right_click_node,
    seed_rich_wallets_hub, seed_sub_account_hub_data, seed_wallets_book, spot_listing, sub_addr,
    ts, tx_hash, visible_texts_under,
};

fn assert_badge_visual_matches_tone(
    window: &ui::app::Window,
    theme: &ui::theme::Theme,
    badge_root: ui::tree::NodeId,
    expected_label: &str,
    expected_tone: BadgeTone,
    expected_height: f32,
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
    let vis = window
        .visual_style(badge_root)
        .expect("badge root visual style");
    assert!(
        color_rgb_eq(vis.background, expected_bg),
        "badge {expected_label:?} bg color {:?} != expected {:?}",
        vis.background,
        expected_bg
    );
    assert_eq!(
        vis.corner_radius,
        CornerRadii::all(theme.radius.base),
        "standard Badge {expected_label:?} must use theme.radius.base (4px)"
    );
    assert!(
        vis.border.width.0 <= 0.01,
        "standard Badge {expected_label:?} must be borderless, got border width {}",
        vis.border.width.0
    );
    let br = node_effective_screen_rect(window, badge_root).expect("badge effective rect");
    assert!(
        (br.size.height.0 - expected_height).abs() <= 0.8,
        "Badge {expected_label:?} height must be {expected_height}px ±0.8, got {:.2}",
        br.size.height.0
    );
    let dot_nodes: Vec<_> = desc
        .iter()
        .filter(|n| n.visible && n.kind == "Box" && effective_opacity(window, n.id) > 0.5)
        .collect();
    assert_eq!(
        dot_nodes.len(),
        0,
        "standard Badge {expected_label:?} must have ZERO live_dot / Box children"
    );
}

fn primary_cmd_mod() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    }
}

fn replace_input_text(
    h: &mut widget::headless::harness::WidgetHarness,
    node: ui::tree::NodeId,
    text: &str,
) {
    click_effective_node(h, node);
    h.key_tap(KeyCode::KeyA, primary_cmd_mod());
    h.key_tap(KeyCode::Backspace, Modifiers::empty());
    if !text.is_empty() {
        h.type_text(text);
    }
    h.pump_until_idle(20);
}

#[test]
fn behavior_x_only_close_preview_card_dwell_table_drag_cancel_and_live_feed_badge() {
    let book = seed_wallets_book(12, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 12, 20, BASE_NOW_MS);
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

    let alpha_row = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale row");
    let ar = node_effective_screen_rect(env.harness.window(), alpha_row.id).expect("alpha rect");
    env.harness
        .hover(ar.origin.x.0 + 60.0, ar.origin.y.0 + ar.size.height.0 * 0.5);
    env.harness.pump_frames(2, 16.6);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .preview_card()
            .is_visible(),
        "PreviewCard must respect 180ms hover dwell before showing"
    );
    env.harness.pump_frames(15, 16.6);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .preview_card()
            .is_visible(),
        "PreviewCard must open after 180ms dwell on MasterTable row"
    );
    let pc_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .preview_card()
        .root();
    let pc_r = node_effective_screen_rect(env.harness.window(), pc_root).expect("preview rect");
    assert!(
        (pc_r.size.width.0 - 264.0).abs() <= 2.0,
        "PreviewCard width must be 264px ±2, got {:.1}",
        pc_r.size.width.0
    );
    env.harness.assert_rendered_text_integrity();

    env.harness.hover(4.0, 4.0);
    env.harness.pump_until_idle(20);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane)
            .preview_card()
            .is_visible()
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
    let row_u0 = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Unified PM"))
        .expect("Unified PM row");
    let row_u2 = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Missing Role"))
        .expect("Missing Role row");
    let r_u0 = node_effective_screen_rect(env.harness.window(), row_u0.id).expect("ru0");
    let r_u2 = node_effective_screen_rect(env.harness.window(), row_u2.id).expect("ru2");
    drag_pointer(
        &mut env.harness,
        (
            r_u0.origin.x.0 + 60.0,
            r_u0.origin.y.0 + r_u0.size.height.0 * 0.5,
        ),
        (
            r_u2.origin.x.0 + 60.0,
            r_u2.origin.y.0 + r_u2.size.height.0 * 0.7,
        ),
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
        "MasterTable intra-band drag must reorder unpinned wallets"
    );

    let row_agent = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Agent Desk"))
        .expect("Agent Desk row");
    let r_ag = node_effective_screen_rect(env.harness.window(), row_agent.id).expect("rag");
    let p_start = LogicalPoint::new(px(r_ag.origin.x.0 + 60.0), px(r_ag.origin.y.0 + 20.0));
    env.harness.headless.inject_input(
        env.harness.win,
        InputKind::PointerMove {
            position: p_start,
            modifiers: Modifiers::empty(),
        },
    );
    env.harness.headless.inject_input(
        env.harness.win,
        InputKind::PointerDown {
            position: p_start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    env.harness.pump_frame(16.6);
    env.harness.headless.inject_input(
        env.harness.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(p_start.x.0), px(p_start.y.0 + 24.0)),
            modifiers: Modifiers::empty(),
        },
    );
    env.harness.pump_frame(16.6);
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.headless.inject_input(
        env.harness.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(p_start.x.0), px(p_start.y.0 + 24.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    env.harness.pump_until_idle(25);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open(),
        "Esc-cancelled drag must not open detail"
    );

    open_detail_row(&mut env, "Alpha Whale");
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane).detail_target(),
        Some(&DetailTarget::Wallet { address: addr(1) }),
        "clicking row immediately after Esc-cancelled drag must open detail (suppress_next_click reset)"
    );

    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open(),
        "pressing Esc MUST NOT close wallet detail"
    );

    open_detail_row(&mut env, "Alpha Whale");
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane).detail_target(),
        Some(&DetailTarget::Wallet { address: addr(1) }),
        "re-clicking active wallet in LeftList MUST NOT close wallet detail"
    );

    env.harness.click_a11y(accesskit::Role::Tab, "Activity");
    env.harness.pump_until_idle(30);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Live feed");
    env.harness.pump_until_idle(30);
    assert!(
        table_columns(
            DomainTab::Activity,
            PositionsSubTab::Perps,
            OrdersSubTab::OpenOrders,
            ActivitySubTab::LiveFeed,
            false,
        )
        .iter()
        .all(|c| !c.sortable),
        "TableKind::LiveFeed must lock all 7 columns non-sortable"
    );
    env.harness.pump_until(Duration::from_secs(2), |_| {
        !env.hub
            .inner
            .state
            .read()
            .hl_user_fills_producers
            .is_empty()
    });
    {
        let st = env.hub.inner.state.read();
        for p in &st.hl_user_fills_producers {
            let _ = p.try_push(HyperliquidWalletUpdate::UserFills {
                is_snapshot: false,
                fills: vec![HyperliquidUserFill {
                    address: addr(1),
                    listing: perp_listing("BTC"),
                    tid: 888_001,
                    oid: 888_001,
                    hash: Some(tx_hash(888_001)),
                    timestamp: ts(BASE_NOW_MS + 5_000),
                    side: TradeSide::Buy,
                    quantity: dec(0.5),
                    price: dec(95_000.0),
                    start_position: dec(0.0),
                    closed_pnl: dec(0.0),
                    fee: dec(5.0),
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
        let th = hl_widget(h, &h.primary_pane).shell().table_host();
        visible_texts_under(h.window(), th)
            .iter()
            .any(|t| t == "Open Long")
    });

    close_detail(&mut env);
    assert!(
        !hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open(),
        "clicking X button MUST close detail and return to Overview"
    );
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .config_ref()
            .overview_view_mode,
        OverviewViewMode::Table
    );
}

#[test]
fn behavior_d3_d14_d15_ws_green_rest_blue_16px_badges_pure_click_pin_decoupling_2_panes_borrow_and_swap()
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

    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();
    let mt_alpha_row = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale MasterTable row");
    let mt_rest_row = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest MasterTable row");
    assert!(
        mt_rest_row.y < mt_alpha_row.y + 120.0,
        "Pinned REST wallet must stay sorted in pinned top band"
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

    let mt_ws_badge = find_badge_root_in(env.harness.window(), mt_alpha_row.id, "WS");
    let mt_rest_badge = find_badge_root_in(env.harness.window(), mt_rest_row.id, "REST");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        mt_ws_badge,
        "WS",
        BadgeTone::Success,
        16.0,
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        mt_rest_badge,
        "REST",
        BadgeTone::Info,
        16.0,
    );
    assert!(
        env.harness
            .window()
            .tooltip(mt_ws_badge)
            .is_some_and(|t| t.contains("Permanent live WS")),
        "WS badge tooltip must describe permanent WS state and slots"
    );

    let ws_before_click = env.book.load().document.permanent_ws_addresses();
    click_effective_node(&mut env.harness, mt_ws_badge);
    env.harness.pump_until_idle(25);
    assert_eq!(
        env.book.load().document.permanent_ws_addresses(),
        ws_before_click,
        "clicking MasterTable WS badge directly must never mutate stream_mode"
    );
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane).is_detail_open(),
        "clicking non-stopping StreamBadge in MasterTable opens row detail cleanly"
    );

    let ll_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .left_list_host();
    let ll_ws_badge = find_badge_root_in(env.harness.window(), ll_host, "WS");
    let ll_rest_badge = find_badge_root_in(env.harness.window(), ll_host, "REST");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        ll_ws_badge,
        "WS",
        BadgeTone::Success,
        16.0,
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        ll_rest_badge,
        "REST",
        BadgeTone::Info,
        16.0,
    );

    open_detail_row(&mut env, "Pinned Rest");
    let full_snap = env.coord.slot_snapshot();
    assert_eq!(full_snap.permanent_ws.len(), 8);
    assert!(full_snap.temp_focus_ws.is_empty());
    assert_eq!(full_snap.rest_focused, vec![addr(9)]);
    assert_eq!(
        env.coord.effective_stream_status(addr(9)).effective,
        EffectiveStreamKind::RestFocused
    );

    let ll_rest_row = descendants_of(env.harness.window(), ll_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Pinned Rest"))
        .expect("Pinned Rest LeftList row");
    right_click_node(&mut env.harness, ll_rest_row.id);
    env.harness.pump_until_idle(25);
    env.harness.click_text("Upgrade to live WS");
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

    close_detail(&mut env);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Card grid");
    env.harness.pump_until_idle(30);
    let mc_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_cards_host();
    let card_ws_badge = find_badge_root_in(env.harness.window(), mc_host, "WS");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        card_ws_badge,
        "WS",
        BadgeTone::Success,
        16.0,
    );

    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Comparison table");
    env.harness.pump_until_idle(25);
    env.harness.click_a11y(accesskit::Role::Button, "Manage");
    env.harness.pump_until_idle(60);
    let manage_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .manage_modal_root()
        .expect("manage modal root");
    let modal_ws_quota_badge = find_badge_root_in(env.harness.window(), manage_root, "WS 8/8");
    let modal_rest_quota_badge =
        find_badge_root_in(env.harness.window(), manage_root, "REST 42/42");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        modal_ws_quota_badge,
        "WS 8/8",
        BadgeTone::Warning,
        20.0,
    );
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        modal_rest_quota_badge,
        "REST 42/42",
        BadgeTone::Warning,
        20.0,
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
    let deg_badge = find_badge_root_in(env.harness.window(), mt_host, "DEG");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        deg_badge,
        "DEG",
        BadgeTone::Warning,
        16.0,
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
    let err_badge = find_badge_root_in(env.harness.window(), mt_host, "ERR");
    assert_badge_visual_matches_tone(
        env.harness.window(),
        &theme,
        err_badge,
        "ERR",
        BadgeTone::Danger,
        16.0,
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
    open_detail_row(&mut borrow_env, "Pinned Rest");
    assert_eq!(
        borrow_env.coord.effective_stream_status(addr(9)).effective,
        EffectiveStreamKind::TemporaryFocusWs,
        "focusing REST wallet with <8 permanent WS must borrow an idle WS slot"
    );
    close_detail(&mut borrow_env);
    assert_eq!(
        borrow_env.coord.effective_stream_status(addr(9)).effective,
        EffectiveStreamKind::RestBackground,
        "closing detail via X must release temporary WS borrow when linger_ws_ttl == 0"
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
fn behavior_d4_d5_d12_all_4_detail_tabs_unified_hip3_twap_vaults_staking_subs_and_roles() {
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

    open_detail_row(&mut env, "Core Whales");
    for tab in ["Positions", "Orders", "Activity", "Analytics"] {
        env.harness.click_a11y(accesskit::Role::Tab, tab);
        env.harness.pump_until_idle(25);
        env.harness.assert_rendered_text_integrity();
    }

    open_detail_row(&mut env, "Alpha Whale");
    env.harness.click_a11y(accesskit::Role::Tab, "Positions");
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

    env.harness.click_a11y(accesskit::Role::Tab, "Orders");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "BTC");
    env.harness.click_a11y(accesskit::Role::RadioButton, "TWAP");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "Running");
    assert_contains_text(env.harness.window(), "37.50%");

    open_detail_row(&mut env, "Unified PM");
    let ll_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .left_list_host();
    assert!(
        visible_texts_under(env.harness.window(), ll_host)
            .iter()
            .any(|t| t == "PM")
    );
    env.harness.click_a11y(accesskit::Role::Tab, "Positions");
    env.harness.pump_until_idle(25);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Borrow / Lend");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "USDC");
    assert_contains_text(env.harness.window(), "ETH");

    open_detail_row(&mut env, "Agent Desk");
    assert!(
        visible_texts_under(env.harness.window(), ll_host)
            .iter()
            .any(|t| t == "AGT")
    );
}

#[test]
fn behavior_d7_accounting_conservation_upnl_split_carry_liq_severity_and_roi_notice() {
    let book = seed_wallets_book(4, 4, false);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 4, 30, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1), addr(2)]);

    let w2_metrics = hl_widget(&env.harness, &env.harness.primary_pane)
        .engine()
        .account_metrics(addr(2))
        .expect("w2 metrics");
    assert!(w2_metrics.is_unified_or_pm);
    assert!(
        w2_metrics.total_equity < 130_000.0 && w2_metrics.total_equity > 65_000.0,
        "Unified/PM total_equity must NOT double-count perp account_value ({:.2})",
        w2_metrics.total_equity
    );

    let w1_metrics = hl_widget(&env.harness, &env.harness.primary_pane)
        .engine()
        .account_metrics(addr(1))
        .expect("w1 metrics");
    assert!(
        (w1_metrics.total_upnl - (w1_metrics.perp_upnl + w1_metrics.spot_upnl)).abs() < 1e-6,
        "Total uPnL must equal perp_upnl + spot_upnl"
    );
    assert!(w1_metrics.carry_24h_usd.abs() > 1.0);

    assert_not_contains_text(env.harness.window(), "10k fills");

    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        Some(FollowGroup::GROUP_1),
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
    push_active_twap_for_wallet1(&mut env);

    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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

    env.harness.click_a11y(accesskit::Role::Tab, "Orders");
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

    env.harness.click_a11y(accesskit::Role::Tab, "Activity");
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
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
    open_detail_tab(&mut env, "Alpha Whale", "Positions");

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

    let pos_search = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .positions_search_input()
        .text_node();
    env.harness.click_node(pos_search);
    env.harness.type_text("ETH");
    env.harness.pump_until_idle(25);
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len(),
        1
    );

    env.harness.click_a11y(accesskit::Role::Tab, "Orders");
    env.harness.pump_until_idle(30);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .table()
            .projected_len()
            >= 2,
        "Orders tab must have independent search filter from Positions tab"
    );

    env.harness.click_a11y(accesskit::Role::Tab, "Activity");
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
fn behavior_d10_all_5_alerts_3_audio_cues_compact_alerts_partial_fault_isolation_and_disconnected_empty_state()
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
    let alerts_btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .alerts_btn_node();
    click_effective_node(&mut env.harness, alerts_btn);
    env.harness.pump_until_idle(25);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_alerts_open(),
        "Alerts button must remain directly accessible on primary toolbar even at 420x340"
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
    open_detail_tab(&mut env, "Alpha Whale", "Positions");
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
        .click_a11y(accesskit::Role::Button, "Add wallet");
    disc_env.harness.pump_until_idle(60);
    assert!(
        hl_widget(&disc_env.harness, &disc_env.harness.primary_pane)
            .modals()
            .is_manage_open(),
        "0-wallet guided EmptyState CTA must open Manage Modal even while disconnected"
    );
    let add_node = hl_widget(&disc_env.harness, &disc_env.harness.primary_pane)
        .modals()
        .manage_add_input_node()
        .expect("manage single 0x add input node");
    disc_env.harness.click_node(add_node);
    disc_env.harness.type_text(&addr(7).to_hex());
    disc_env.harness.click_a11y(accesskit::Role::Button, "Add");
    disc_env.harness.pump_until_idle(60);
    assert_eq!(disc_env.book.load().document.wallets.len(), 1);
    assert_eq!(
        disc_env.hub.venue_state(VenueId::Hyperliquid),
        VenueLoadState::Unloaded
    );
}

#[test]
fn behavior_d11_spot_dust_manage_modal_confirm_dialog_i18n_and_color_decoupling() {
    let book = seed_wallets_book(10, 8, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 20, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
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
    open_detail_tab(&mut env, "Alpha Whale", "Positions");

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

    close_detail(&mut env);
    env.harness.click_a11y(accesskit::Role::Button, "Manage");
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
                && n.a11y_label.as_deref() == Some("Delete wallet")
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
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_bundle_modal_open()
    );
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
    env.harness.click_a11y(accesskit::Role::Button, "Create");
    env.harness.pump_until_idle(30);
    assert!(
        env.book
            .load()
            .document
            .bundles
            .iter()
            .any(|b| b.name == "Alpha Trio"),
        "Manage Modal stacked Create Bundle modal must create new bundle"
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

#[test]
fn behavior_d21_manage_modal_dynamic_quota_transitions_and_strict_single_0x_validation() {
    let cases = [
        (
            0usize,
            0usize,
            "WS 0/8",
            BadgeTone::Success,
            "REST 0/50",
            BadgeTone::Info,
        ),
        (
            50,
            0,
            "WS 0/8",
            BadgeTone::Success,
            "REST 50/50",
            BadgeTone::Warning,
        ),
        (
            10,
            3,
            "WS 3/8",
            BadgeTone::Success,
            "REST 7/47",
            BadgeTone::Info,
        ),
        (
            50,
            8,
            "WS 8/8",
            BadgeTone::Warning,
            "REST 42/42",
            BadgeTone::Warning,
        ),
    ];
    for (total, ws_count, expected_ws, ws_tone, expected_rest, rest_tone) in cases {
        let book = seed_wallets_book(total, ws_count, false);
        let hub = CountingMarketHub::new(true);
        seed_rich_wallets_hub(&hub, total, 12, BASE_NOW_MS);
        let mut env = mount_wallet_env(
            HyperliquidWalletConfig::default(),
            book,
            hub,
            LogicalSize::new(px(1280.0), px(800.0)),
            None,
            CoordinatorConfig::deterministic_test(),
        );
        hydrate_all_seeded_wallets(&mut env, &[]);
        let theme = env
            .harness
            .host
            .current_theme(env.harness.headless.reactive());

        let manage_btn_lbl = if total == 0 { "Add wallet" } else { "Manage" };
        env.harness
            .click_a11y(accesskit::Role::Button, manage_btn_lbl);
        env.harness.pump_until_idle(60);
        let manage_root = hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .manage_modal_root()
            .expect("manage modal root");
        let desc = descendants_of(env.harness.window(), manage_root);
        let ws_txt = desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some(expected_ws))
            .unwrap_or_else(|| panic!("expected dynamic quota badge {expected_ws:?}"));
        let rest_txt = desc
            .iter()
            .find(|n| n.visible && n.text.as_deref() == Some(expected_rest))
            .unwrap_or_else(|| panic!("expected dynamic quota badge {expected_rest:?}"));
        assert_badge_visual_matches_tone(
            env.harness.window(),
            &theme,
            env.harness
                .window()
                .parent(ws_txt.id)
                .expect("ws badge parent"),
            expected_ws,
            ws_tone,
            20.0,
        );
        assert_badge_visual_matches_tone(
            env.harness.window(),
            &theme,
            env.harness
                .window()
                .parent(rest_txt.id)
                .expect("rest badge parent"),
            expected_rest,
            rest_tone,
            20.0,
        );
        env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
        env.harness.pump_until_idle(30);
    }

    let book = seed_wallets_book(5, 3, false);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 12, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig::default(),
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[]);

    env.harness.click_a11y(accesskit::Role::Button, "Manage");
    env.harness.pump_until_idle(60);
    let manage_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .manage_modal_root()
        .expect("manage root");
    let add_input = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .manage_add_input_node()
        .expect("single 0x add input");

    let initial_count = env.book.load().document.wallets.len();
    assert_eq!(initial_count, 5);
    let invalid_inputs = [
        format!("{}\n{}", addr(30).to_hex(), addr(31).to_hex()),
        format!("{}, Whale Alias", addr(30).to_hex()),
        "0xZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ".to_owned(),
        "0x123456".to_owned(),
    ];
    for bad in &invalid_inputs {
        replace_input_text(&mut env.harness, add_input, bad);
        env.harness.click_a11y(accesskit::Role::Button, "Add");
        env.harness.pump_until_idle(30);
        assert_eq!(env.book.load().document.wallets.len(), initial_count);
    }

    let clean_a = addr(31).to_hex();
    replace_input_text(&mut env.harness, add_input, &clean_a);
    env.harness.click_a11y(accesskit::Role::Button, "Add");
    env.harness.pump_until_idle(40);
    assert_eq!(env.book.load().document.wallets.len(), initial_count + 1);
    assert!(
        visible_texts_under(env.harness.window(), manage_root)
            .iter()
            .any(|t| t == "WS 4/8")
    );
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(30);
}

#[test]
fn behavior_d22_official_hyperliquid_explorer_only_en_and_zh_cn() {
    let book = seed_wallets_book(6, 4, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 6, 20, BASE_NOW_MS);
    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            activity_subtab: ActivitySubTab::Ledger,
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        CoordinatorConfig::deterministic_test(),
    );
    hydrate_all_seeded_wallets(&mut env, &[addr(1)]);
    open_detail_tab(&mut env, "Alpha Whale", "Activity");

    let assert_zero_hypurrscan = |h: &widget::headless::harness::WidgetHarness, context: &str| {
        for n in h.dom_nodes() {
            if !n.visible {
                continue;
            }
            if let Some(t) = &n.text {
                assert!(
                    !t.to_ascii_lowercase().contains("hypurrscan"),
                    "forbidden HypurrScan text in {context}: {t:?}"
                );
            }
            if let Some(l) = &n.a11y_label {
                assert!(
                    !l.to_ascii_lowercase().contains("hypurrscan"),
                    "forbidden HypurrScan a11y label in {context}: {l:?}"
                );
            }
        }
    };

    for locale in [Locale::En, Locale::ZhCn] {
        env.harness.set_language(locale);
        env.harness.pump_until_idle(30);
        assert_zero_hypurrscan(&env.harness, "main view");

        let ll_host = hl_widget(&env.harness, &env.harness.primary_pane)
            .shell()
            .left_list_host();
        let alpha_row = descendants_of(env.harness.window(), ll_host)
            .into_iter()
            .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
            .expect("Alpha Whale row");
        env.harness.spy.clear_open_urls();
        right_click_node(&mut env.harness, alpha_row.id);
        env.harness.pump_until_idle(25);
        assert_zero_hypurrscan(&env.harness, "left list wallet context menu");
        let addr_menu_lbl = if locale == Locale::En {
            "Open wallet in Hyperliquid Explorer"
        } else {
            "在 Hyperliquid Explorer 打开钱包"
        };
        env.harness.click_text(addr_menu_lbl);
        env.harness.pump_until_idle(25);
        let opened_addr = env
            .harness
            .spy
            .open_urls()
            .last()
            .cloned()
            .expect("opened wallet explorer url");
        assert!(
            opened_addr.starts_with("https://app.hyperliquid.xyz/explorer/address/0x"),
            "wallet explorer URL must use official Hyperliquid Explorer, got {opened_addr:?}"
        );

        let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
            .shell()
            .table_host();
        let fill_row = descendants_of(env.harness.window(), table_host)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Row)
                    && effective_opacity(env.harness.window(), n.id) > 0.5
            })
            .expect("Activity Ledger row");
        env.harness.spy.clear_open_urls();
        right_click_node(&mut env.harness, fill_row.id);
        env.harness.pump_until_idle(25);
        let tx_menu_lbl = if locale == Locale::En {
            "Open Tx in Hyperliquid Explorer"
        } else {
            "在 Hyperliquid Explorer 打开交易"
        };
        env.harness.click_text(tx_menu_lbl);
        env.harness.pump_until_idle(25);
        let opened_tx = env
            .harness
            .spy
            .open_urls()
            .last()
            .cloned()
            .expect("opened tx explorer url");
        assert!(
            opened_tx.starts_with("https://app.hyperliquid.xyz/explorer/tx/0x"),
            "tx explorer URL must use official Hyperliquid Explorer, got {opened_tx:?}"
        );
    }

    env.harness.set_language(Locale::En);
    env.harness.pump_until_idle(20);
}

#[test]
fn behavior_d23_manage_wallet_row_bell_seg_swap_and_stacked_edit_wallet_modal() {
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

    let find_wallet_row_in_manage = |window: &ui::app::Window, label: &str| {
        let name_node = descendants_of(window, manage_root)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.kind == "Text"
                    && n.text.as_deref() == Some(label)
                    && effective_opacity(window, n.id) > 0.5
            })
            .unwrap_or_else(|| panic!("missing wallet row {label:?} in Manage Modal"));
        let info_col = window.parent(name_node.id).expect("info_col parent");
        window.parent(info_col).expect("manage wallet row root")
    };

    let rest_row = find_wallet_row_in_manage(env.harness.window(), "Pinned Rest");
    let bell_on = descendants_of(env.harness.window(), rest_row)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Alerts enabled"))
        })
        .expect("enabled Bell button");
    click_effective_node(&mut env.harness, bell_on.id);
    env.harness.pump_until_idle(30);
    assert!(
        !env.book
            .load()
            .document
            .wallet(addr(9))
            .expect("w9")
            .alerts_enabled
    );

    let edit_btn = descendants_of(env.harness.window(), rest_row)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Edit wallet")
        })
        .expect("Edit wallet button");
    click_effective_node(&mut env.harness, edit_btn.id);
    env.harness.pump_until_idle(35);
    let edit_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .edit_wallet_modal_root()
        .expect("edit wallet modal root");
    let edit_desc = descendants_of(env.harness.window(), edit_root);
    let alias_in = edit_desc
        .iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::TextInput)
                && n.a11y_label.as_deref() == Some("Alias")
        })
        .expect("Alias TextInput");
    let save_btn = edit_desc
        .iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Save")
        })
        .expect("Save button");
    replace_input_text(&mut env.harness, alias_in.id, "Pinned Rest Prime");
    click_effective_node(&mut env.harness, save_btn.id);
    env.harness.pump_until_idle(35);
    assert_eq!(
        env.book
            .load()
            .document
            .wallet(addr(9))
            .expect("w9")
            .alias
            .as_str(),
        "Pinned Rest Prime"
    );

    let rest_row_3 = find_wallet_row_in_manage(env.harness.window(), "Pinned Rest Prime");
    let ws_seg_btn = descendants_of(env.harness.window(), rest_row_3)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::RadioButton)
                && n.a11y_label.as_deref() == Some("WS")
        })
        .expect("WS segment button");
    click_effective_node(&mut env.harness, ws_seg_btn.id);
    env.harness.pump_until_idle(35);
    assert!(
        hl_widget(&env.harness, &env.harness.primary_pane)
            .modals()
            .is_swap_open()
    );
    let swap_root = hl_widget(&env.harness, &env.harness.primary_pane)
        .modals()
        .swap_modal_root()
        .expect("swap modal root");
    let swap_confirm = descendants_of(env.harness.window(), swap_root)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Swap WS slot")
        })
        .expect("Swap WS slot button");
    click_effective_node(&mut env.harness, swap_confirm.id);
    env.harness.pump_until_idle(35);
    assert_eq!(
        env.book
            .load()
            .document
            .wallet(addr(9))
            .expect("w9")
            .stream_mode,
        WalletStreamMode::RealtimeWs
    );

    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(30);
}

#[test]
fn behavior_d24_bundles_tab_stacked_create_edit_modal_and_zh_cn_zuhe() {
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

    env.harness.set_language(Locale::ZhCn);
    env.harness.pump_until_idle(30);
    assert_not_contains_text(env.harness.window(), "编组");
    assert_contains_text(env.harness.window(), "组合");

    env.harness.click_a11y(accesskit::Role::Button, "管理");
    env.harness.pump_until_idle(45);
    assert_not_contains_text(env.harness.window(), "编组");
    assert_contains_text(env.harness.window(), "组合");

    env.harness.click_a11y(accesskit::Role::Tab, "组合");
    env.harness.pump_until_idle(30);
    assert_not_contains_text(env.harness.window(), "编组");
    assert_contains_text(env.harness.window(), "新建组合");

    env.harness.click_a11y(accesskit::Role::Button, "新建组合");
    env.harness.pump_until_idle(30);
    assert_not_contains_text(env.harness.window(), "编组");
    assert_contains_text(env.harness.window(), "组合名称");
    env.harness.assert_rendered_text_integrity();

    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    env.harness.key_tap(KeyCode::Escape, Modifiers::empty());
    env.harness.pump_until_idle(25);
    env.harness.set_language(Locale::En);
    env.harness.pump_until_idle(20);
}

#[test]
fn behavior_coordinator_subaccount_hydration_linger_ws_bundle_subs_and_backward_history() {
    let book = seed_wallets_book(10, 5, true);
    let hub = CountingMarketHub::new(true);
    seed_rich_wallets_hub(&hub, 10, 24, BASE_NOW_MS);
    seed_sub_account_hub_data(&hub, sub_addr(1, 1), BASE_NOW_MS);

    let mut coord_cfg = CoordinatorConfig::deterministic_test();
    coord_cfg.focus_ws_debounce = Duration::from_millis(20);
    coord_cfg.linger_ws_ttl = Duration::from_secs(8);

    let mut env = mount_wallet_env(
        HyperliquidWalletConfig {
            history_window: HistoryWindow::D7,
            alerts: AlertConfig {
                enabled: true,
                toast_enabled: true,
                sound_enabled: true,
                large_fill: true,
                min_notional_usd: 500,
                ..AlertConfig::default()
            },
            ..HyperliquidWalletConfig::default()
        },
        book,
        hub,
        LogicalSize::new(px(1280.0), px(800.0)),
        None,
        coord_cfg,
    );
    hydrate_all_seeded_wallets(&mut env, &[]);

    let mt_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .master_table_host();
    let alpha_row = descendants_of(env.harness.window(), mt_host)
        .into_iter()
        .find(|n| n.visible && n.a11y_label.as_deref() == Some("Alpha Whale"))
        .expect("Alpha Whale row");
    let expand_btn = descendants_of(env.harness.window(), alpha_row.id)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Expand sub-accounts")
        })
        .expect("Expand sub-accounts button");
    click_effective_node(&mut env.harness, expand_btn.id);
    env.harness.pump_until_idle(30);

    open_detail_row(&mut env, "Basis Sub");
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane).detail_target(),
        Some(&DetailTarget::SubAccount {
            parent: addr(1),
            sub: sub_addr(1, 1),
        })
    );
    env.harness.pump_until(Duration::from_secs(2), |h| {
        hl_widget(h, &h.primary_pane)
            .engine()
            .state(sub_addr(1, 1))
            .is_some_and(|s| !s.open_orders.is_empty())
    });

    assert_contains_text(env.harness.window(), "ARB");
    env.harness.click_a11y(accesskit::Role::Tab, "Orders");
    env.harness.pump_until_idle(30);
    assert_contains_text(env.harness.window(), "ARB");
    env.harness.click_a11y(accesskit::Role::Tab, "Activity");
    env.harness.pump_until_idle(25);
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Fills");
    env.harness.pump_until(Duration::from_secs(2), |h| {
        hl_widget(h, &h.primary_pane).table().projected_len() >= 1
    });
    assert_contains_text(env.harness.window(), "ARB");
    env.harness.click_a11y(accesskit::Role::Tab, "Analytics");
    env.harness.pump_until_idle(30);
    assert_not_contains_text(env.harness.window(), "No chart data in this range");

    open_detail_row(&mut env, "Core Whales");
    env.harness.click_a11y(accesskit::Role::Tab, "Positions");
    env.harness.pump_until_idle(30);
    let table_host = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .table_host();
    assert!(
        visible_texts_under(env.harness.window(), table_host)
            .iter()
            .any(|t| t == "ARB"),
        "Core Whales (include_sub_accounts=true) must include Basis Sub ARB position"
    );

    open_detail_row(&mut env, "Pinned Rest");
    env.clock.advance_ms(25);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.coord.slot_snapshot().temp_focus_ws.contains(&addr(9))
    });
    close_detail(&mut env);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.coord.slot_snapshot().linger_ws.contains(&addr(9))
    });
    assert_eq!(
        env.coord.effective_stream_status(addr(9)).effective,
        EffectiveStreamKind::TemporaryFocusWs,
        "linger_ws slot must stay warm and report TemporaryFocusWs during 8s TTL"
    );
    open_detail_row(&mut env, "Pinned Rest");
    env.clock.advance_ms(25);
    env.harness.pump_until(Duration::from_secs(2), |_| {
        env.coord.slot_snapshot().temp_focus_ws.contains(&addr(9))
    });

    open_detail_tab(&mut env, "Alpha Whale", "Activity");
    env.harness
        .click_a11y(accesskit::Role::RadioButton, "Fills");
    env.harness.pump_until_idle(25);
    let c = env.coord.clone();
    env.harness.runtime.block_on(async move {
        c.ensure_history_window(addr(1), HistoryWindow::D7).await;
    });
    let cov_7d = env.coord.read_state(|s| {
        s.wallet_histories
            .get(&addr(1))
            .and_then(|h| h.fills_wm.covered_start_ms)
    });
    let c2 = env.coord.clone();
    env.harness.runtime.block_on(async move {
        c2.ensure_history_window(addr(1), HistoryWindow::D30).await;
    });
    let cov_30d = env.coord.read_state(|s| {
        s.wallet_histories
            .get(&addr(1))
            .and_then(|h| h.fills_wm.covered_start_ms)
    });
    let c3 = env.coord.clone();
    env.harness.runtime.block_on(async move {
        c3.ensure_history_window(addr(1), HistoryWindow::D90).await;
    });
    let cov_90d = env.coord.read_state(|s| {
        s.wallet_histories
            .get(&addr(1))
            .and_then(|h| h.fills_wm.covered_start_ms)
    });
    assert!(
        cov_7d.is_some() && cov_30d < cov_7d && cov_90d < cov_30d,
        "backward chunked history sync must expand covered_start_ms monotonically: 7d={cov_7d:?} 30d={cov_30d:?} 90d={cov_90d:?}"
    );
    assert_eq!(
        hl_widget(&env.harness, &env.harness.primary_pane).detail_tab(),
        DomainTab::Activity
    );
}
