use std::{sync::Arc, time::Duration};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{WalletAssetKind, WalletChain, WalletSelection, WalletTransfer, WalletTxKind},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use parking_lot::Mutex;
use platform_audio::api::{AudioOutputBackend, MemoryAudioBackend};
use smol_str::SmolStr;
use ui::{
    controls::feedback::ToastItem,
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
};
use widget::{
    contract::Widget as _,
    descriptor::InstrumentRole,
    headless::{
        assertions::{
            assert_contains_text, assert_no_visible_text_overlap, assert_not_contains_text,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_crypto_wallets::{
    address::WalletKey,
    config::{
        CryptoWalletsConfig, DirectionFilter, EthExplorer, MinUsdFilter, SolExplorer, SummaryWindow,
    },
    sound::CRYPTO_WALLETS_SOUND_CUES,
    widget::CryptoWalletsWidget,
};

const ETH_WATCHED: &str = "0x1111111111111111111111111111111111111111";
const ETH_UPPER: &str = "0xAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAa";
const ETH_OTHER: &str = "0x2222222222222222222222222222222222222222";
const SOL_WATCHED: &str = "So11111111111111111111111111111111111111112";
const SOL_OTHER: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const NOW_MS: i64 = 1_760_000_000_000;

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms.max(0)).expect("ts")
}

fn make_transfer(
    chain: WalletChain,
    event_id: &str,
    from: Option<&str>,
    to: Option<&str>,
    amount: &str,
    symbol: &str,
    usd_value: Option<f64>,
    timestamp_ms: i64,
) -> WalletTransfer {
    WalletTransfer {
        chain,
        event_id: SmolStr::new(event_id),
        tx_hash: SmolStr::new(format!("tx_{event_id}")),
        from_address: from.map(SmolStr::new),
        to_address: to.map(SmolStr::new),
        token_symbol: SmolStr::new(symbol),
        token_address: Some(SmolStr::new(match chain {
            WalletChain::Ethereum => "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48",
            WalletChain::Solana => SOL_OTHER,
        })),
        token_decimals: Some(6),
        amount: SmolStr::new(amount),
        usd_value,
        asset_kind: match chain {
            WalletChain::Ethereum => WalletAssetKind::Erc20,
            WalletChain::Solana => WalletAssetKind::Spl,
        },
        tx_kind: WalletTxKind::Transfer,
        timestamp_ms: ts(timestamp_ms),
    }
}

fn make_audio() -> (Arc<AudioHub>, Arc<MemoryAudioBackend>) {
    let backend = Arc::new(MemoryAudioBackend::default());
    let routes = CRYPTO_WALLETS_SOUND_CUES
        .iter()
        .map(|c| {
            (
                c.cue_id,
                CueRoute {
                    preset_idx: preset_index(c.default_preset).expect("valid preset"),
                    priority: c.priority,
                },
            )
        })
        .collect();
    let hub = Arc::new(
        AudioHub::new(
            Arc::clone(&backend) as Arc<dyn AudioOutputBackend>,
            routes,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub")
        .with_cue_recording(),
    );
    (hub, backend)
}

fn make_entitlements(eth_limit: u32, sol_limit: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            ethereum_wallet: eth_limit,
            solana_wallet: sol_limit,
            ..Default::default()
        },
        next_change_at: None,
    }
}

struct HostCapture {
    opened_urls: Arc<Mutex<Vec<String>>>,
    copied_texts: Arc<Mutex<Vec<String>>>,
    toasts: Arc<Mutex<Vec<ToastItem>>>,
}

fn make_harness(
    hub: Arc<InMemoryKytrixHub>,
    audio: Arc<AudioHub>,
    config: CryptoWalletsConfig,
    account_id: Option<&str>,
    size: (f32, f32),
) -> (WidgetHarness, HostCapture) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoWalletsWidget>()
        .expect("register crypto_wallets");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(CryptoWalletsWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("CryptoWalletsTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let acct = account_id.map(SmolStr::new);
    let hub_clone = Arc::clone(&hub);
    let opened_urls = Arc::new(Mutex::new(Vec::new()));
    let copied_texts = Arc::new(Mutex::new(Vec::new()));
    let toasts = Arc::new(Mutex::new(Vec::new()));
    let urls_cb = Arc::clone(&opened_urls);
    let clip_cb = Arc::clone(&copied_texts);
    let toast_cb = Arc::clone(&toasts);
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(acct.clone());
            host.set_open_url(move |u| urls_cb.lock().push(u.to_owned()));
            host.set_clipboard_handler(move |s| clip_cb.lock().push(s.to_owned()));
            host.set_push_toast_handler(move |t| toast_cb.lock().push(t));
            services.insert::<dyn KytrixDataSource>(
                Arc::clone(&hub_clone) as Arc<dyn KytrixDataSource>
            );
            services.insert(audio);
        },
    );
    h.pump_frame(16.6);
    (
        h,
        HostCapture {
            opened_urls,
            copied_texts,
            toasts,
        },
    )
}

fn widget_ref(h: &WidgetHarness) -> &CryptoWalletsWidget {
    h.manager
        .stage()
        .pane_widget_ref::<CryptoWalletsWidget>(&h.primary_pane)
        .expect("crypto_wallets widget")
}

fn push_live(hub: &InMemoryKytrixHub, tx: WalletTransfer) {
    let state = hub.state.read();
    let producers = match tx.chain {
        WalletChain::Ethereum => &state.eth_producers,
        WalletChain::Solana => &state.sol_producers,
    };
    for prod in producers {
        let _ = prod.try_push(tx.clone());
    }
}

fn wait_ready(h: &mut WidgetHarness, min_transfers: usize) {
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().total_len() >= min_transfers
    });
    h.pump_until_idle(80);
}

#[test]
fn descriptor_contract_and_standard_ui_gates() {
    assert_eq!(
        CryptoWalletsWidget::DESCRIPTOR.id.as_str(),
        "kytrix.crypto_wallets"
    );
    assert_eq!(
        CryptoWalletsWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(CryptoWalletsWidget::DESCRIPTOR.sound_cues.len(), 4);

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(SOL_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_1"),
        (1280.0, 760.0),
    );
    h.pump_until_idle(40);
    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "eth_1",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "50000",
            "USDC",
            Some(50_000.0),
            NOW_MS,
        ),
    );
    push_live(
        &hub,
        make_transfer(
            WalletChain::Solana,
            "sol_1",
            Some(SOL_WATCHED),
            Some(SOL_OTHER),
            "100",
            "SOL",
            Some(18_000.0),
            NOW_MS - 5_000,
        ),
    );
    wait_ready(&mut h, 2);

    h.run_standard_ui_gates();
}

#[test]
fn logged_out_and_partial_entitlement_degradation() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    let (audio, _) = make_audio();
    let (mut h_out, _) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&audio),
        CryptoWalletsConfig::default(),
        None,
        (960.0, 640.0),
    );
    h_out.pump_until_idle(40);
    assert!(!widget_ref(&h_out).is_signed_in());
    assert_contains_text(h_out.window(), "You need to register or log in");

    hub.set_entitlements(Some(make_entitlements(0, 5)));
    {
        let mut st = hub.state.write();
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(SOL_WATCHED),
                created_at_ms: ts(NOW_MS - 1_000),
            });
    }
    let (mut h_partial_sol, _) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&audio),
        CryptoWalletsConfig::default(),
        Some("acct_partial_sol"),
        (960.0, 640.0),
    );
    h_partial_sol.pump_until_idle(50);
    assert_contains_text(h_partial_sol.window(), "ETH monitoring is unavailable");
    push_live(
        &hub,
        make_transfer(
            WalletChain::Solana,
            "sol_live",
            Some(SOL_OTHER),
            Some(SOL_WATCHED),
            "25",
            "SOL",
            Some(5_000.0),
            NOW_MS,
        ),
    );
    wait_ready(&mut h_partial_sol, 1);
    assert_contains_text(h_partial_sol.window(), "25 SOL");

    hub.set_entitlements(Some(make_entitlements(5, 0)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 1_000),
            });
    }
    let (mut h_partial_eth, _) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&audio),
        CryptoWalletsConfig::default(),
        Some("acct_partial_eth"),
        (960.0, 640.0),
    );
    h_partial_eth.pump_until_idle(50);
    assert_contains_text(h_partial_eth.window(), "SOL monitoring is unavailable");
    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "eth_live_partial",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "750",
            "USDC",
            Some(750.0),
            NOW_MS + 500,
        ),
    );
    wait_ready(&mut h_partial_eth, 1);
    assert_contains_text(h_partial_eth.window(), "750 USDC");

    hub.set_entitlements(Some(make_entitlements(0, 0)));
    let (mut h_none, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_none"),
        (960.0, 640.0),
    );
    h_none.pump_until_idle(50);
    assert_contains_text(h_none.window(), "View plans");
}

#[test]
fn manage_dialog_batch_add_alias_filters_and_explorer_urls() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    let (audio, _) = make_audio();
    let cfg = CryptoWalletsConfig {
        eth_explorer: EthExplorer::DeBank,
        sol_explorer: SolExplorer::Birdeye,
        ..CryptoWalletsConfig::default()
    };
    let (mut h, cap) = make_harness(
        Arc::clone(&hub),
        audio,
        cfg,
        Some("acct_manage"),
        (1280.0, 760.0),
    );
    h.pump_until_idle(40);

    let manage_btn = widget_ref(&h).view().manage_btn_node();
    h.click_node(manage_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).dialog().is_open());

    let addr_node = widget_ref(&h)
        .dialog()
        .address_input_node()
        .expect("address input");
    h.click_node(addr_node);
    let batch_input = format!("{ETH_UPPER},{SOL_WATCHED},invalid_line_here,{ETH_UPPER}");
    h.type_text(&batch_input);
    h.pump_until_idle(20);
    let add_btn = widget_ref(&h).dialog().add_btn_node().expect("add btn");
    h.click_node(add_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .eth_selections()
            .is_some_and(|s| s.len() == 1)
            && widget_ref(harness)
                .sol_selections()
                .is_some_and(|s| s.len() == 1)
    });
    h.pump_until_idle(40);

    let tally = widget_ref(&h).batch_tally().expect("batch tally");
    assert_eq!(tally.added, 2);
    assert_eq!(tally.skipped, 1);
    assert_eq!(tally.invalid, 1);
    assert_eq!(tally.first_invalid_line, Some(1));

    let (_copy_n, _open_n, alias_n, _del_n) = widget_ref(&h)
        .dialog()
        .first_row_action_nodes()
        .expect("row actions");
    h.click_node(alias_n);
    h.pump_until_idle(30);
    let alias_in = widget_ref(&h)
        .dialog()
        .alias_input_node()
        .expect("alias input");
    h.click_node(alias_in);
    h.type_text("TreasuryETH");
    h.pump_until_idle(20);
    let save_btn = widget_ref(&h)
        .dialog()
        .alias_save_btn_node()
        .expect("save alias");
    h.click_node(save_btn);
    h.pump_until_idle(40);

    let eth_key = WalletKey::parse_auto(ETH_UPPER).expect("eth key");
    assert_eq!(
        widget_ref(&h)
            .config_ref()
            .aliases
            .get(&eth_key)
            .map(SmolStr::as_str),
        Some("TreasuryETH")
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).dialog().is_open());

    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "eth_tx_1",
            Some(ETH_OTHER),
            Some(&eth_key.address),
            "100000",
            "USDC",
            Some(100_000.0),
            NOW_MS,
        ),
    );
    push_live(
        &hub,
        make_transfer(
            WalletChain::Solana,
            "sol_tx_1",
            Some(SOL_WATCHED),
            Some(SOL_OTHER),
            "20",
            "SOL",
            Some(4_000.0),
            NOW_MS - 1_000,
        ),
    );
    wait_ready(&mut h, 2);

    assert_contains_text(h.window(), "TreasuryETH");
    assert_not_contains_text(h.window(), "%{explorer}");

    let row0 = widget_ref(&h).view().row_node(0).expect("row0");
    let row0_rect = h.rect_of(row0);
    let mid = LogicalPoint::new(
        px(row0_rect.origin.x.value() + row0_rect.size.width.value() * 0.5),
        px(row0_rect.origin.y.value() + row0_rect.size.height.value() * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: mid,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h).hover_card().is_visible());
    let hc_root = widget_ref(&h).hover_card().root().expect("hover card root");
    let hc_rect = h.visual_rect_of(hc_root);
    assert!(hc_rect.origin.x.value() >= 0.0);
    assert!(hc_rect.origin.y.value() >= 0.0);
    assert!(hc_rect.origin.x.value() + hc_rect.size.width.value() <= 1280.0);
    assert!(hc_rect.origin.y.value() + hc_rect.size.height.value() <= 760.0);
    assert_contains_text(h.window(), "tx_eth_tx_1");
    assert_contains_text(h.window(), ETH_OTHER);
    assert_contains_text(h.window(), &eth_key.address);
    assert_contains_text(h.window(), "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48");
    assert_contains_text(h.window(), "6 dec");
    assert_contains_text(h.window(), "100000 USDC");
    assert_contains_text(h.window(), "$1.0000");

    h.click(mid.x.value(), mid.y.value());
    h.pump_until_idle(20);
    assert!(
        cap.opened_urls
            .lock()
            .iter()
            .any(|u| u.starts_with("https://debank.com/profile/")),
        "expected debank profile URL"
    );

    let row1 = widget_ref(&h).view().row_node(1).expect("row1");
    let row1_rect = h.rect_of(row1);
    let mid1 = LogicalPoint::new(
        px(row1_rect.origin.x.value() + row1_rect.size.width.value() * 0.5),
        px(row1_rect.origin.y.value() + row1_rect.size.height.value() * 0.5),
    );
    h.click(mid1.x.value(), mid1.y.value());
    h.pump_until_idle(20);
    assert!(
        cap.opened_urls
            .lock()
            .iter()
            .any(|u| u.starts_with("https://birdeye.so/profile/")),
        "expected birdeye profile URL"
    );

    let open_ctx_at = |h: &mut WidgetHarness, pos: LogicalPoint| {
        h.headless.inject_input(
            h.win,
            InputKind::PointerDown {
                position: pos,
                button: PointerButton::Secondary,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_until_idle(40);
        assert!(widget_ref(h).view().is_context_menu_open());
    };

    open_ctx_at(&mut h, mid1);
    assert_contains_text(h.window(), "Open Transaction in Solscan");
    h.click_text("Open Transaction in Solscan");
    h.pump_until_idle(30);
    assert!(
        cap.opened_urls
            .lock()
            .iter()
            .any(|u| u == "https://solscan.io/tx/tx_sol_tx_1")
    );

    open_ctx_at(&mut h, mid);
    assert_contains_text(h.window(), "Open Transaction in Etherscan");
    h.click_text("Open Transaction in Etherscan");
    h.pump_until_idle(30);
    assert!(
        cap.opened_urls
            .lock()
            .iter()
            .any(|u| u == "https://etherscan.io/tx/tx_eth_tx_1")
    );

    open_ctx_at(&mut h, mid);
    h.click_text("Copy Tx Hash");
    h.pump_until_idle(30);
    assert!(cap.copied_texts.lock().iter().any(|c| c == "tx_eth_tx_1"));

    open_ctx_at(&mut h, mid);
    h.click_text("Open Token");
    h.pump_until_idle(30);
    assert!(
        cap.opened_urls
            .lock()
            .iter()
            .any(|u| u.contains("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"))
    );

    open_ctx_at(&mut h, mid);
    h.click_text("Filter by USDC");
    h.pump_until_idle(30);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);
    assert_contains_text(h.window(), "1");

    let row0_after_filter = widget_ref(&h).view().row_node(0).expect("filtered row0");
    let row0_after_rect = h.rect_of(row0_after_filter);
    let mid_filtered = LogicalPoint::new(
        px(row0_after_rect.origin.x.value() + row0_after_rect.size.width.value() * 0.5),
        px(row0_after_rect.origin.y.value() + row0_after_rect.size.height.value() * 0.5),
    );
    open_ctx_at(&mut h, mid_filtered);
    h.click_text("Clear All Filters");
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 2);

    open_ctx_at(&mut h, mid);
    h.click_text("Monitor Counterparty");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .eth_selections()
            .is_some_and(|s| s.len() == 2)
    });
    h.pump_until_idle(60);

    open_ctx_at(&mut h, mid);
    h.click_text("Set Wallet Alias");
    h.pump_until_idle(60);
    assert!(widget_ref(&h).dialog().is_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).dialog().is_open());

    let out_btn = widget_ref(&h)
        .view()
        .dir_button_node(DirectionFilter::Outgoing);
    h.click_node(out_btn);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);
    assert_not_contains_text(h.window(), "TreasuryETH");

    let all_btn = widget_ref(&h).view().dir_button_node(DirectionFilter::All);
    h.click_node(all_btn);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 2);

    let primary_mod = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    h.key_tap(KeyCode::KeyF, primary_mod);
    h.pump_until_idle(40);
    h.type_text("TreasuryETH");
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);

    open_ctx_at(&mut h, mid);
    h.click_text("Clear All Filters");
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 2);

    let win_root = widget_ref(&h).view().window_select_handle().root();
    h.click_node(win_root);
    h.pump_until_idle(60);
    h.click_text("15m");
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).config_ref().summary_window,
        SummaryWindow::M15
    );
    let win_root = widget_ref(&h).view().window_select_handle().root();
    h.click_node(win_root);
    h.pump_until_idle(60);
    h.click_text("24h");
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).config_ref().summary_window,
        SummaryWindow::H24
    );

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_filter_popup_open());

    let dust_sw = widget_ref(&h)
        .view()
        .filter_popover_dust_switch()
        .expect("dust switch");
    let sound_sw = widget_ref(&h)
        .view()
        .filter_popover_sound_switch()
        .expect("sound switch");
    let toast_sw = widget_ref(&h)
        .view()
        .filter_popover_toast_switch()
        .expect("toast switch");
    h.click_node(dust_sw);
    h.click_node(sound_sw);
    h.click_node(toast_sw);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).config_ref().hide_dust_spam);
    assert!(widget_ref(&h).config_ref().sound_enabled);
    assert!(widget_ref(&h).config_ref().toast_enabled);

    h.hover_node(dust_sw);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().hide_dust_spam);

    let min_usd_root = widget_ref(&h)
        .view()
        .filter_popover_min_usd_select()
        .expect("min usd select")
        .root();
    h.click_node(min_usd_root);
    h.pump_until_idle(60);
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let min_usd_100k_label = tr.text(MinUsdFilter::U100K.label_key());
    h.click_text(&min_usd_100k_label);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).config_ref().min_usd, MinUsdFilter::U100K);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);

    let eth_exp_root = widget_ref(&h)
        .view()
        .filter_popover_eth_exp_select()
        .expect("eth exp select")
        .root();
    h.click_node(eth_exp_root);
    h.pump_until_idle(60);
    h.click_text("Etherscan");
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).config_ref().eth_explorer,
        EthExplorer::Etherscan
    );

    let reset_btn = widget_ref(&h)
        .view()
        .filter_popover_reset_btn()
        .expect("reset btn");
    h.click_node(reset_btn);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).config_ref().min_usd, MinUsdFilter::All);
    assert!(!widget_ref(&h).config_ref().hide_dust_spam);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 2);

    h.hover_node(dust_sw);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).config_ref().hide_dust_spam);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_filter_popup_open());
}

#[test]
fn live_whale_fires_audio_cue_and_batched_toast() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let cfg = CryptoWalletsConfig {
        sound_enabled: true,
        min_audio_usd: 10_000.0,
        toast_enabled: true,
        min_toast_usd: 100_000.0,
        ..CryptoWalletsConfig::default()
    };
    let (mut h, cap) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&audio),
        cfg,
        Some("acct_alerts"),
        (1024.0, 640.0),
    );
    h.pump_until_idle(40);

    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "whale_1",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "500000",
            "USDC",
            Some(500_000.0),
            NOW_MS - 5_000,
        ),
    );
    wait_ready(&mut h, 1);
    assert!(!audio.recorded_cues().is_empty());

    h.pump_until(Duration::from_secs(3), |harness| {
        let _ = harness;
        !cap.toasts.lock().is_empty()
    });
    assert_eq!(cap.toasts.lock().len(), 1);
}

#[test]
fn absent_kytrix_data_source_degrades_gracefully_without_panicking() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoWalletsWidget>()
        .expect("register crypto_wallets");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(CryptoWalletsWidget::DESCRIPTOR.id.as_str()),
            config: Some(
                VersionedWidgetConfig::encode(&CryptoWalletsConfig::default())
                    .expect("encode config"),
            ),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("CryptoWalletsNoSource"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(960.0), px(640.0)),
        HeadlessBackend::Auto,
        |_, _, _| {},
    );
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).is_signed_in());
    assert_contains_text(h.window(), "You need to register or log in");
    h.run_standard_ui_gates();

    h.set_account(Some("acct_no_source"));
    h.pump_until_idle(60);
    assert!(widget_ref(&h).is_signed_in());
    assert_contains_text(h.window(), "not connected");
}

#[test]
fn headless_stress_500_burst_scroll_filter_search_resize_dialog_esc_unmount() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(10, 10)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(SOL_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_stress"),
        (960.0, 680.0),
    );
    h.pump_until_idle(60);

    for i in 0..50_usize {
        push_live(
            &hub,
            make_transfer(
                WalletChain::Ethereum,
                &format!("seed_{i}"),
                Some(ETH_OTHER),
                Some(ETH_WATCHED),
                "100",
                "USDC",
                Some(5_000.0),
                NOW_MS - (50 - i as i64) * 1_000,
            ),
        );
    }
    wait_ready(&mut h, 50);

    let slot_rect = h.rect_of(widget_ref(&h).view().stream_slot_node());
    let mid = LogicalPoint::new(
        px(slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5),
        px(slot_rect.origin.y.value() + slot_rect.size.height.value() * 0.5),
    );
    for _ in 0..6 {
        h.headless.inject_input(
            h.win,
            InputKind::Scroll {
                position: mid,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-120.0))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
    }
    assert!(widget_ref(&h).scroll_state().offset > 0);

    for batch in 0..5_usize {
        for j in 0..100_usize {
            let idx = batch * 100 + j;
            let is_sol = idx % 2 == 1;
            push_live(
                &hub,
                make_transfer(
                    if is_sol {
                        WalletChain::Solana
                    } else {
                        WalletChain::Ethereum
                    },
                    &format!("burst500_{idx}"),
                    Some(if is_sol { SOL_OTHER } else { ETH_OTHER }),
                    Some(if is_sol { SOL_WATCHED } else { ETH_WATCHED }),
                    if idx % 20 == 0 { "0.01" } else { "250" },
                    if is_sol { "SOL" } else { "USDC" },
                    Some(if idx % 20 == 0 {
                        0.01
                    } else if idx % 10 == 0 {
                        300_000.0
                    } else {
                        25_000.0
                    }),
                    NOW_MS + (idx as i64 + 1) * 100,
                ),
            );
        }
        let target = 50 + (batch + 1) * 100;
        h.pump_until(Duration::from_secs(3), |harness| {
            widget_ref(harness).engine().total_len() >= target
        });
    }
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).engine().total_len(), 550);
    assert!(widget_ref(&h).scroll_state().missed_live_count > 0);
    let missed = widget_ref(&h).scroll_state().missed_live_count;
    assert_contains_text(h.window(), &format!("Latest (+{missed})"));

    let jump_pill = widget_ref(&h).view().jump_pill_node();
    h.click_node(jump_pill);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).scroll_state().offset, 0);
    assert_eq!(widget_ref(&h).scroll_state().missed_live_count, 0);

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_filter_popup_open());

    let dust_sw = widget_ref(&h)
        .view()
        .filter_popover_dust_switch()
        .expect("dust switch");
    h.click_node(dust_sw);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).config_ref().hide_dust_spam);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 525);

    let min_usd_root = widget_ref(&h)
        .view()
        .filter_popover_min_usd_select()
        .expect("min usd")
        .root();
    h.click_node(min_usd_root);
    h.pump_until_idle(60);
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let u100k = tr.text(MinUsdFilter::U100K.label_key());
    h.click_text(&u100k);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 25);

    let reset_btn = widget_ref(&h)
        .view()
        .filter_popover_reset_btn()
        .expect("reset btn");
    h.click_node(reset_btn);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 550);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_filter_popup_open());

    let all_btn = widget_ref(&h).view().dir_button_node(DirectionFilter::All);
    h.click_node(all_btn);
    h.pump_until_idle(20);
    let primary_mod = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    h.key_tap(KeyCode::KeyF, primary_mod);
    h.pump_until_idle(30);
    h.type_text("SOL");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 250);

    let search_node = widget_ref(&h).view().search_input_node();
    h.click_node(search_node);
    for _ in 0..3 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 550);

    h.resize(420.0, 680.0);
    h.pump_until_idle(60);
    assert_no_visible_text_overlap(h.window());
    h.resize(960.0, 680.0);
    h.pump_until_idle(60);
    assert_no_visible_text_overlap(h.window());
    h.resize(420.0, 680.0);
    h.pump_until_idle(60);
    assert_no_visible_text_overlap(h.window());

    let manage_btn = widget_ref(&h).view().manage_btn_node();
    h.click_node(manage_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).dialog().is_open());

    let addr_node = widget_ref(&h)
        .dialog()
        .address_input_node()
        .expect("address input");
    h.click_node(addr_node);
    let multi = format!("{ETH_UPPER},{SOL_OTHER},bad_addr,{ETH_UPPER},");
    h.type_text(&multi);
    h.pump_until_idle(20);
    let add_btn = widget_ref(&h).dialog().add_btn_node().expect("add btn");
    h.click_node(add_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .batch_tally()
            .is_some_and(|t| !t.active && t.added == 2)
    });
    h.pump_until_idle(40);
    let tally = widget_ref(&h).batch_tally().expect("tally");
    assert_eq!(tally.added, 2);
    assert_eq!(tally.skipped, 1);
    assert_eq!(tally.invalid, 1);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).dialog().is_open());

    let dom_before_unmount = h.dom_nodes().len();
    let (win, reactive) = h.headless.window_and_reactive_mut(h.win).expect("window");
    let ws_res = h
        .manager
        .add_workspace("StressUnmounted", win, reactive, &h.registry, &h.host);
    assert!(ws_res.is_ok());
    h.pump_until_idle(40);
    assert!(
        h.manager
            .stage()
            .pane_widget_ref::<CryptoWalletsWidget>(&h.primary_pane)
            .is_none()
    );
    assert!(!h.window().has_open_popups());
    assert!(h.dom_nodes().len() < dom_before_unmount);
}

#[test]
fn min_size_320x220_and_ctrl_f_after_popover_escape() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_min"),
        (320.0, 220.0),
    );
    h.pump_until_idle(60);
    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "min_tx_1",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "100",
            "USDC",
            Some(5_000.0),
            NOW_MS,
        ),
    );
    wait_ready(&mut h, 1);
    assert_no_visible_text_overlap(h.window());
    h.run_standard_ui_gates();

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().is_filter_popup_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().is_filter_popup_open());

    let primary_mod = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    h.key_tap(KeyCode::KeyF, primary_mod);
    h.pump_until_idle(30);
    h.type_text("NOMATCH");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 0);
}

#[test]
fn manage_dialog_multiline_newline_paste_parses_addresses() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_multiline"),
        (960.0, 640.0),
    );
    h.pump_until_idle(40);

    let manage_btn = widget_ref(&h).view().manage_btn_node();
    h.click_node(manage_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).dialog().is_open());

    let addr_node = widget_ref(&h)
        .dialog()
        .address_input_node()
        .expect("address input");
    h.click_node(addr_node);
    let multiline = format!("{ETH_UPPER}\r\n{SOL_WATCHED}\n{ETH_OTHER}");
    h.headless.ime_commit(h.win, &multiline, None);
    h.pump_frame(16.6);
    h.pump_until_idle(20);
    let add_btn = widget_ref(&h).dialog().add_btn_node().expect("add btn");
    h.click_node(add_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .batch_tally()
            .is_some_and(|t| !t.active && (t.added + t.invalid + t.failed) > 0)
    });
    h.pump_until_idle(40);
    let tally = widget_ref(&h).batch_tally().expect("tally");
    assert_eq!(tally.added, 3);
    assert_eq!(tally.invalid, 0);
}

#[test]
fn dual_chain_out_of_order_burst_preserves_scroll_anchor_and_missed_count() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(SOL_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_scroll_drift"),
        (960.0, 640.0),
    );
    h.pump_until_idle(40);

    for i in 0..50_usize {
        push_live(
            &hub,
            make_transfer(
                WalletChain::Ethereum,
                &format!("seed_s_{i}"),
                Some(ETH_OTHER),
                Some(ETH_WATCHED),
                "100",
                "USDC",
                Some(1_000.0),
                NOW_MS - (50 - i as i64) * 1_000,
            ),
        );
    }
    wait_ready(&mut h, 50);

    let slot_rect = h.rect_of(widget_ref(&h).view().stream_slot_node());
    let mid = LogicalPoint::new(
        px(slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5),
        px(slot_rect.origin.y.value() + slot_rect.size.height.value() * 0.5),
    );
    for _ in 0..3 {
        h.headless.inject_input(
            h.win,
            InputKind::Scroll {
                position: mid,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-120.0))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
    }
    let offset_before = widget_ref(&h).scroll_state().offset;
    assert!(offset_before >= 5);
    let anchored_id = widget_ref(&h)
        .engine()
        .filtered_meta(offset_before)
        .expect("anchored row")
        .id;

    push_live(
        &hub,
        make_transfer(
            WalletChain::Solana,
            "sol_newer",
            Some(SOL_OTHER),
            Some(SOL_WATCHED),
            "10",
            "SOL",
            Some(2_000.0),
            NOW_MS + 10_000,
        ),
    );
    wait_ready(&mut h, 51);
    assert_eq!(widget_ref(&h).scroll_state().offset, offset_before + 1);
    assert_eq!(widget_ref(&h).scroll_state().missed_live_count, 1);

    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "eth_slightly_older",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "200",
            "USDC",
            Some(2_000.0),
            NOW_MS + 5_000,
        ),
    );
    wait_ready(&mut h, 52);

    let offset_after = widget_ref(&h).scroll_state().offset;
    assert_eq!(offset_after, offset_before + 2);
    assert_eq!(widget_ref(&h).scroll_state().missed_live_count, 2);
    assert_eq!(
        widget_ref(&h)
            .engine()
            .filtered_meta(offset_after)
            .expect("still anchored")
            .id,
        anchored_id
    );
}

#[test]
fn filter_button_square_when_zero_expands_with_count_and_restores() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: SmolStr::new_static(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_filter_btn"),
        (960.0, 640.0),
    );
    h.pump_until_idle(60);
    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "fb_tx_1",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "100",
            "USDC",
            Some(5_000.0),
            NOW_MS,
        ),
    );
    wait_ready(&mut h, 1);

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    let filter_count = widget_ref(&h).view().filter_count_node();
    assert!(h.window().is_alive(filter_count));
    let r0 = h.rect_of(filter_btn);
    assert!((r0.size.width.value() - 24.0).abs() < 0.5);
    assert!((r0.size.height.value() - 24.0).abs() < 0.5);

    h.click_node(filter_btn);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).view().is_filter_popup_open());

    let dust_sw = widget_ref(&h)
        .view()
        .filter_popover_dust_switch()
        .expect("dust switch");
    h.click_node(dust_sw);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    assert_contains_text(h.window(), "1");
    let r1 = h.rect_of(filter_btn);
    assert!(r1.size.width.value() > 24.0);
    assert!((r1.size.height.value() - 24.0).abs() < 0.5);

    let min_usd_root = widget_ref(&h)
        .view()
        .filter_popover_min_usd_select()
        .expect("min usd")
        .root();
    h.click_node(min_usd_root);
    h.pump_until_idle(80);
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let u100k = tr.text(MinUsdFilter::U100K.label_key());
    h.click_text(&u100k);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 2);
    assert_contains_text(h.window(), "2");
    let r2 = h.rect_of(filter_btn);
    assert!(r2.size.width.value() >= r1.size.width.value());
    assert!((r2.size.height.value() - 24.0).abs() < 0.5);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(80);
    assert!(!widget_ref(&h).view().is_filter_popup_open());
    h.resize(320.0, 220.0);
    h.pump_until_idle(80);
    assert_no_visible_text_overlap(h.window());
    let r_narrow = h.rect_of(filter_btn);
    assert!(r_narrow.size.width.value() > 24.0);
    assert!((r_narrow.size.height.value() - 24.0).abs() < 0.5);

    h.resize(960.0, 640.0);
    h.pump_until_idle(80);
    h.click_node(filter_btn);
    h.pump_until_idle(80);
    let reset_btn = widget_ref(&h)
        .view()
        .filter_popover_reset_btn()
        .expect("reset btn");
    h.click_node(reset_btn);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    let r_restored = h.rect_of(filter_btn);
    assert!((r_restored.size.width.value() - 24.0).abs() < 0.5);
    assert!((r_restored.size.height.value() - 24.0).abs() < 0.5);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).view().filter_btn_node(), filter_btn);
    assert_eq!(widget_ref(&h).view().filter_count_node(), filter_count);
}
