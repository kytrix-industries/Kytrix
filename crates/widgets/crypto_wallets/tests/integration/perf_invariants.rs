use std::{collections::BTreeSet, sync::Arc, time::Duration};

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
use platform_audio::api::{AudioOutputBackend, MemoryAudioBackend};
use smol_str::SmolStr;
use ui::{
    controls::scroll_area::ScrollbarMetrics,
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::Widget as _,
    headless::{assertions::assert_no_visible_text_overlap, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_crypto_wallets::{
    config::{CryptoWalletsConfig, MinUsdFilter, SummaryWindow},
    engine::{MAX_TRANSFERS, TransferMeta, WalletEngine},
    flash::{
        FlashCandidate, FlashReconcileFlags, FlashTone, SlotFlashAction, WHALE_FLASH_PEAK_OPACITY,
        WalletFlashTracker,
    },
    sound::CRYPTO_WALLETS_SOUND_CUES,
    view::{
        COMPACT_ROW_HEIGHT_PX, ResponsiveTier, TOOLBAR_GAP_PX, TOOLBAR_HYSTERESIS_PX,
        TOOLBAR_PAD_X_PX, TOOLBAR_SEARCH_MIN_WIDTH_PX, ToolbarOverflowStage, ToolbarWidthMetrics,
        WIDE_ROW_HEIGHT_PX,
    },
    widget::CryptoWalletsWidget,
};

const ETH_WATCHED: &str = "0x1111111111111111111111111111111111111111";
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

fn make_audio() -> Arc<AudioHub> {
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
    Arc::new(
        AudioHub::new(
            backend as Arc<dyn AudioOutputBackend>,
            routes,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub"),
    )
}

fn make_harness(
    hub: Arc<InMemoryKytrixHub>,
    config: CryptoWalletsConfig,
    size: (f32, f32),
) -> WidgetHarness {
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
            name: SmolStr::new_static("CryptoWalletsInvariants"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_clone = Arc::clone(&hub);
    let audio = make_audio();
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_inv")));
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_clone) as Arc<dyn KytrixDataSource>);
            services.insert(audio);
        },
    );
    h.pump_frame(16.6);
    h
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

fn seed_2k_transfers(h: &mut WidgetHarness, hub: &InMemoryKytrixHub, count: usize) {
    let base = widget_ref(h).engine().total_len();
    for i in 0..count {
        let is_sol = i % 2 == 1;
        let chain = if is_sol {
            WalletChain::Solana
        } else {
            WalletChain::Ethereum
        };
        let (from, to, sym) = if is_sol {
            (SOL_OTHER, SOL_WATCHED, "SOL")
        } else {
            (ETH_OTHER, ETH_WATCHED, "USDC")
        };
        let usd = if i % 40 == 0 {
            300_000.0
        } else if i % 25 == 0 {
            0.25
        } else {
            15_000.0 + (i % 10) as f64 * 1_000.0
        };
        push_live(
            hub,
            make_transfer(
                chain,
                &format!("inv_{i}"),
                Some(from),
                Some(to),
                "100",
                sym,
                Some(usd),
                NOW_MS - (count - i) as i64 * 1_000,
            ),
        );
        if (i + 1).is_multiple_of(64) {
            let target = (base + i + 1).min(MAX_TRANSFERS);
            h.pump_until(Duration::from_secs(2), |harness| {
                widget_ref(harness).engine().total_len() >= target
            });
        }
    }
}

fn setup_seeded_hub(count: usize) -> Arc<InMemoryKytrixHub> {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            ethereum_wallet: 50,
            solana_wallet: 50,
            ..Default::default()
        },
        next_change_at: None,
    }));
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
    let _ = count;
    hub
}

fn all_row_nodes(h: &WidgetHarness) -> Vec<NodeId> {
    let rows_layer = widget_ref(h).view().rows_layer_node();
    h.window().children(rows_layer).to_vec()
}

#[test]
fn inv_01_to_06_zero_churn_pool_scroll_responsive_and_theme_locale() {
    assert_eq!(std::mem::size_of::<TransferMeta>(), 48);

    let hub = setup_seeded_hub(2_000);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (1000.0, 680.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 2_000);
    h.pump_until(Duration::from_secs(5), |harness| {
        widget_ref(harness).engine().total_len() == MAX_TRANSFERS
    });
    h.pump_until_idle(80);

    let steady_dom_count = h.dom_nodes().len();
    let initial_row_ids = all_row_nodes(&h);
    assert!(!initial_row_ids.is_empty());

    for extra in 0..250usize {
        push_live(
            &hub,
            make_transfer(
                WalletChain::Ethereum,
                &format!("burst_{extra}"),
                Some(ETH_OTHER),
                Some(ETH_WATCHED),
                "50",
                "USDC",
                Some(12_000.0),
                NOW_MS + (extra as i64 + 1) * 500,
            ),
        );
        if extra % 5 == 0 {
            h.pump_frame(16.6);
        }
    }
    h.pump_until(Duration::from_secs(5), |harness| {
        widget_ref(harness).engine().total_len() == MAX_TRANSFERS
            && widget_ref(harness).engine().filtered_meta(0).is_some()
    });
    h.pump_until_idle(80);

    assert_eq!(h.dom_nodes().len(), steady_dom_count);
    assert_eq!(all_row_nodes(&h), initial_row_ids);

    let slot_rect = h.rect_of(widget_ref(&h).view().stream_slot_node());
    let mid = LogicalPoint::new(
        px(slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5),
        px(slot_rect.origin.y.value() + slot_rect.size.height.value() * 0.5),
    );
    for _ in 0..20 {
        h.headless.inject_input(
            h.win,
            InputKind::Scroll {
                position: mid,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(140.0))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
    }
    assert!(widget_ref(&h).scroll_state().offset > 0);
    assert_eq!(h.dom_nodes().len(), steady_dom_count);
    assert_eq!(all_row_nodes(&h), initial_row_ids);

    let pre_resize_row_ids = all_row_nodes(&h);
    assert_eq!(
        widget_ref(&h).view().responsive_tier(),
        ResponsiveTier::Wide
    );
    assert_eq!(
        widget_ref(&h).view().responsive_tier().row_height(),
        WIDE_ROW_HEIGHT_PX
    );

    h.resize(420.0, 680.0);
    h.pump_until_idle(80);
    assert_eq!(
        widget_ref(&h).view().responsive_tier(),
        ResponsiveTier::Compact
    );
    assert_eq!(
        widget_ref(&h).view().responsive_tier().row_height(),
        COMPACT_ROW_HEIGHT_PX
    );
    assert_no_visible_text_overlap(h.window());
    let compact_row_ids = all_row_nodes(&h);
    assert_eq!(
        &compact_row_ids[..pre_resize_row_ids.len().min(compact_row_ids.len())],
        &pre_resize_row_ids[..pre_resize_row_ids.len().min(compact_row_ids.len())]
    );

    h.resize(1000.0, 680.0);
    h.pump_until_idle(80);
    assert_eq!(
        widget_ref(&h).view().responsive_tier(),
        ResponsiveTier::Wide
    );

    let pre_theme_ids = all_row_nodes(&h);
    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(80);
    assert_eq!(all_row_nodes(&h), pre_theme_ids);
}

#[test]
fn inv_07_to_12_hover_card_dialog_popups_scrollbar_and_jump_pill() {
    let hub = setup_seeded_hub(60);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (1100.0, 720.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 60);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().total_len() == 60
    });
    h.pump_until_idle(80);

    let baseline_dom = h.dom_nodes().len();

    let r0 = h.visual_rect_of(widget_ref(&h).view().row_node(0).expect("row0"));
    let r1 = h.visual_rect_of(widget_ref(&h).view().row_node(1).expect("row1"));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(r0.origin.x.value() + r0.size.width.value() * 0.5),
                px(r0.origin.y.value() + r0.size.height.value() * 0.5),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(30);
    let hover_nodes_a = *widget_ref(&h).hover_card().value_nodes();

    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(r1.origin.x.value() + r1.size.width.value() * 0.5),
                px(r1.origin.y.value() + r1.size.height.value() * 0.5),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(30);
    let hover_nodes_b = *widget_ref(&h).hover_card().value_nodes();
    assert_eq!(hover_nodes_a, hover_nodes_b);

    h.headless.inject_input(h.win, InputKind::PointerLeave);
    h.pump_until_idle(30);

    let manage_btn = widget_ref(&h).view().manage_btn_node();
    h.click_node(manage_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).dialog().is_open());
    assert_eq!(widget_ref(&h).dialog().row_nodes().len(), 2);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).dialog().is_open());
    assert!(!h.window().has_open_popups());
    assert_eq!(h.dom_nodes().len(), baseline_dom);

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().is_filter_popup_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().is_filter_popup_open());
    assert_eq!(h.dom_nodes().len(), baseline_dom);

    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(r0.origin.x.value() + r0.size.width.value() * 0.5),
                px(r0.origin.y.value() + r0.size.height.value() * 0.5),
            ),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().is_context_menu_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).view().is_context_menu_open());
    assert_eq!(h.dom_nodes().len(), baseline_dom);

    assert!((ScrollbarMetrics::THUMB_REST_THICKNESS_PX - 3.0).abs() < f32::EPSILON);
    assert!((ScrollbarMetrics::THUMB_EXPANDED_THICKNESS_PX - 6.0).abs() < f32::EPSILON);
    assert!((ScrollbarMetrics::HIT_TARGET_THICKNESS_PX - 10.0).abs() < f32::EPSILON);
    assert!((ScrollbarMetrics::HOVER_ZONE_PX - 12.0).abs() < f32::EPSILON);
    assert!(widget_ref(&h).view().is_scrollbar_visible());

    let slot_rect = h.rect_of(widget_ref(&h).view().stream_slot_node());
    let hit_x = slot_rect.origin.x.value() + slot_rect.size.width.value()
        - ScrollbarMetrics::HIT_TARGET_THICKNESS_PX * 0.5;
    let hit_y = slot_rect.origin.y.value() + 12.0;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(hit_x), px(hit_y)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);

    h.drag((hit_x, hit_y), (hit_x, hit_y + 100.0), 8);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).scroll_state().offset > 0);

    let jump_reset = widget_ref(&h).view().jump_pill_node();
    h.click_node(jump_reset);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).scroll_state().offset, 0);

    let slot_rect = h.rect_of(widget_ref(&h).view().stream_slot_node());
    let mid = LogicalPoint::new(
        px(slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5),
        px(slot_rect.origin.y.value() + slot_rect.size.height.value() * 0.5),
    );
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
    let offset_before = widget_ref(&h).scroll_state().offset;
    assert!(offset_before > 0);

    push_live(
        &hub,
        make_transfer(
            WalletChain::Ethereum,
            "live_follow_anchor",
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "42",
            "USDC",
            Some(4_200.0),
            NOW_MS + 10_000,
        ),
    );
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).scroll_state().missed_live_count >= 1
    });
    assert_eq!(widget_ref(&h).scroll_state().offset, offset_before + 1);

    let jump_node = widget_ref(&h).view().jump_pill_node();
    h.click_node(jump_node);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).scroll_state().offset, 0);
    assert_eq!(widget_ref(&h).scroll_state().missed_live_count, 0);
}

#[test]
fn inv_13_to_20_motion_dust_summary_fifo_idle_churn_and_shutdown() {
    let mut tracker = WalletFlashTracker::new();
    let row = TransferMeta {
        id: 7,
        timestamp_ms: NOW_MS,
        usd_value: 300_000.0,
        amount_f64: 100.0,
        from_addr: 0,
        to_addr: 1,
        token_id: 0,
        packed: TransferMeta::pack(
            WalletChain::Ethereum,
            widget_crypto_wallets::engine::TransferDirection::Incoming,
            WalletAssetKind::Erc20,
            WalletTxKind::Transfer,
            0,
            widget_crypto_wallets::engine::TransferTier::Whale,
            false,
            0,
        ),
    };
    let mut actions = Vec::new();
    tracker.reconcile(
        &[row],
        &[None],
        &[FlashCandidate {
            id: 7,
            tone: FlashTone::Positive,
            tier: row.tier(),
        }],
        FlashReconcileFlags {
            now_s: 1.0,
            allow_trigger: true,
            reduce_motion: true,
        },
        &mut actions,
    );
    assert_eq!(actions[0], SlotFlashAction::EnsureOff);

    for i in 0..40u64 {
        let mut r = row;
        r.id = 100 + i;
        let is_whale = i == 39;
        r.packed = TransferMeta::pack(
            WalletChain::Ethereum,
            widget_crypto_wallets::engine::TransferDirection::Incoming,
            WalletAssetKind::Erc20,
            WalletTxKind::Transfer,
            0,
            if is_whale {
                widget_crypto_wallets::engine::TransferTier::Whale
            } else {
                widget_crypto_wallets::engine::TransferTier::Normal
            },
            false,
            0,
        );
        tracker.reconcile(
            &[r],
            &[None],
            &[FlashCandidate {
                id: r.id,
                tone: FlashTone::Positive,
                tier: r.tier(),
            }],
            FlashReconcileFlags {
                now_s: 10.0 + (i as f64) * 0.008,
                allow_trigger: true,
                reduce_motion: false,
            },
            &mut actions,
        );
        if is_whale {
            match actions[0] {
                SlotFlashAction::TriggerFresh { peak_opacity, .. } => {
                    assert!((peak_opacity - WHALE_FLASH_PEAK_OPACITY).abs() < 1e-6);
                }
                _ => panic!("expected whale trigger"),
            }
        }
    }

    tracker.reconcile(
        &[row],
        &[Some(row.id)],
        &[FlashCandidate {
            id: row.id,
            tone: FlashTone::Positive,
            tier: row.tier(),
        }],
        FlashReconcileFlags {
            now_s: 20.0,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );
    tracker.reconcile(
        &[TransferMeta { id: 999, ..row }, row],
        &[Some(row.id), None],
        &[],
        FlashReconcileFlags {
            now_s: 20.1,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );
    assert!(matches!(
        actions[1],
        SlotFlashAction::TransferRemaining { .. }
    ));

    let mut eng = WalletEngine::new();
    let cfg_default = CryptoWalletsConfig::default();
    assert!(!cfg_default.hide_dust_spam);
    eng.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "dust_1",
        Some(ETH_OTHER),
        Some(ETH_WATCHED),
        "0.01",
        "USDC",
        Some(0.01),
        NOW_MS,
    ));
    assert_eq!(eng.filtered_len(), 1);
    let mut cfg_hide = cfg_default;
    cfg_hide.hide_dust_spam = true;
    eng.apply_filter(&cfg_hide, None, "");
    assert_eq!(eng.filtered_len(), 0);

    let mut fifo_eng = WalletEngine::new();
    let mut seen_ids = BTreeSet::new();
    for i in 0..2_200usize {
        fifo_eng.push_transfer(make_transfer(
            WalletChain::Ethereum,
            &format!("fifo_{i}"),
            Some(ETH_OTHER),
            Some(ETH_WATCHED),
            "10",
            "USDC",
            Some(100.0),
            NOW_MS + i as i64 * 1_000,
        ));
    }
    assert_eq!(fifo_eng.total_len(), MAX_TRANSFERS);
    for i in 0..fifo_eng.filtered_len() {
        let m = fifo_eng.filtered_meta(i).expect("meta");
        assert!(seen_ids.insert(m.id));
    }
    let inc = fifo_eng.window_summary(SummaryWindow::H1);
    fifo_eng.rebuild_projection();
    let oracle = fifo_eng.window_summary(SummaryWindow::H1);
    assert_eq!(inc.tx_count, oracle.tx_count);

    let hub = setup_seeded_hub(20);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (1000.0, 640.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 20);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().total_len() == 20
    });
    h.pump_until_idle(80);

    let rebuilds_before = widget_ref(&h).engine().projection_rebuild_count();
    for _ in 0..20 {
        h.pump_frame(16.6);
    }
    assert_eq!(
        widget_ref(&h).engine().projection_rebuild_count(),
        rebuilds_before
    );

    let filter_btn = widget_ref(&h).view().filter_btn_node();
    h.click_node(filter_btn);
    h.pump_until_idle(30);
    assert!(widget_ref(&h).view().is_filter_popup_open());

    let dom_before_unmount = h.dom_nodes().len();
    let (win, reactive) = h.headless.window_and_reactive_mut(h.win).expect("window");
    let ws_res = h
        .manager
        .add_workspace("Unmounted", win, reactive, &h.registry, &h.host);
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
    drop(h);
}

#[test]
fn inv_filter_button_count_toggle_zero_node_churn_and_square_restore() {
    let hub = setup_seeded_hub(10);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (960.0, 640.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 10);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().total_len() == 10
    });
    h.pump_until_idle(80);

    let baseline_dom = h.dom_nodes().len();
    let filter_btn = widget_ref(&h).view().filter_btn_node();
    let filter_count = widget_ref(&h).view().filter_count_node();
    assert!(h.window().is_alive(filter_count));
    let r0 = h.rect_of(filter_btn);
    assert!((r0.size.width.value() - 24.0).abs() < 0.5);
    assert!((r0.size.height.value() - 24.0).abs() < 0.5);

    h.click_node(filter_btn);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).view().is_filter_popup_open());
    let popover_open_dom = h.dom_nodes().len();

    let dust_sw = widget_ref(&h)
        .view()
        .filter_popover_dust_switch()
        .expect("dust switch");
    h.click_node(dust_sw);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 1);
    assert_eq!(h.dom_nodes().len(), popover_open_dom);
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
    assert_eq!(h.dom_nodes().len(), popover_open_dom);
    let r2 = h.rect_of(filter_btn);
    assert!(r2.size.width.value() > 24.0);
    assert!((r2.size.height.value() - 24.0).abs() < 0.5);

    let reset_btn = widget_ref(&h)
        .view()
        .filter_popover_reset_btn()
        .expect("reset btn");
    h.click_node(reset_btn);
    h.pump_until_idle(80);
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    assert_eq!(h.dom_nodes().len(), popover_open_dom);
    let r_restored = h.rect_of(filter_btn);
    assert!((r_restored.size.width.value() - 24.0).abs() < 0.5);
    assert!((r_restored.size.height.value() - 24.0).abs() < 0.5);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(80);
    assert!(!widget_ref(&h).view().is_filter_popup_open());
    assert_eq!(h.dom_nodes().len(), baseline_dom);
    assert_eq!(widget_ref(&h).view().filter_btn_node(), filter_btn);
    assert_eq!(widget_ref(&h).view().filter_count_node(), filter_count);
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
fn inv_reminder_popover_toggle_zero_layout_zero_churn() {
    let hub = setup_seeded_hub(10);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (960.0, 640.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 10);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().total_len() == 10
    });
    h.pump_until_idle(80);

    let baseline_dom = h.dom_nodes().len();
    let reminder_btn = widget_ref(&h).view().reminder_btn_node();
    h.click_node(reminder_btn);
    h.pump_until_idle(80);
    assert!(widget_ref(&h).view().is_reminder_popup_open());

    let popover_open_dom = h.dom_nodes().len();
    let sound_sw = widget_ref(&h)
        .view()
        .reminder_popover_sound_switch()
        .expect("sound switch");
    let toast_sw = widget_ref(&h)
        .view()
        .reminder_popover_toast_switch()
        .expect("toast switch");

    let mut layouts = 0usize;
    let mut toggle_and_check = |node: NodeId| {
        let r = h.rect_of(node);
        h.headless.click(
            h.win,
            r.origin.x.value() + r.size.width.value() * 0.5,
            r.origin.y.value() + r.size.height.value() * 0.5,
        );
        for _ in 0..60 {
            let out = h.pump_frame(16.6);
            if out.did_layout {
                layouts += 1;
            }
            if out.idle && !h.window().has_active_animations() {
                break;
            }
        }
        assert_eq!(h.dom_nodes().len(), popover_open_dom);
    };

    for _ in 0..6 {
        toggle_and_check(sound_sw);
    }
    for _ in 0..6 {
        toggle_and_check(toast_sw);
    }
    assert_eq!(layouts, 0);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(80);
    assert!(!widget_ref(&h).view().is_reminder_popup_open());
    assert!(!h.window().has_open_popups());
    assert_eq!(h.dom_nodes().len(), baseline_dom);

    for _ in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(out.idle);
    }
}

#[test]
fn inv_toolbar_overflow_transitions_zero_node_churn_and_stable_button_ids() {
    let hub = setup_seeded_hub(20);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (1280.0, 720.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 20);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().total_len() == 20
    });
    h.pump_until_idle(80);

    let manage_id = widget_ref(&h).view().manage_btn_node();
    let filter_id = widget_ref(&h).view().filter_btn_node();
    let reminder_id = widget_ref(&h).view().reminder_btn_node();
    let steady_dom = h.dom_nodes().len();

    let (metrics, chrome_delta) = measure_toolbar_metrics(&h);
    let (t_full, t_no_search, t_no_dir) = toolbar_thresholds(metrics);
    let hide_search_w = ((t_no_search + t_full) * 0.5 + chrome_delta).round();
    let hide_dir_w = ((t_no_dir + t_no_search) * 0.5 + chrome_delta).round();
    let compact_w = ((t_no_dir - 20.0).max(110.0) + chrome_delta).round();

    let sweep = [
        (1280.0, ToolbarOverflowStage::Full),
        (hide_search_w, ToolbarOverflowStage::HideSearch),
        (hide_dir_w, ToolbarOverflowStage::HideSearchAndDir),
        (compact_w, ToolbarOverflowStage::CompactIconsOnly),
        (1280.0, ToolbarOverflowStage::Full),
    ];

    let mut entered = Vec::with_capacity(4);
    for (w, expected_stage) in sweep {
        h.resize(w, 720.0);
        h.pump_until_idle(60);
        let stage = widget_ref(&h).view().toolbar_overflow_stage();
        assert_eq!(stage, expected_stage);
        if !entered.contains(&stage) {
            entered.push(stage);
        }
        assert_eq!(h.dom_nodes().len(), steady_dom);
        assert_eq!(widget_ref(&h).view().manage_btn_node(), manage_id);
        assert_eq!(widget_ref(&h).view().filter_btn_node(), filter_id);
        assert_eq!(widget_ref(&h).view().reminder_btn_node(), reminder_id);
    }
    assert_eq!(entered.len(), 4);

    h.resize(hide_search_w, 720.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::HideSearch
    );
    h.resize(t_full + TOOLBAR_HYSTERESIS_PX * 0.5 + chrome_delta, 720.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::HideSearch
    );

    h.resize(1280.0, 720.0);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().toolbar_overflow_stage(),
        ToolbarOverflowStage::Full
    );

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).view().manage_btn_node(), manage_id);
    assert_eq!(widget_ref(&h).view().filter_btn_node(), filter_id);
    assert_eq!(widget_ref(&h).view().reminder_btn_node(), reminder_id);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).view().manage_btn_node(), manage_id);
    assert_eq!(widget_ref(&h).view().filter_btn_node(), filter_id);
    assert_eq!(widget_ref(&h).view().reminder_btn_node(), reminder_id);
}

#[test]
fn inv_filter_reminder_popover_mutual_switch_zero_leak() {
    let hub = setup_seeded_hub(10);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (960.0, 640.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 10);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().total_len() == 10
    });
    h.pump_until_idle(80);

    let baseline_dom = h.dom_nodes().len();
    let filter_btn = widget_ref(&h).view().filter_btn_node();
    let reminder_btn = widget_ref(&h).view().reminder_btn_node();

    for round in 0..6 {
        if round > 0 {
            h.click_node(filter_btn);
            h.pump_until_idle(60);
            assert!(!widget_ref(&h).view().is_reminder_popup_open());
        }
        h.click_node(filter_btn);
        h.pump_until_idle(60);
        assert!(widget_ref(&h).view().is_filter_popup_open());
        assert!(!widget_ref(&h).view().is_reminder_popup_open());

        h.click_node(reminder_btn);
        h.pump_until_idle(60);
        assert!(!widget_ref(&h).view().is_filter_popup_open());
        h.click_node(reminder_btn);
        h.pump_until_idle(60);
        assert!(widget_ref(&h).view().is_reminder_popup_open());
        assert!(!widget_ref(&h).view().is_filter_popup_open());
    }

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(80);
    assert!(!widget_ref(&h).view().is_filter_popup_open());
    assert!(!widget_ref(&h).view().is_reminder_popup_open());
    assert!(!h.window().has_open_popups());
    assert_eq!(h.dom_nodes().len(), baseline_dom);

    for _ in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(out.idle);
    }
}

#[test]
fn inv_hover_card_cursor_follow_same_row_motion_only_and_edge_flip() {
    let hub = setup_seeded_hub(60);
    let mut h = make_harness(
        Arc::clone(&hub),
        CryptoWalletsConfig::default(),
        (1100.0, 720.0),
    );
    h.pump_until_idle(60);
    seed_2k_transfers(&mut h, &hub, 60);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().total_len() == 60
    });
    h.pump_until_idle(80);

    let r0 = h.visual_rect_of(widget_ref(&h).view().row_node(0).expect("row0"));
    let cy = r0.origin.y.value() + r0.size.height.value() * 0.5;
    let start_x = r0.origin.x.value() + 100.0;

    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(start_x), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
    assert!(widget_ref(&h).hover_card().is_visible());
    let hc_root = widget_ref(&h).hover_card().root().expect("hover card root");
    let mut prev_rect = h.visual_rect_of(hc_root);
    assert!(
        (prev_rect.origin.x.value() - (start_x + 12.0)).abs() <= 1.0,
        "initial card x={} expected {}",
        prev_rect.origin.x.value(),
        start_x + 12.0
    );
    assert!(
        (prev_rect.origin.y.value() - cy).abs() <= 1.0,
        "initial card y={} expected {}",
        prev_rect.origin.y.value(),
        cy
    );

    let base_nodes = h.dom_nodes().len();
    let rebuilds_before = h.headless.batch_rebuilds(h.win);
    let hover_nodes_before = *widget_ref(&h).hover_card().value_nodes();

    for step in 1..=8usize {
        let px_x = start_x + (step as f32) * 24.0;
        let px_y = cy + (((step % 3) as f32) - 1.0) * 3.0;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint && out.motion_only_update,
            "same-row follow step {step} expected motion_only_update: did_layout={} did_paint={} motion_only={}",
            out.did_layout,
            out.did_paint,
            out.motion_only_update
        );
        assert_eq!(h.headless.batch_rebuilds(h.win) - rebuilds_before, 0);
        assert_eq!(h.dom_nodes().len(), base_nodes);
        let next_rect = h.visual_rect_of(hc_root);
        assert!((next_rect.origin.x.value() - (px_x + 12.0)).abs() <= 1.0);
        assert!((next_rect.origin.y.value() - px_y).abs() <= 1.0);
        assert_ne!(next_rect.origin.x, prev_rect.origin.x);
        prev_rect = next_rect;
    }
    assert_eq!(
        *widget_ref(&h).hover_card().value_nodes(),
        hover_nodes_before
    );

    let near_right_x = r0.origin.x.value() + r0.size.width.value() - 40.0;
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(near_right_x), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    let flip_out = h.pump_frame(16.6);
    assert!(
        !flip_out.did_layout && !flip_out.did_paint && flip_out.motion_only_update,
        "right-edge flip expected motion_only_update: did_layout={} did_paint={} motion_only={}",
        flip_out.did_layout,
        flip_out.did_paint,
        flip_out.motion_only_update
    );
    let flipped_rect = h.visual_rect_of(hc_root);
    assert!(
        flipped_rect.origin.x.value() + flipped_rect.size.width.value() <= near_right_x - 10.0,
        "expected left flip near right edge: card={flipped_rect:?} cursor_x={near_right_x}"
    );
    assert!(flipped_rect.origin.x.value() >= 8.0);
    assert_eq!(h.headless.batch_rebuilds(h.win) - rebuilds_before, 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);

    h.headless.inject_input(h.win, InputKind::PointerLeave);
    h.pump_until_idle(30);
    assert!(!widget_ref(&h).hover_card().is_visible());
    assert!(widget_ref(&h).hover_card().root().is_none());
}
