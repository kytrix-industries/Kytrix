use std::{sync::Arc, time::Duration};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::{
    address::WalletAddress,
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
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
    controls::{feedback::ToastItem, icon::IconName},
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme,
    tree::FocusPolicy,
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
        ChainFilter, CryptoWalletsConfig, DirectionFilter, EthExplorer, MinUsdFilter, SolExplorer,
        SummaryWindow,
    },
    sound::CRYPTO_WALLETS_SOUND_CUES,
    view::{
        TOOLBAR_GAP_PX, TOOLBAR_HYSTERESIS_PX, TOOLBAR_PAD_X_PX, TOOLBAR_SEARCH_MIN_WIDTH_PX,
        ToolbarOverflowStage, ToolbarWidthMetrics,
    },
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

fn eth_addr(raw: &str) -> WalletAddress {
    WalletAddress::parse_evm_case_insensitive(raw).expect("eth addr")
}

fn sol_addr(raw: &str) -> WalletAddress {
    WalletAddress::parse_solana(raw).expect("sol addr")
}

fn chain_addr(chain: WalletChain, raw: &str) -> WalletAddress {
    match chain {
        WalletChain::Ethereum => eth_addr(raw),
        WalletChain::Solana => sol_addr(raw),
    }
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
        from_address: from.map(|a| chain_addr(chain, a)),
        to_address: to.map(|a| chain_addr(chain, a)),
        token_symbol: SmolStr::new(symbol),
        token_address: Some(match chain {
            WalletChain::Ethereum => eth_addr("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"),
            WalletChain::Solana => sol_addr(SOL_OTHER),
        }),
        token_decimals: Some(6),
        amount: parse_decimal(amount).expect("amount"),
        usd_value: usd_value.map(|v| Decimal::try_from(v).expect("usd")),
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
                address: eth_addr(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: sol_addr(SOL_WATCHED),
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
                address: sol_addr(SOL_WATCHED),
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
    h_partial_sol.pump_until(Duration::from_secs(3), |_| {
        hub.state
            .read()
            .sol_producers
            .iter()
            .any(|p| !p.is_closed())
    });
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
                address: eth_addr(ETH_WATCHED),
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
    h_partial_eth.pump_until(Duration::from_secs(3), |_| {
        hub.state
            .read()
            .eth_producers
            .iter()
            .any(|p| !p.is_closed())
    });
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
    let row0_rect = h.visual_rect_of(row0);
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
    assert!(hc_rect.origin.x.value() >= 8.0);
    assert!(hc_rect.origin.y.value() >= 8.0);
    assert!(hc_rect.origin.x.value() + hc_rect.size.width.value() <= 1280.0 - 8.0);
    assert!(hc_rect.origin.y.value() + hc_rect.size.height.value() <= 760.0 - 8.0);
    assert!((hc_rect.origin.x.value() - (mid.x.value() + 12.0)).abs() <= 1.0);
    assert!((hc_rect.origin.y.value() - mid.y.value()).abs() <= 1.0);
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
    let row1_rect = h.visual_rect_of(row1);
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
    let row0_after_rect = h.visual_rect_of(row0_after_filter);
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

    let search_node = widget_ref(&h).view().search_input_node();
    h.click_node(search_node);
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
    assert!(
        widget_ref(&h)
            .view()
            .reminder_popover_sound_switch()
            .is_none()
    );
    assert!(
        widget_ref(&h)
            .view()
            .reminder_popover_toast_switch()
            .is_none()
    );
    assert_not_contains_text(h.window(), "Sound alerts");
    assert_not_contains_text(h.window(), "Min sound");
    assert_not_contains_text(h.window(), "Toast notifications");
    assert_not_contains_text(h.window(), "Min toast");
    h.click_node(dust_sw);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).config_ref().hide_dust_spam);
    assert!(!widget_ref(&h).config_ref().sound_enabled);
    assert!(!widget_ref(&h).config_ref().toast_enabled);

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
                address: eth_addr(ETH_WATCHED),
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
                address: eth_addr(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: sol_addr(SOL_WATCHED),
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
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(120.0))),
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
    let search_node = widget_ref(&h).view().search_input_node();
    h.click_node(search_node);
    h.pump_until_idle(30);
    h.type_text("SOL");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 250);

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
                address: eth_addr(ETH_WATCHED),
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
    assert!(
        !widget_ref(&h)
            .view()
            .toolbar_overflow_stage()
            .shows_search()
    );
    assert!(!dom_node_of(&h, widget_ref(&h).view().search_wrap_node()).visible);
    h.run_standard_ui_gates();
    h.resize(320.0, 220.0);
    h.pump_until_idle(60);

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().is_filter_popup_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().is_filter_popup_open());

    let search_wrap = widget_ref(&h).view().search_wrap_node();
    let search_input = widget_ref(&h).view().search_input_node();
    assert!(
        !widget_ref(&h)
            .view()
            .toolbar_overflow_stage()
            .shows_search()
    );
    assert!(!dom_node_of(&h, search_wrap).visible);

    let primary_mod = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    h.key_tap(KeyCode::KeyF, primary_mod);
    h.pump_until_idle(30);
    h.type_text("NOMATCH");
    h.pump_until_idle(40);
    assert_ne!(h.window().focused_node(), Some(search_input));
    assert_eq!(h.window().editor_text(search_input).as_deref(), Some(""));
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);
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
                address: eth_addr(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: sol_addr(SOL_WATCHED),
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
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(120.0))),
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
                address: eth_addr(ETH_WATCHED),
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

fn dom_node_of(h: &WidgetHarness, id: ui::tree::NodeId) -> ui::headless::DomDumpNode {
    h.dom_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .expect("dom node")
}

fn button_icon_name(h: &WidgetHarness, btn_root: ui::tree::NodeId) -> Option<IconName> {
    let win = h.window();
    win.children(btn_root).into_iter().find_map(|child| {
        win.image_content(child)
            .and_then(|ic| IconName::from_resource_id(ic.resource_id))
    })
}

fn measure_toolbar_metrics(h: &WidgetHarness) -> (ToolbarWidthMetrics, f32) {
    let view = widget_ref(h).view();
    let row_w = h.rect_of(view.toolbar_row_node()).size.width.value();
    let avail_w = (row_w - 2.0 * TOOLBAR_PAD_X_PX).max(0.0);
    let win_w = h.window().viewport().width.value();
    let chrome_delta = (win_w - avail_w).max(0.0);
    let metrics = ToolbarWidthMetrics {
        manage_w: h.rect_of(view.manage_btn_node()).size.width.value(),
        dir_seg_w: h.rect_of(view.dir_seg_slot_node()).size.width.value(),
        chain_w: h.rect_of(view.chain_select_slot_node()).size.width.value(),
        filter_w: h.rect_of(view.filter_btn_node()).size.width.value(),
        reminder_w: h.rect_of(view.reminder_btn_node()).size.width.value(),
    };
    (metrics, chrome_delta)
}

fn toolbar_thresholds(m: ToolbarWidthMetrics) -> (f32, f32, f32) {
    let t_no_dir = m.manage_w + m.chain_w + m.filter_w + m.reminder_w + 3.0 * TOOLBAR_GAP_PX;
    let t_no_search =
        m.manage_w + m.dir_seg_w + m.chain_w + m.filter_w + m.reminder_w + 4.0 * TOOLBAR_GAP_PX;
    let t_full = t_no_search + TOOLBAR_SEARCH_MIN_WIDTH_PX + TOOLBAR_GAP_PX;
    (t_full, t_no_search, t_no_dir)
}

#[test]
fn toolbar_structure_header_empty_manage_leftmost_reminder_rightmost() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        None,
        (1000.0, 640.0),
    );
    h.pump_until_idle(60);

    let header_slot = widget_ref(&h).view().header_slot_node();
    assert!(h.window().children(header_slot).is_empty());

    let manage_btn = widget_ref(&h).view().manage_btn_node();
    let reminder_btn = widget_ref(&h).view().reminder_btn_node();
    assert_eq!(h.window().focus_policy(manage_btn), FocusPolicy::None);
    h.click_node(manage_btn);
    h.pump_until_idle(30);
    assert!(!widget_ref(&h).dialog().is_open());

    assert_eq!(
        button_icon_name(&h, reminder_btn),
        Some(IconName::BellSlash)
    );
    assert_eq!(
        dom_node_of(&h, reminder_btn).a11y_toggled,
        Some(accesskit::Toggled::False)
    );
    assert_eq!(h.window().tooltip(reminder_btn), Some("Alerts"));
    assert_eq!(h.window().a11y_label(reminder_btn), Some("Alerts"));
    assert_eq!(h.window().tooltip(manage_btn), Some("Manage"));

    let search_input = widget_ref(&h).view().search_input_node();
    let placeholder = h
        .window()
        .editor(search_input)
        .expect("search editor")
        .placeholder
        .clone();
    assert!(!placeholder.contains("Ctrl+F"));

    h.set_account(Some("acct_toolbar_struct"));
    h.pump_until_idle(60);
    assert_eq!(h.window().focus_policy(manage_btn), FocusPolicy::TabStop);

    let view = widget_ref(&h).view();
    let toolbar_row = view.toolbar_row_node();
    let dir_slot = view.dir_seg_slot_node();
    let chain_slot = view.chain_select_slot_node();
    let search_wrap = view.search_wrap_node();
    let filter_btn = view.filter_btn_node();

    let manage_r = h.rect_of(manage_btn);
    let dir_r = h.rect_of(dir_slot);
    let chain_r = h.rect_of(chain_slot);
    let search_r = h.rect_of(search_wrap);
    let filter_r = h.rect_of(filter_btn);
    let reminder_r = h.rect_of(reminder_btn);
    let row_r = h.rect_of(toolbar_row);

    assert!((manage_r.size.width.value() - 24.0).abs() < 0.5);
    assert!((manage_r.size.height.value() - 24.0).abs() < 0.5);
    assert!((reminder_r.size.width.value() - 24.0).abs() < 0.5);
    assert!((reminder_r.size.height.value() - 24.0).abs() < 0.5);

    assert!(manage_r.origin.x.value() < dir_r.origin.x.value());
    assert!(dir_r.origin.x.value() < chain_r.origin.x.value());
    assert!(chain_r.origin.x.value() < search_r.origin.x.value());
    assert!(search_r.origin.x.value() < filter_r.origin.x.value());
    assert!(filter_r.origin.x.value() < reminder_r.origin.x.value());
    assert!((manage_r.origin.y.value() - reminder_r.origin.y.value()).abs() < 1.0);
    assert!(manage_r.origin.x.value() >= row_r.origin.x.value());
    assert!(
        reminder_r.origin.x.value() + reminder_r.size.width.value()
            <= row_r.origin.x.value() + row_r.size.width.value() + 0.5
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert!(h.window().children(header_slot).is_empty());
    assert_eq!(h.window().tooltip(reminder_btn), Some("提醒"));
    assert_eq!(h.window().a11y_label(reminder_btn), Some("提醒"));

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(40);
    assert!(h.window().children(header_slot).is_empty());

    h.set_language(Locale::En);
    h.pump_until_idle(40);
    assert!(h.window().children(header_slot).is_empty());
}

#[test]
fn reminder_popover_dual_switches_icon_state_disabled_coupling_and_mutual_exclusion() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: eth_addr(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_reminder"),
        (1000.0, 640.0),
    );
    h.pump_until_idle(40);
    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "rem_tx_1",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "500",
            "USDC",
            Some(5_000.0),
            NOW_MS,
        ),
    );
    wait_ready(&mut h, 1);

    let manage_btn = widget_ref(&h).view().manage_btn_node();
    let filter_btn = widget_ref(&h).view().filter_btn_node();
    let reminder_btn = widget_ref(&h).view().reminder_btn_node();
    let neutral_bg = h
        .window()
        .visual_style(manage_btn)
        .expect("manage style")
        .background;

    h.click_node(reminder_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_reminder_popup_open());
    assert_eq!(dom_node_of(&h, reminder_btn).a11y_expanded, Some(true));

    let pop_root = widget_ref(&h)
        .view()
        .active_popup_root()
        .expect("reminder popover root");
    assert_eq!(h.window().children(pop_root).len(), 5);
    assert_contains_text(h.window(), "Alerts");
    assert_contains_text(h.window(), "Sound alerts");
    assert_contains_text(h.window(), "Min sound (USD)");
    assert_contains_text(h.window(), "Toast notifications");
    assert_contains_text(h.window(), "Min toast (USD)");
    assert_not_contains_text(h.window(), "Reset all");
    assert_no_visible_text_overlap(h.window());

    let sound_sw = widget_ref(&h)
        .view()
        .reminder_popover_sound_switch()
        .expect("sound switch");
    let toast_sw = widget_ref(&h)
        .view()
        .reminder_popover_toast_switch()
        .expect("toast switch");
    let sound_in = widget_ref(&h)
        .view()
        .reminder_popover_sound_min_input()
        .expect("sound min input");
    let toast_in = widget_ref(&h)
        .view()
        .reminder_popover_toast_min_input()
        .expect("toast min input");

    assert!(sound_in.disabled());
    assert!(toast_in.disabled());
    assert_eq!(
        button_icon_name(&h, reminder_btn),
        Some(IconName::BellSlash)
    );
    assert_eq!(
        dom_node_of(&h, reminder_btn).a11y_toggled,
        Some(accesskit::Toggled::False)
    );

    let init_min_audio = widget_ref(&h).config_ref().min_audio_usd;
    h.click_node(sound_in.text_node());
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(30);
    assert_ne!(h.window().focused_node(), Some(sound_in.text_node()));
    assert!((widget_ref(&h).config_ref().min_audio_usd - init_min_audio).abs() < 1e-6);

    h.click_node(sound_sw);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).config_ref().sound_enabled);
    assert!(!widget_ref(&h).config_ref().toast_enabled);
    assert_eq!(button_icon_name(&h, reminder_btn), Some(IconName::Bell));
    assert_eq!(
        dom_node_of(&h, reminder_btn).a11y_toggled,
        Some(accesskit::Toggled::True)
    );
    assert_eq!(
        h.window()
            .visual_style(reminder_btn)
            .expect("reminder style")
            .background,
        neutral_bg
    );

    let sound_in = widget_ref(&h)
        .view()
        .reminder_popover_sound_min_input()
        .expect("sound min input");
    let toast_in = widget_ref(&h)
        .view()
        .reminder_popover_toast_min_input()
        .expect("toast min input");
    assert!(!sound_in.disabled());
    assert!(toast_in.disabled());

    h.click_node(sound_in.text_node());
    h.pump_until_idle(20);
    assert_eq!(h.window().focused_node(), Some(sound_in.text_node()));
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(30);
    assert!((widget_ref(&h).config_ref().min_audio_usd - (init_min_audio + 1_000.0)).abs() < 1e-6);

    h.click_node(sound_sw);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).config_ref().sound_enabled);
    let sound_in = widget_ref(&h)
        .view()
        .reminder_popover_sound_min_input()
        .expect("sound min input");
    assert!(sound_in.disabled());
    assert_ne!(h.window().focused_node(), Some(sound_in.text_node()));
    assert_eq!(
        button_icon_name(&h, reminder_btn),
        Some(IconName::BellSlash)
    );
    assert_eq!(
        dom_node_of(&h, reminder_btn).a11y_toggled,
        Some(accesskit::Toggled::False)
    );

    let init_min_toast = widget_ref(&h).config_ref().min_toast_usd;
    h.click_node(toast_sw);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).config_ref().toast_enabled);
    assert_eq!(button_icon_name(&h, reminder_btn), Some(IconName::Bell));
    let toast_in = widget_ref(&h)
        .view()
        .reminder_popover_toast_min_input()
        .expect("toast min input");
    assert!(!toast_in.disabled());
    h.click_node(toast_in.text_node());
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(30);
    assert!((widget_ref(&h).config_ref().min_toast_usd - (init_min_toast + 10_000.0)).abs() < 1e-6);

    h.click_node(sound_sw);
    h.pump_until_idle(80);
    assert_eq!(button_icon_name(&h, reminder_btn), Some(IconName::Bell));
    h.click_node(toast_sw);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).config_ref().sound_enabled);
    assert!(!widget_ref(&h).config_ref().toast_enabled);
    assert_eq!(button_icon_name(&h, reminder_btn), Some(IconName::Bell));
    h.click_node(sound_sw);
    h.pump_until_idle(80);
    assert_eq!(
        button_icon_name(&h, reminder_btn),
        Some(IconName::BellSlash)
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    h.click_node(reminder_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_reminder_popup_open());
    assert_contains_text(h.window(), "声音提醒");
    assert_contains_text(h.window(), "弹窗通知");
    assert_no_visible_text_overlap(h.window());

    h.set_language(Locale::En);
    h.pump_until_idle(60);
    h.click_node(reminder_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_reminder_popup_open());

    h.click_node(filter_btn);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_reminder_popup_open());
    assert_eq!(dom_node_of(&h, reminder_btn).a11y_expanded, Some(false));
    h.click_node(filter_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_filter_popup_open());

    h.click_node(reminder_btn);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_filter_popup_open());
    h.click_node(reminder_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_reminder_popup_open());

    let r0 = h.visual_rect_of(widget_ref(&h).view().row_node(0).expect("row0"));
    let r0_pos = LogicalPoint::new(
        px(r0.origin.x.value() + r0.size.width.value() * 0.5),
        px(r0.origin.y.value() + r0.size.height.value() * 0.5),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: r0_pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_reminder_popup_open());
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: r0_pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_context_menu_open());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_context_menu_open());
    assert_eq!(dom_node_of(&h, reminder_btn).a11y_expanded, Some(false));
}

#[test]
fn toolbar_progressive_overflow_hiding_priority_hysteresis_and_state_preservation() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: eth_addr(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: sol_addr(SOL_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_overflow"),
        (960.0, 640.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        let st = hub.state.read();
        !st.eth_producers.is_empty() && !st.sol_producers.is_empty()
    });
    h.pump_until_idle(40);
    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "ov_eth",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "500",
            "USDC",
            Some(5_000.0),
            NOW_MS,
        ),
    );
    push_live(
        &hub,
        make_transfer(
            WalletChain::Solana,
            "ov_sol",
            Some(SOL_WATCHED),
            Some(SOL_OTHER),
            "10",
            "SOL",
            Some(2_000.0),
            NOW_MS - 1_000,
        ),
    );
    wait_ready(&mut h, 2);

    let in_btn = widget_ref(&h)
        .view()
        .dir_button_node(DirectionFilter::Incoming);
    h.click_node(in_btn);
    h.pump_until_idle(40);
    let chain_root = widget_ref(&h).view().chain_select_node();
    h.click_node(chain_root);
    h.pump_until_idle(40);
    h.click_text("ETH");
    h.pump_until_idle(40);

    let search_input = widget_ref(&h).view().search_input_node();
    h.click_node(search_input);
    h.type_text("USDC");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);
    assert_eq!(
        widget_ref(&h).config_ref().direction_filter,
        DirectionFilter::Incoming
    );
    assert_eq!(
        widget_ref(&h).config_ref().chain_filter,
        ChainFilter::Ethereum
    );

    for locale in [Locale::En, Locale::ZhCn] {
        h.set_language(locale);
        h.resize(960.0, 640.0);
        h.pump_until_idle(60);

        let view = widget_ref(&h).view();
        let manage_btn = view.manage_btn_node();
        let dir_slot = view.dir_seg_slot_node();
        let chain_slot = view.chain_select_slot_node();
        let search_wrap = view.search_wrap_node();
        let filter_btn = view.filter_btn_node();
        let reminder_btn = view.reminder_btn_node();

        assert_eq!(view.toolbar_overflow_stage(), ToolbarOverflowStage::Full);
        assert!(dom_node_of(&h, search_wrap).visible);
        assert!(dom_node_of(&h, dir_slot).visible);
        assert!(dom_node_of(&h, chain_slot).visible);

        let (metrics, chrome_delta) = measure_toolbar_metrics(&h);
        let (_t_full, t_no_search, t_no_dir) = toolbar_thresholds(metrics);

        let hide_search_w = ((t_no_search + t_full_gap_mid(metrics)) * 0.5 + chrome_delta).round();
        let hide_dir_w = ((t_no_dir + t_no_search) * 0.5 + chrome_delta).round();
        let compact_w = ((t_no_dir - 24.0).max(110.0) + chrome_delta).round();

        h.click_node(search_input);
        h.pump_until_idle(20);
        assert_eq!(h.window().focused_node(), Some(search_input));

        h.resize(hide_search_w, 640.0);
        h.pump_until_idle(60);
        assert_eq!(
            widget_ref(&h).view().toolbar_overflow_stage(),
            ToolbarOverflowStage::HideSearch
        );
        assert!(!dom_node_of(&h, search_wrap).visible);
        assert!(dom_node_of(&h, dir_slot).visible);
        assert!(dom_node_of(&h, chain_slot).visible);
        assert!(dom_node_of(&h, manage_btn).visible);
        assert!(dom_node_of(&h, filter_btn).visible);
        assert!(dom_node_of(&h, reminder_btn).visible);
        assert_ne!(h.window().focused_node(), Some(search_input));
        assert_eq!(
            h.window().editor_text(search_input).as_deref(),
            Some("USDC")
        );
        assert_eq!(widget_ref(&h).engine().filtered_len(), 1);
        assert_no_visible_text_overlap(h.window());

        h.resize(hide_dir_w, 640.0);
        h.pump_until_idle(60);
        assert_eq!(
            widget_ref(&h).view().toolbar_overflow_stage(),
            ToolbarOverflowStage::HideSearchAndDir
        );
        assert!(!dom_node_of(&h, search_wrap).visible);
        assert!(!dom_node_of(&h, dir_slot).visible);
        assert!(dom_node_of(&h, chain_slot).visible);
        assert!(dom_node_of(&h, manage_btn).visible);
        assert!(dom_node_of(&h, filter_btn).visible);
        assert!(dom_node_of(&h, reminder_btn).visible);
        assert_eq!(
            widget_ref(&h).config_ref().direction_filter,
            DirectionFilter::Incoming
        );
        assert_no_visible_text_overlap(h.window());

        h.resize(compact_w, 640.0);
        h.pump_until_idle(60);
        assert_eq!(
            widget_ref(&h).view().toolbar_overflow_stage(),
            ToolbarOverflowStage::CompactIconsOnly
        );
        assert!(!dom_node_of(&h, search_wrap).visible);
        assert!(!dom_node_of(&h, dir_slot).visible);
        assert!(!dom_node_of(&h, chain_slot).visible);
        assert!(dom_node_of(&h, manage_btn).visible);
        assert!(dom_node_of(&h, filter_btn).visible);
        assert!(dom_node_of(&h, reminder_btn).visible);
        assert_eq!(
            widget_ref(&h).config_ref().chain_filter,
            ChainFilter::Ethereum
        );
        assert_no_visible_text_overlap(h.window());

        let hyst_w = t_no_dir + TOOLBAR_HYSTERESIS_PX * 0.5 + chrome_delta;
        h.resize(hyst_w, 640.0);
        h.pump_until_idle(60);
        assert_eq!(
            widget_ref(&h).view().toolbar_overflow_stage(),
            ToolbarOverflowStage::CompactIconsOnly
        );

        h.resize(hide_dir_w, 640.0);
        h.pump_until_idle(60);
        assert_eq!(
            widget_ref(&h).view().toolbar_overflow_stage(),
            ToolbarOverflowStage::HideSearchAndDir
        );

        h.resize(hide_search_w, 640.0);
        h.pump_until_idle(60);
        assert_eq!(
            widget_ref(&h).view().toolbar_overflow_stage(),
            ToolbarOverflowStage::HideSearch
        );

        h.resize(960.0, 640.0);
        h.pump_until_idle(60);
        assert_eq!(
            widget_ref(&h).view().toolbar_overflow_stage(),
            ToolbarOverflowStage::Full
        );
        assert!(dom_node_of(&h, search_wrap).visible);
        assert_eq!(
            h.window().editor_text(search_input).as_deref(),
            Some("USDC")
        );
        assert_eq!(widget_ref(&h).engine().filtered_len(), 1);
        assert_no_visible_text_overlap(h.window());
    }
}

fn t_full_gap_mid(m: ToolbarWidthMetrics) -> f32 {
    let (t_full, _, _) = toolbar_thresholds(m);
    t_full
}

#[test]
fn reminder_popover_focus_blur_on_switch_off_and_numeric_edge_inputs() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    let (audio, _) = make_audio();
    let cfg = CryptoWalletsConfig {
        sound_enabled: true,
        min_audio_usd: 5_000.0,
        toast_enabled: true,
        min_toast_usd: 50_000.0,
        ..CryptoWalletsConfig::default()
    };
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        cfg,
        Some("acct_rem_focus"),
        (960.0, 640.0),
    );
    h.pump_until_idle(40);

    let reminder_btn = widget_ref(&h).view().reminder_btn_node();
    h.click_node(reminder_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_reminder_popup_open());

    let sound_sw = widget_ref(&h)
        .view()
        .reminder_popover_sound_switch()
        .expect("sound switch");
    let toast_sw = widget_ref(&h)
        .view()
        .reminder_popover_toast_switch()
        .expect("toast switch");
    let sound_in = widget_ref(&h)
        .view()
        .reminder_popover_sound_min_input()
        .expect("sound min input");
    assert!(!sound_in.disabled());
    assert!(
        !widget_ref(&h)
            .view()
            .reminder_popover_toast_min_input()
            .expect("toast min input")
            .disabled()
    );

    h.click_node(sound_in.text_node());
    h.pump_until_idle(20);
    assert_eq!(h.window().focused_node(), Some(sound_in.text_node()));

    h.click_node(toast_sw);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).config_ref().toast_enabled);
    assert_eq!(h.window().focused_node(), Some(toast_sw));
    assert!(
        widget_ref(&h)
            .view()
            .reminder_popover_toast_min_input()
            .expect("toast min input")
            .disabled()
    );

    h.click_node(sound_in.text_node());
    h.pump_until_idle(20);
    assert_eq!(h.window().focused_node(), Some(sound_in.text_node()));
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(30);
    assert!((widget_ref(&h).config_ref().min_audio_usd - 6_000.0).abs() < 1e-6);

    h.click_node(sound_sw);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).config_ref().sound_enabled);
    let sound_in = widget_ref(&h)
        .view()
        .reminder_popover_sound_min_input()
        .expect("sound min input");
    assert!(sound_in.disabled());
    assert_ne!(h.window().focused_node(), Some(sound_in.text_node()));
    assert_eq!(
        button_icon_name(&h, reminder_btn),
        Some(IconName::BellSlash)
    );

    h.click_node(sound_in.text_node());
    h.pump_until_idle(20);
    assert_ne!(h.window().focused_node(), Some(sound_in.text_node()));

    h.click_node(toast_sw);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).config_ref().toast_enabled);
    let toast_in = widget_ref(&h)
        .view()
        .reminder_popover_toast_min_input()
        .expect("toast min input");
    assert!(!toast_in.disabled());
    assert_eq!(button_icon_name(&h, reminder_btn), Some(IconName::Bell));

    h.click_node(toast_in.text_node());
    h.pump_until_idle(20);
    assert_eq!(h.window().focused_node(), Some(toast_in.text_node()));
    h.key_tap(KeyCode::End, Modifiers::empty());
    for _ in 0..8 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.pump_until_idle(20);
    let before_invalid = widget_ref(&h).config_ref().min_toast_usd;
    h.type_text("-100");
    h.pump_until_idle(40);
    assert!((widget_ref(&h).config_ref().min_toast_usd - before_invalid).abs() < 1e-6);

    h.key_tap(KeyCode::End, Modifiers::empty());
    for _ in 0..8 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.type_text("abc");
    h.pump_until_idle(40);
    assert!((widget_ref(&h).config_ref().min_toast_usd - before_invalid).abs() < 1e-6);

    h.key_tap(KeyCode::End, Modifiers::empty());
    for _ in 0..8 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.type_text("25000");
    h.pump_until_idle(40);
    assert!((widget_ref(&h).config_ref().min_toast_usd - 25_000.0).abs() < 1e-6);
    assert_eq!(h.window().focused_node(), Some(toast_in.text_node()));

    h.key_tap(KeyCode::End, Modifiers::empty());
    for _ in 0..8 {
        h.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    h.type_text("0");
    h.pump_until_idle(40);
    assert!((widget_ref(&h).config_ref().min_toast_usd - 0.0).abs() < 1e-6);

    h.click_node(toast_sw);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).config_ref().toast_enabled);
    assert_ne!(h.window().focused_node(), Some(toast_in.text_node()));
    assert!(
        widget_ref(&h)
            .view()
            .reminder_popover_toast_min_input()
            .expect("toast min input")
            .disabled()
    );
}

#[test]
fn chain_select_open_closes_cleanly_on_resize_to_compact_icons_only() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_chain_close"),
        (960.0, 640.0),
    );
    h.pump_until_idle(60);

    let (metrics, chrome_delta) = measure_toolbar_metrics(&h);
    let (_t_full, _t_no_search, t_no_dir) = toolbar_thresholds(metrics);
    let compact_w = ((t_no_dir - 24.0).max(110.0) + chrome_delta).round();

    h.resize(compact_w, 640.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::CompactIconsOnly
    );
    let compact_baseline_dom = h.dom_nodes().len();

    h.resize(960.0, 640.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::Full
    );

    let chain_root = widget_ref(&h).view().chain_select_node();
    h.click_node(chain_root);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().chain_select_handle().is_open());
    assert!(h.window().has_open_popups());

    h.resize(compact_w, 640.0);
    h.pump_until_idle(80);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::CompactIconsOnly
    );
    assert!(!widget_ref(&h).view().chain_select_handle().is_open());
    assert!(!h.window().has_open_popups());
    assert_eq!(h.window().focused_node(), None);
    assert_eq!(h.dom_nodes().len(), compact_baseline_dom);

    h.resize(960.0, 640.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::Full
    );
    h.click_node(widget_ref(&h).view().chain_select_node());
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().chain_select_handle().is_open());
    h.click_text("ETH");
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).config_ref().chain_filter,
        ChainFilter::Ethereum
    );
}

#[test]
fn reminder_popover_theme_locale_switch_and_filter_reset_preserve_buttons_and_alert_state() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    let (audio, _) = make_audio();
    let cfg = CryptoWalletsConfig {
        sound_enabled: true,
        min_audio_usd: 25_000.0,
        toast_enabled: true,
        min_toast_usd: 150_000.0,
        hide_dust_spam: true,
        ..CryptoWalletsConfig::default()
    };
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        cfg,
        Some("acct_theme_reset"),
        (960.0, 640.0),
    );
    h.pump_until_idle(60);

    let manage_id = widget_ref(&h).view().manage_btn_node();
    let filter_id = widget_ref(&h).view().filter_btn_node();
    let reminder_id = widget_ref(&h).view().reminder_btn_node();

    h.click_node(reminder_id);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_reminder_popup_open());

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_reminder_popup_open());
    assert!(!h.window().has_open_popups());
    assert_eq!(dom_node_of(&h, reminder_id).a11y_expanded, Some(false));
    assert_eq!(button_icon_name(&h, reminder_id), Some(IconName::Bell));

    h.click_node(reminder_id);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_reminder_popup_open());

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_reminder_popup_open());
    assert!(!h.window().has_open_popups());
    assert_eq!(dom_node_of(&h, reminder_id).a11y_expanded, Some(false));
    assert_eq!(button_icon_name(&h, reminder_id), Some(IconName::Bell));
    assert_eq!(h.window().tooltip(reminder_id), Some("提醒"));

    h.set_language(Locale::En);
    h.set_market_scheme(MarketColorScheme::International);
    h.pump_until_idle(60);

    assert_eq!(widget_ref(&h).view().manage_btn_node(), manage_id);
    assert_eq!(widget_ref(&h).view().filter_btn_node(), filter_id);
    assert_eq!(widget_ref(&h).view().reminder_btn_node(), reminder_id);

    h.click_node(filter_id);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).view().is_filter_popup_open());
    let reset_btn = widget_ref(&h)
        .view()
        .filter_popover_reset_btn()
        .expect("reset btn");
    h.click_node(reset_btn);
    h.pump_until_idle(60);

    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    assert!(widget_ref(&h).config_ref().sound_enabled);
    assert!(widget_ref(&h).config_ref().toast_enabled);
    assert!((widget_ref(&h).config_ref().min_audio_usd - 25_000.0).abs() < 1e-6);
    assert!((widget_ref(&h).config_ref().min_toast_usd - 150_000.0).abs() < 1e-6);
    assert_eq!(button_icon_name(&h, reminder_id), Some(IconName::Bell));
    assert_eq!(
        dom_node_of(&h, reminder_id).a11y_toggled,
        Some(accesskit::Toggled::True)
    );

    for btn in [manage_id, filter_id, reminder_id] {
        let r = h.rect_of(btn);
        assert!((r.size.width.value() - 24.0).abs() < 0.5);
        assert!((r.size.height.value() - 24.0).abs() < 0.5);
    }

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    h.click_node(reminder_id);
    h.pump_until_idle(60);
    let sound_in = widget_ref(&h)
        .view()
        .reminder_popover_sound_min_input()
        .expect("sound min input");
    let toast_in = widget_ref(&h)
        .view()
        .reminder_popover_toast_min_input()
        .expect("toast min input");
    assert_eq!(sound_in.value(h.window()), "25000");
    assert_eq!(toast_in.value(h.window()), "150000");
}

#[test]
fn toolbar_overflow_dpi_scaling_and_rapid_focus_blur_restore() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(make_entitlements(5, 5)));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: eth_addr(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: sol_addr(SOL_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }
    let (audio, _) = make_audio();
    let (mut h, _) = make_harness(
        Arc::clone(&hub),
        audio,
        CryptoWalletsConfig::default(),
        Some("acct_dpi_rapid"),
        (1280.0, 760.0),
    );
    h.pump_until(Duration::from_secs(3), |_| {
        let st = hub.state.read();
        st.eth_producers.iter().any(|p| !p.is_closed())
            && st.sol_producers.iter().any(|p| !p.is_closed())
    });
    h.pump_until_idle(60);
    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "dpi_eth",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "500",
            "USDC",
            Some(5_000.0),
            NOW_MS,
        ),
    );
    push_live(
        &hub,
        make_transfer(
            WalletChain::Solana,
            "dpi_sol",
            Some(SOL_WATCHED),
            Some(SOL_OTHER),
            "10",
            "SOL",
            Some(2_000.0),
            NOW_MS - 1_000,
        ),
    );
    wait_ready(&mut h, 2);

    let search_input = widget_ref(&h).view().search_input_node();
    let primary_mod = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    h.key_tap(KeyCode::KeyF, primary_mod);
    h.pump_until_idle(30);
    assert_ne!(h.window().focused_node(), Some(search_input));

    let in_btn = widget_ref(&h)
        .view()
        .dir_button_node(DirectionFilter::Incoming);
    h.click_node(in_btn);
    h.pump_until_idle(40);
    h.click_node(search_input);
    h.type_text("USDC");
    h.pump_until_idle(40);
    assert_eq!(h.window().focused_node(), Some(search_input));
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);

    let (metrics, chrome_delta) = measure_toolbar_metrics(&h);
    let (t_full, _t_no_search, t_no_dir) = toolbar_thresholds(metrics);
    let compact_w = ((t_no_dir - 24.0).max(110.0) + chrome_delta).round();

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(compact_w), px(640.0)),
        ScaleFactor::ONE,
    );
    h.pump_frame(16.6);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::CompactIconsOnly
    );
    assert_eq!(h.window().focused_node(), None);
    assert_eq!(
        h.window().editor_text(search_input).as_deref(),
        Some("USDC")
    );
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1280.0), px(760.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::Full
    );
    assert!(dom_node_of(&h, widget_ref(&h).view().search_wrap_node()).visible);
    assert_eq!(
        h.window().editor_text(search_input).as_deref(),
        Some("USDC")
    );
    assert_eq!(widget_ref(&h).engine().filtered_len(), 1);

    let dir_btn = widget_ref(&h)
        .view()
        .dir_button_node(DirectionFilter::Incoming);
    h.click_node(dir_btn);
    h.pump_until_idle(30);
    assert_eq!(h.window().focused_node(), Some(dir_btn));

    h.resize(compact_w, 640.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::CompactIconsOnly
    );
    assert_eq!(h.window().focused_node(), None);
    assert_eq!(
        widget_ref(&h).config_ref().direction_filter,
        DirectionFilter::Incoming
    );

    h.resize(1280.0, 760.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::Full
    );

    for dpr in [1.25_f32, 1.5_f32, 2.0_f32] {
        let scale = ScaleFactor::new(dpr);
        for w in [
            t_full + chrome_delta + 0.3,
            t_full + chrome_delta - 0.3,
            t_no_dir + chrome_delta + 0.3,
            t_no_dir + chrome_delta - 0.3,
            compact_w,
            1280.0,
        ] {
            h.headless
                .resize_window(h.win, LogicalSize::new(px(w), px(640.0)), scale);
            h.pump_until_idle(40);
            let settled_stage = widget_ref(&h).view().toolbar_overflow_stage();
            for _ in 0..4 {
                h.pump_frame(16.6);
                assert_eq!(
                    widget_ref(&h).view().toolbar_overflow_stage(),
                    settled_stage
                );
            }
            assert_no_visible_text_overlap(h.window());
        }
    }
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1280.0), px(760.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(60);
}
