use std::{sync::Arc, time::Duration};

use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidMarginSummary, HyperliquidPage, HyperliquidPerpetualState, HyperliquidSpotState,
        HyperliquidSubAccount, HyperliquidUserFill, HyperliquidVaultEquity,
        HyperliquidWalletUpdate,
    },
    instrument::ListingKey,
    market::TradeSide,
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    venue::{HYPERLIQUID_CORE_PERP, VenueId, VenueRoute},
};
use smol_str::SmolStr;

use crate::{
    address_book::{HyperliquidAddressBookStore, WalletDraft, WalletStreamMode},
    clock::ManualWalletClock,
    config::{DomainTab, HistoryWindow, OrdersSubTab},
    coordinator::{
        CoordinatorConfig, CoordinatorSources, HyperliquidWalletCoordinator, PaneInterest,
    },
    model::{
        DetailTarget, EffectiveStreamKind, EndpointKind, HistoryTableKind,
        MAX_CACHED_WALLET_HISTORIES, StreamHealth,
    },
};

fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[19] = n;
    EvmAddress::from_bytes(b)
}

fn build_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn setup_hub() -> Arc<InMemoryMarketHub> {
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    hub
}

fn sources_from(hub: &Arc<InMemoryMarketHub>) -> CoordinatorSources {
    CoordinatorSources {
        wallet_source: Some(Arc::clone(hub) as Arc<dyn HyperliquidWalletSource>),
        market_source: Some(Arc::clone(hub) as Arc<dyn MarketDataSource>),
        catalog: Some(Arc::clone(hub) as Arc<dyn CatalogReader>),
        venue_directory: Some(Arc::clone(hub) as Arc<dyn VenueDirectory>),
    }
}

fn wallet_interest(wallet: Option<EvmAddress>, tab: DomainTab, seq: u64) -> PaneInterest {
    PaneInterest {
        visible: true,
        inspected: wallet.map(|address| DetailTarget::Wallet { address }),
        active_tab: tab,
        orders_subtab: OrdersSubTab::OpenOrders,
        history_window: HistoryWindow::D7,
        focus_seq: seq,
    }
}

fn sample_fill(wallet: EvmAddress, ts_ms: i64, tid: u64) -> HyperliquidUserFill {
    HyperliquidUserFill {
        address: wallet,
        listing: ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        tid,
        oid: tid,
        hash: None,
        timestamp: UnixMillis::new(ts_ms).unwrap(),
        side: TradeSide::Buy,
        quantity: Decimal::new(1, 0),
        price: Decimal::new(50_000, 0),
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::new(10, 0),
        fee_token: SmolStr::new("USDC"),
        builder_fee: None,
        twap_id: None,
        crossed: true,
        liquidation: None,
        direction: None,
    }
}

#[test]
fn slot_budget_enforces_8_cap_idle_borrow_and_no_eviction_when_full() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        for i in 1..=6u8 {
            book.add_wallet(WalletDraft::new(addr(i))).expect("add ws");
        }
        let mut rest_draft = WalletDraft::new(addr(7));
        rest_draft.stream_mode = Some(WalletStreamMode::RestPoll);
        book.add_wallet(rest_draft).expect("add rest 7");

        let clock = Arc::new(ManualWalletClock::new(1_700_000_000_000));
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(clock),
        );

        let lease1 = coord.register_pane(wallet_interest(Some(addr(7)), DomainTab::Positions, 1));
        let snap = coord.slot_snapshot();
        assert_eq!(snap.permanent_ws.len(), 6);
        assert_eq!(snap.temp_focus_ws, vec![addr(7)]);
        assert!(snap.linger_ws.is_empty());
        assert_eq!(snap.active_ws_count, 7);
        assert_eq!(
            coord.effective_stream_status(addr(7)).effective,
            EffectiveStreamKind::TemporaryFocusWs
        );

        lease1.update(wallet_interest(None, DomainTab::Positions, 2));
        assert_eq!(
            coord.effective_stream_status(addr(7)).effective,
            EffectiveStreamKind::RestBackground
        );

        book.add_wallet(WalletDraft::new(addr(8))).expect("ws 7");
        book.add_wallet(WalletDraft::new(addr(9))).expect("ws 8");
        book.add_wallet(WalletDraft::new(addr(10)))
            .expect("rest 10");
        assert_eq!(book.load().document.permanent_ws_count(), 8);

        lease1.update(wallet_interest(Some(addr(10)), DomainTab::Positions, 3));
        let full_snap = coord.reconcile_now();
        assert_eq!(full_snap.permanent_ws.len(), 8);
        assert!(full_snap.temp_focus_ws.is_empty());
        assert_eq!(full_snap.active_ws_count, 8);
        assert_eq!(full_snap.rest_focused, vec![addr(10)]);
        assert_eq!(
            coord.effective_stream_status(addr(10)).effective,
            EffectiveStreamKind::RestFocused
        );

        book.swap_ws_slot(addr(10), addr(1)).expect("atomic swap");
        let swapped = coord.reconcile_now();
        assert_eq!(swapped.active_ws_count, 8);
        assert!(swapped.permanent_ws.contains(&addr(10)));
        assert!(!swapped.permanent_ws.contains(&addr(1)));

        drop(lease1);
        let idle = coord.slot_snapshot();
        assert_eq!(idle.active_ws_count, 0);
        coord.shutdown();
    });
}

#[test]
fn debounce_200ms_linger_8s_three_tier_arbitration_and_sub_writeback_anti_resurrection() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let parent = addr(1);
        let sub_a = addr(20);
        let rest_b = addr(8);
        let rest_c = addr(9);

        {
            let mut st = hub.state.write();
            st.hl_perp_states.insert(
                sub_a,
                Ok(HyperliquidPerpetualState {
                    collateral_token: SmolStr::new("USDC"),
                    margin_summary: HyperliquidMarginSummary {
                        account_value: Decimal::new(99_000, 0),
                        ..HyperliquidMarginSummary::default()
                    },
                    ..HyperliquidPerpetualState::default()
                }),
            );
            st.hl_spot_states
                .insert(sub_a, Ok(HyperliquidSpotState::default()));
        }

        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        for i in 1..=6u8 {
            book.add_wallet(WalletDraft::new(addr(i))).expect("add ws");
        }
        for r in [rest_b, rest_c] {
            let mut d = WalletDraft::new(r);
            d.stream_mode = Some(WalletStreamMode::RestPoll);
            book.add_wallet(d).expect("add rest");
        }

        let clock = Arc::new(ManualWalletClock::new(1_700_000_000_000));
        let mut cfg = CoordinatorConfig::deterministic_test();
        cfg.focus_ws_debounce = Duration::from_millis(200);
        cfg.linger_ws_ttl = Duration::from_secs(8);
        let coord = HyperliquidWalletCoordinator::new(
            cfg,
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(Arc::clone(&clock) as Arc<dyn crate::clock::WalletClock>),
        );

        let lease = coord.register_pane(wallet_interest(Some(rest_b), DomainTab::Positions, 1));
        let s0 = coord.slot_snapshot();
        assert!(s0.temp_focus_ws.is_empty());
        assert_eq!(s0.rest_focused, vec![rest_b]);

        clock.advance_ms(199);
        let s1 = coord.reconcile_now();
        assert!(s1.temp_focus_ws.is_empty());
        assert_eq!(s1.rest_focused, vec![rest_b]);

        clock.advance_ms(2);
        let s2 = coord.reconcile_now();
        assert_eq!(s2.temp_focus_ws, vec![rest_b]);
        assert_eq!(s2.active_ws_count, 7);

        lease.update(wallet_interest(Some(rest_c), DomainTab::Positions, 2));
        let s3 = coord.slot_snapshot();
        assert_eq!(s3.linger_ws, vec![rest_b]);
        assert_eq!(s3.rest_focused, vec![rest_c]);
        assert_eq!(
            coord.effective_stream_status(rest_b).effective,
            EffectiveStreamKind::TemporaryFocusWs
        );

        clock.advance_ms(250);
        let s4 = coord.reconcile_now();
        assert_eq!(s4.temp_focus_ws, vec![rest_c]);
        assert_eq!(s4.linger_ws, vec![rest_b]);
        assert_eq!(s4.active_ws_count, 8);

        lease.update(PaneInterest {
            visible: true,
            inspected: Some(DetailTarget::SubAccount { parent, sub: sub_a }),
            active_tab: DomainTab::Positions,
            orders_subtab: OrdersSubTab::OpenOrders,
            history_window: HistoryWindow::D7,
            focus_seq: 3,
        });
        clock.advance_ms(250);
        let s5 = coord.reconcile_now();
        assert_eq!(s5.temp_focus_ws, vec![sub_a]);
        assert_eq!(s5.linger_ws, vec![rest_c]);
        assert!(!s5.linger_ws.contains(&rest_b));
        assert_eq!(s5.active_ws_count, 8);

        {
            let mut st = hub.state.write();
            st.hl_sub_accounts.insert(
                parent,
                Ok(vec![HyperliquidSubAccount {
                    name: SmolStr::new("Sub A"),
                    sub_account_user: sub_a,
                    master: parent,
                    clearinghouse_state: HyperliquidPerpetualState::default(),
                    spot_state: HyperliquidSpotState::default(),
                }]),
            );
        }
        coord.fetch_wallet_core_tier2(parent).await;
        clock.advance_ms(1_000);
        coord.fetch_wallet_tier1(sub_a).await;

        lease.update(wallet_interest(None, DomainTab::Positions, 4));
        clock.advance_ms(8_500);
        let s6 = coord.reconcile_now();
        assert!(s6.linger_ws.is_empty());
        coord.read_state(|s| {
            let p = s.wallets.get(&parent).unwrap();
            assert_eq!(p.sub_accounts.len(), 1);
            assert_eq!(
                p.sub_accounts[0]
                    .clearinghouse_state
                    .margin_summary
                    .account_value,
                Decimal::new(99_000, 0)
            );
            assert!(!s.wallets.contains_key(&sub_a));
        });

        lease.update(PaneInterest {
            visible: true,
            inspected: Some(DetailTarget::SubAccount { parent, sub: sub_a }),
            active_tab: DomainTab::Positions,
            orders_subtab: OrdersSubTab::OpenOrders,
            history_window: HistoryWindow::D7,
            focus_seq: 5,
        });
        clock.advance_ms(250);
        coord.reconcile_now();
        clock.advance_ms(100);
        coord.fetch_wallet_tier1(sub_a).await;
        hub.state
            .write()
            .hl_sub_accounts
            .insert(parent, Ok(Vec::new()));
        clock.advance_ms(500);
        coord.fetch_wallet_core_tier2(parent).await;

        lease.update(wallet_interest(None, DomainTab::Positions, 6));
        clock.advance_ms(8_500);
        coord.reconcile_now();
        coord.read_state(|s| {
            let p = s.wallets.get(&parent).unwrap();
            assert!(p.sub_accounts.is_empty());
        });

        drop(lease);
        coord.shutdown();
    });
}

#[test]
fn persistent_50ms_unsubscribe_fence_resists_back_to_back_reconciles() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        for i in 1..=2u8 {
            let mut d = WalletDraft::new(addr(i));
            d.stream_mode = Some(WalletStreamMode::RestPoll);
            book.add_wallet(d).expect("add");
        }
        let mut cfg = CoordinatorConfig::deterministic_test();
        cfg.swap_unsubscribe_grace = Duration::from_millis(60);
        let coord = HyperliquidWalletCoordinator::new(
            cfg,
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(Arc::new(ManualWalletClock::new(1_700_000_000_000))),
        );
        let lease = coord.register_pane(wallet_interest(Some(addr(1)), DomainTab::Positions, 1));
        assert_eq!(coord.active_ws_addresses(), vec![addr(1)]);

        lease.update(wallet_interest(Some(addr(2)), DomainTab::Positions, 2));
        assert!(coord.active_ws_addresses().is_empty());

        coord.reconcile_now();
        coord.reconcile_now();
        assert!(coord.active_ws_addresses().is_empty());

        tokio::time::sleep(Duration::from_millis(90)).await;
        assert_eq!(coord.active_ws_addresses(), vec![addr(2)]);

        drop(lease);
        coord.shutdown();
    });
}

#[test]
fn membership_gen_watcher_ignores_pin_and_reorder_mutations() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        book.add_wallet(WalletDraft::new(addr(1))).expect("w1");
        book.add_wallet(WalletDraft::new(addr(2))).expect("w2");
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(Arc::new(ManualWalletClock::new(1_700_000_000_000))),
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
        let gen_before = coord.generations().slots_gen;

        book.set_pinned(addr(1), true).expect("pin");
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(coord.generations().slots_gen, gen_before);

        book.add_wallet(WalletDraft::new(addr(3))).expect("w3");
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(coord.generations().slots_gen > gen_before);

        coord.shutdown();
    });
}

#[test]
fn decoupled_endpoints_backward_chunking_and_16_account_lru_cache() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let now_ms = 1_700_000_000_000i64;
        {
            let mut st = hub.state.write();
            st.hl_perp_states.insert(
                addr(1),
                Ok(HyperliquidPerpetualState {
                    collateral_token: SmolStr::new("USDC"),
                    margin_summary: HyperliquidMarginSummary {
                        account_value: Decimal::new(25_000, 0),
                        ..HyperliquidMarginSummary::default()
                    },
                    ..HyperliquidPerpetualState::default()
                }),
            );
            st.hl_spot_states
                .insert(addr(1), Ok(HyperliquidSpotState::default()));
            st.hl_vault_equities
                .insert(addr(1), Err(MarketError::Timeout));
            st.hl_open_orders.insert(addr(1), Ok(Vec::new()));
            st.hl_user_fills.insert(
                addr(1),
                Ok(HyperliquidPage {
                    items: vec![sample_fill(addr(1), now_ms - 1_000, 1)],
                    truncated: true,
                }),
            );
            for i in 2..=20u8 {
                st.hl_user_fills.insert(
                    addr(i),
                    Ok(HyperliquidPage {
                        items: vec![sample_fill(addr(i), now_ms - 1_000, u64::from(i))],
                        truncated: false,
                    }),
                );
            }
        }

        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        for i in 1..=20u8 {
            let mut d = WalletDraft::new(addr(i));
            d.stream_mode = Some(WalletStreamMode::RestPoll);
            book.add_wallet(d).expect("add");
        }
        let clock = Arc::new(ManualWalletClock::new(now_ms));
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(clock),
        );
        let _lease = coord.register_pane(wallet_interest(Some(addr(1)), DomainTab::Positions, 1));

        coord.fetch_wallet_tier1(addr(1)).await;
        coord.fetch_wallet_tier2(addr(1)).await;

        coord.read_state(|s| {
            let w = s.wallets.get(&addr(1)).expect("wallet state");
            assert!(w.perp_state.is_some());
            assert!(w.spot_state.is_some());
            assert!(w.faults.status(EndpointKind::VaultEquities).is_failed());
            assert!(w.faults.status(EndpointKind::Clearinghouse).is_fresh());
        });
        assert_eq!(
            coord.effective_stream_status(addr(1)).health,
            StreamHealth::Degraded
        );

        hub.state.write().hl_vault_equities.insert(
            addr(1),
            Ok(vec![HyperliquidVaultEquity {
                vault_address: addr(99),
                equity: Decimal::new(5_000, 0),
                locked_until: None,
            }]),
        );
        coord.fetch_wallet_tier2(addr(1)).await;
        coord.read_state(|s| {
            let w = s.wallets.get(&addr(1)).unwrap();
            assert!(!w.faults.status(EndpointKind::VaultEquities).is_failed());
            assert_eq!(w.vault_equities.len(), 1);
        });

        assert!(
            coord
                .ensure_history_window(addr(1), HistoryWindow::D90)
                .await
        );
        assert!(
            !coord
                .ensure_history_window(addr(1), HistoryWindow::D30)
                .await
        );
        assert!(
            !coord
                .ensure_history_window(addr(1), HistoryWindow::H24)
                .await
        );
        coord.read_state(|s| {
            let h = s.wallet_histories.get(&addr(1)).expect("history");
            assert!(h.watermark(HistoryTableKind::Fills).exhausted_left);
            assert_eq!(h.fills.len(), 1);
        });

        for i in 2..=20u8 {
            coord
                .ensure_history_table_once(addr(i), HistoryTableKind::Fills, HistoryWindow::D7)
                .await;
        }
        coord.read_state(|s| {
            assert!(s.wallet_histories.len() <= MAX_CACHED_WALLET_HISTORIES);
            assert!(s.wallet_histories.contains_key(&addr(1)));
            assert!(s.wallet_histories.contains_key(&addr(20)));
            assert!(!s.wallet_histories.contains_key(&addr(2)));
        });
        coord.shutdown();
    });
}

#[test]
fn gap_detected_triggers_recovery_and_live_fills_dedup_with_rest() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let now_ms = 1_700_000_000_000i64;
        {
            let mut st = hub.state.write();
            st.hl_perp_states
                .insert(addr(1), Ok(HyperliquidPerpetualState::default()));
            st.hl_spot_states
                .insert(addr(1), Ok(HyperliquidSpotState::default()));
            st.hl_user_fills.insert(
                addr(1),
                Ok(HyperliquidPage {
                    items: vec![sample_fill(addr(1), now_ms + 1_000, 77)],
                    truncated: false,
                }),
            );
        }
        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        book.add_wallet(WalletDraft::new(addr(1))).expect("add");
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(Arc::new(ManualWalletClock::new(now_ms + 2_000))),
        );
        let _lease = coord.register_pane(wallet_interest(Some(addr(1)), DomainTab::Activity, 1));

        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        {
            let st = hub.state.read();
            for prod in &st.hl_clearinghouse_producers {
                prod.mark_gap();
            }
            for prod in &st.hl_user_fills_producers {
                let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
                    is_snapshot: false,
                    fills: vec![sample_fill(addr(1), now_ms + 1_000, 77)],
                });
            }
        }

        tokio::time::sleep(Duration::from_millis(40)).await;
        coord.read_state(|s| {
            assert!(s.gap_resync_count >= 1);
            assert_eq!(s.activity_ring.len(), 1);
            let h = s.wallet_histories.get(&addr(1)).expect("history");
            assert_eq!(h.fills.len(), 1);
            assert_eq!(h.fills[0].tid, 77);
        });
        coord.shutdown();
    });
}

#[test]
fn multi_pane_coordination_disconnect_gate_and_staggered_rest_poll() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        {
            let mut st = hub.state.write();
            for i in 1..=10u8 {
                st.hl_perp_states
                    .insert(addr(i), Ok(HyperliquidPerpetualState::default()));
                st.hl_spot_states
                    .insert(addr(i), Ok(HyperliquidSpotState::default()));
            }
        }
        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        for i in 1..=7u8 {
            book.add_wallet(WalletDraft::new(addr(i))).expect("ws");
        }
        for i in 8..=10u8 {
            let mut d = WalletDraft::new(addr(i));
            d.stream_mode = Some(WalletStreamMode::RestPoll);
            book.add_wallet(d).expect("rest");
        }

        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(Arc::new(ManualWalletClock::new(1_700_000_000_000))),
        );

        let lease1 = coord.register_pane(wallet_interest(Some(addr(8)), DomainTab::Positions, 1));
        let lease2 = coord.register_pane(wallet_interest(Some(addr(9)), DomainTab::Positions, 2));

        let snap = coord.slot_snapshot();
        assert_eq!(snap.active_ws_count, 8);
        assert_eq!(snap.temp_focus_ws, vec![addr(9)]);
        assert_eq!(snap.rest_focused, vec![addr(8)]);
        assert_eq!(snap.rest_background, vec![addr(10)]);

        let polled = coord.step_rest_poll_once().await;
        assert!(polled.contains(&addr(8)));
        assert!(polled.contains(&addr(10)));

        drop(lease2);
        let after_drop = coord.slot_snapshot();
        assert_eq!(after_drop.active_ws_count, 8);
        assert_eq!(after_drop.temp_focus_ws, vec![addr(8)]);

        coord.set_venue_loaded(false);
        assert_eq!(coord.slot_snapshot().active_ws_count, 0);
        book.add_wallet(WalletDraft::new(addr(11)))
            .expect("address book remains editable while disconnected");
        assert_eq!(book.load().document.wallets.len(), 11);

        drop(lease1);
        coord.shutdown();
    });
}

struct InterceptingWalletSource {
    inner: Arc<InMemoryMarketHub>,
    recorded_fill_ranges: parking_lot::Mutex<Vec<(i64, i64)>>,
    dense_threshold_ms: i64,
    gate: Option<Arc<tokio::sync::Notify>>,
    fills_override: parking_lot::Mutex<Vec<HyperliquidUserFill>>,
}

impl InterceptingWalletSource {
    fn new(inner: Arc<InMemoryMarketHub>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            recorded_fill_ranges: parking_lot::Mutex::new(Vec::new()),
            dense_threshold_ms: i64::MAX,
            gate: None,
            fills_override: parking_lot::Mutex::new(Vec::new()),
        })
    }
}

impl HyperliquidWalletSource for InterceptingWalletSource {
    fn spot_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<'_, Result<HyperliquidSpotState, MarketError>> {
        self.inner.spot_state(route, address)
    }

    fn perpetual_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>> {
        self.inner.perpetual_state(route, address)
    }

    fn spot_pairs(
        &self,
        route: VenueRoute,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Vec<market_model::hyperliquid::HyperliquidSpotPair>, MarketError>,
    > {
        self.inner.spot_pairs(route)
    }

    fn open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Vec<market_model::hyperliquid::HyperliquidOpenOrder>, MarketError>,
    > {
        self.inner.open_orders(routes, address)
    }

    fn historical_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<HyperliquidPage<market_model::hyperliquid::HyperliquidHistoricalOrder>, MarketError>,
    > {
        self.inner.historical_orders(routes, address)
    }

    fn user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> futures::future::BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>>
    {
        self.inner.user_fills(routes, address, aggregate_by_time)
    }

    fn user_fills_by_time(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> futures::future::BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>>
    {
        let start_ms = start.as_i64();
        let end_ms = end.as_i64();
        self.recorded_fill_ranges.lock().push((start_ms, end_ms));
        let gate = self.gate.clone();
        let dense_threshold = self.dense_threshold_ms;
        let items: Vec<HyperliquidUserFill> = self
            .fills_override
            .lock()
            .iter()
            .filter(|f| {
                f.address == address
                    && f.timestamp.as_i64() >= start_ms
                    && f.timestamp.as_i64() <= end_ms
            })
            .cloned()
            .collect();
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            let span = end_ms.saturating_sub(start_ms);
            let truncated = span > dense_threshold;
            Ok(HyperliquidPage { items, truncated })
        })
    }

    fn user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: Option<UnixMillis>,
    ) -> futures::future::BoxFuture<
        '_,
        Result<HyperliquidPage<market_model::hyperliquid::HyperliquidLedgerEvent>, MarketError>,
    > {
        self.inner.user_ledger(routes, address, start, end)
    }

    fn user_portfolio(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<market_model::hyperliquid::HyperliquidPortfolio, MarketError>,
    > {
        self.inner.user_portfolio(routes, address)
    }

    fn user_funding(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> futures::future::BoxFuture<
        '_,
        Result<HyperliquidPage<market_model::hyperliquid::HyperliquidFundingEvent>, MarketError>,
    > {
        self.inner.user_funding(routes, address, start, end)
    }

    fn user_vault_equities(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<'_, Result<Vec<HyperliquidVaultEquity>, MarketError>> {
        self.inner.user_vault_equities(routes, address)
    }

    fn user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Vec<market_model::hyperliquid::HyperliquidTwapSliceFill>, MarketError>,
    > {
        self.inner.user_twap_slice_fills(routes, address)
    }

    fn user_abstraction(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<market_model::hyperliquid::HyperliquidUserAbstraction, MarketError>,
    > {
        self.inner.user_abstraction(route, address)
    }

    fn borrow_lend_user_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<market_model::hyperliquid::HyperliquidBorrowLendUserState, MarketError>,
    > {
        self.inner.borrow_lend_user_state(route, address)
    }

    fn delegator_summary(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<market_model::hyperliquid::HyperliquidDelegatorSummary, MarketError>,
    > {
        self.inner.delegator_summary(route, address)
    }

    fn delegations(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Vec<market_model::hyperliquid::HyperliquidDelegation>, MarketError>,
    > {
        self.inner.delegations(route, address)
    }

    fn delegator_rewards(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Vec<market_model::hyperliquid::HyperliquidDelegatorReward>, MarketError>,
    > {
        self.inner.delegator_rewards(route, address)
    }

    fn vault_details(
        &self,
        route: VenueRoute,
        vault_address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<Option<Arc<market_model::hyperliquid::HyperliquidVaultDetails>>, MarketError>,
    > {
        self.inner.vault_details(route, vault_address)
    }

    fn sub_accounts(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<'_, Result<Vec<HyperliquidSubAccount>, MarketError>> {
        self.inner.sub_accounts(routes, address)
    }

    fn user_role(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<market_model::hyperliquid::HyperliquidUserRole, MarketError>,
    > {
        self.inner.user_role(route, address)
    }

    fn user_fees(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<market_model::hyperliquid::HyperliquidUserFees, MarketError>,
    > {
        self.inner.user_fees(route, address)
    }

    fn subscribe_clearinghouse_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_clearinghouse_state(routes, address)
    }

    fn subscribe_spot_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_spot_state(routes, address)
    }

    fn subscribe_open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_open_orders(routes, address)
    }

    fn subscribe_user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_user_fills(routes, address)
    }

    fn subscribe_user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_user_ledger(routes, address)
    }

    fn subscribe_user_fundings(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_user_fundings(routes, address)
    }

    fn subscribe_user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_user_twap_slice_fills(routes, address)
    }

    fn subscribe_twap_states(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_twap_states(routes, address)
    }

    fn subscribe_user_twap_history(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_user_twap_history(routes, address)
    }

    fn subscribe_fast_contexts(
        &self,
        routes: Vec<VenueRoute>,
    ) -> futures::future::BoxFuture<
        '_,
        Result<data_core::stream::DataStream<HyperliquidWalletUpdate>, MarketError>,
    > {
        self.inner.subscribe_fast_contexts(routes)
    }
}

#[test]
fn backward_chunking_halves_dense_chunks_without_holes_and_ws_promotion_catches_up_right_tail() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let now_ms = 1_700_000_000_000i64;
        let w = addr(9);
        {
            let mut st = hub.state.write();
            st.hl_perp_states.insert(
                w,
                Ok(HyperliquidPerpetualState {
                    collateral_token: SmolStr::new("USDC"),
                    margin_summary: HyperliquidMarginSummary {
                        account_value: Decimal::new(12_345, 0),
                        ..HyperliquidMarginSummary::default()
                    },
                    ..HyperliquidPerpetualState::default()
                }),
            );
            st.hl_spot_states
                .insert(w, Ok(HyperliquidSpotState::default()));
        }
        let interceptor = Arc::new(InterceptingWalletSource {
            inner: Arc::clone(&hub),
            recorded_fill_ranges: parking_lot::Mutex::new(Vec::new()),
            dense_threshold_ms: 12 * 3_600_000,
            gate: None,
            fills_override: parking_lot::Mutex::new(vec![
                sample_fill(w, now_ms - 20 * 3_600_000, 101),
                sample_fill(w, now_ms - 4 * 3_600_000, 102),
                sample_fill(w, now_ms + 30_000, 103),
            ]),
        });
        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        for i in 1..=8u8 {
            book.add_wallet(WalletDraft::new(addr(i))).expect("ws");
        }
        let mut d = WalletDraft::new(w);
        d.stream_mode = Some(WalletStreamMode::RestPoll);
        book.add_wallet(d).expect("rest");

        let clock = Arc::new(ManualWalletClock::new(now_ms));
        let sources = CoordinatorSources {
            wallet_source: Some(Arc::clone(&interceptor) as Arc<dyn HyperliquidWalletSource>),
            market_source: Some(Arc::clone(&hub) as Arc<dyn MarketDataSource>),
            catalog: Some(Arc::clone(&hub) as Arc<dyn CatalogReader>),
            venue_directory: Some(Arc::clone(&hub) as Arc<dyn VenueDirectory>),
        };
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources,
            Some(Arc::clone(&clock) as Arc<dyn crate::clock::WalletClock>),
        );

        let lease = coord.register_pane(wallet_interest(Some(w), DomainTab::Positions, 1));
        tokio::time::sleep(Duration::from_millis(25)).await;
        coord.read_state(|s| {
            let st = s.wallets.get(&w).unwrap();
            assert!(st.perp_state.is_some());
        });

        assert!(
            coord
                .ensure_history_table_once(w, HistoryTableKind::Fills, HistoryWindow::H24)
                .await
        );
        {
            let ranges = interceptor.recorded_fill_ranges.lock();
            assert!(ranges.len() >= 3);
            assert_eq!(ranges[0], (now_ms - 86_400_000, now_ms));
            assert_eq!(ranges[1], (now_ms - 43_200_000, now_ms));
            assert_eq!(ranges[2], (now_ms - 86_400_000, now_ms - 43_200_000));
        }
        coord.read_state(|s| {
            let h = s.wallet_histories.get(&w).unwrap();
            assert_eq!(
                h.fills.iter().map(|f| f.tid).collect::<Vec<_>>(),
                vec![101, 102]
            );
            assert!(!h.fills_wm.ws_continuous);
            assert_eq!(h.fills_wm.covered_start_ms, Some(now_ms - 86_400_000));
            assert_eq!(h.fills_wm.covered_end_ms, Some(now_ms));
        });

        clock.advance_ms(60_000);
        book.swap_ws_slot(w, addr(1)).expect("promote w to ws");
        coord.reconcile_now();
        tokio::time::sleep(Duration::from_millis(40)).await;

        coord.read_state(|s| {
            let h = s.wallet_histories.get(&w).unwrap();
            assert_eq!(
                h.fills.iter().map(|f| f.tid).collect::<Vec<_>>(),
                vec![101, 102, 103]
            );
            assert!(h.fills_wm.ws_continuous);
            assert_eq!(h.fills_wm.covered_end_ms, Some(now_ms + 60_000));
        });

        drop(lease);
        coord.shutdown();
    });
}

#[test]
fn multi_pane_singleflight_waiters_keep_task_alive_until_last_pane_leaves() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let notify = Arc::new(tokio::sync::Notify::new());
        let mut interceptor_raw = InterceptingWalletSource::new(Arc::clone(&hub));
        Arc::get_mut(&mut interceptor_raw).unwrap().gate = Some(Arc::clone(&notify));
        let interceptor = interceptor_raw;

        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        book.add_wallet(WalletDraft::new(addr(1))).expect("w1");

        let sources = CoordinatorSources {
            wallet_source: Some(Arc::clone(&interceptor) as Arc<dyn HyperliquidWalletSource>),
            market_source: Some(Arc::clone(&hub) as Arc<dyn MarketDataSource>),
            catalog: Some(Arc::clone(&hub) as Arc<dyn CatalogReader>),
            venue_directory: Some(Arc::clone(&hub) as Arc<dyn VenueDirectory>),
        };
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources,
            Some(Arc::new(ManualWalletClock::new(1_700_000_000_000))),
        );

        let lease1 = coord.register_pane(wallet_interest(Some(addr(1)), DomainTab::Activity, 1));
        tokio::task::yield_now().await;
        assert!(coord.inflight_history_count() >= 1);

        let lease2 = coord.register_pane(wallet_interest(Some(addr(1)), DomainTab::Activity, 2));
        tokio::task::yield_now().await;
        assert_eq!(interceptor.recorded_fill_ranges.lock().len(), 1);

        drop(lease1);
        tokio::task::yield_now().await;
        assert!(coord.inflight_history_count() >= 1);

        drop(lease2);
        tokio::task::yield_now().await;
        assert_eq!(coord.inflight_history_count(), 0);

        notify.notify_waiters();
        coord.shutdown();
    });
}
