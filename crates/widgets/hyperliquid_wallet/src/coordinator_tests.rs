use std::sync::Arc;

use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidMarginSummary, HyperliquidPage, HyperliquidPerpetualState, HyperliquidSpotState,
        HyperliquidUserFill, HyperliquidVaultEquity, HyperliquidWalletUpdate,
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
    config::{DomainTab, HistoryWindow},
    coordinator::{
        CoordinatorConfig, CoordinatorSources, HyperliquidWalletCoordinator, PaneInterest,
    },
    model::{EffectiveStreamKind, EndpointKind, StreamHealth},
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

        let lease1 = coord.register_pane(PaneInterest {
            visible: true,
            focused_wallet: Some(addr(7)),
            active_tab: DomainTab::Overview,
            history_window: HistoryWindow::D7,
            focus_seq: 1,
        });
        let snap = coord.slot_snapshot();
        assert_eq!(snap.permanent_ws.len(), 6);
        assert_eq!(snap.temp_focus_ws, vec![addr(7)]);
        assert_eq!(snap.active_ws_count, 7);
        assert_eq!(
            coord.effective_stream_status(addr(7)).effective,
            EffectiveStreamKind::TemporaryFocusWs
        );

        lease1.update(PaneInterest {
            visible: true,
            focused_wallet: None,
            active_tab: DomainTab::Overview,
            history_window: HistoryWindow::D7,
            focus_seq: 2,
        });
        assert_eq!(
            coord.effective_stream_status(addr(7)).effective,
            EffectiveStreamKind::RestBackground
        );

        book.add_wallet(WalletDraft::new(addr(8))).expect("ws 7");
        book.add_wallet(WalletDraft::new(addr(9))).expect("ws 8");
        book.add_wallet(WalletDraft::new(addr(10)))
            .expect("rest 10");
        assert_eq!(book.load().document.permanent_ws_count(), 8);

        lease1.update(PaneInterest {
            visible: true,
            focused_wallet: Some(addr(10)),
            active_tab: DomainTab::Positions,
            history_window: HistoryWindow::D7,
            focus_seq: 3,
        });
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
fn decoupled_endpoints_isolate_single_failures_and_covering_history_caches() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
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
                    items: vec![HyperliquidUserFill {
                        address: addr(1),
                        listing: ListingKey::new(
                            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                            "BTC/USDC:USDC",
                        ),
                        tid: 1,
                        oid: 1,
                        hash: None,
                        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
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
                    }],
                    truncated: true,
                }),
            );
        }

        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        book.add_wallet(WalletDraft::new(addr(1))).expect("add");
        let clock = Arc::new(ManualWalletClock::new(1_700_000_000_000));
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(clock),
        );
        let _lease = coord.register_pane(PaneInterest {
            visible: true,
            focused_wallet: Some(addr(1)),
            active_tab: DomainTab::Overview,
            history_window: HistoryWindow::D7,
            focus_seq: 1,
        });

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
            let w = s.wallets.get(&addr(1)).unwrap();
            assert!(w.fills_truncated);
        });
        coord.shutdown();
    });
}

#[test]
fn gap_detected_triggers_recovery_and_live_fills_populate_ring() {
    let rt = build_rt();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        {
            let mut st = hub.state.write();
            st.hl_perp_states
                .insert(addr(1), Ok(HyperliquidPerpetualState::default()));
            st.hl_spot_states
                .insert(addr(1), Ok(HyperliquidSpotState::default()));
        }
        let book = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
        book.add_wallet(WalletDraft::new(addr(1))).expect("add");
        let coord = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::deterministic_test(),
            handle,
            Arc::clone(&book),
            sources_from(&hub),
            Some(Arc::new(ManualWalletClock::new(1_700_000_000_000))),
        );
        let _lease = coord.register_pane(PaneInterest {
            visible: true,
            focused_wallet: Some(addr(1)),
            active_tab: DomainTab::Activity,
            history_window: HistoryWindow::D7,
            focus_seq: 1,
        });

        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        {
            let st = hub.state.read();
            for prod in &st.hl_clearinghouse_producers {
                prod.mark_gap();
            }
            for prod in &st.hl_user_fills_producers {
                let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
                    is_snapshot: false,
                    fills: vec![HyperliquidUserFill {
                        address: addr(1),
                        listing: ListingKey::new(
                            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                            "ETH/USDC:USDC",
                        ),
                        tid: 77,
                        oid: 88,
                        hash: None,
                        timestamp: UnixMillis::new(1_700_000_001_000).unwrap(),
                        side: TradeSide::Buy,
                        quantity: Decimal::new(2, 0),
                        price: Decimal::new(3_000, 0),
                        start_position: Decimal::ZERO,
                        closed_pnl: Decimal::ZERO,
                        fee: Decimal::new(3, 0),
                        fee_token: SmolStr::new("USDC"),
                        builder_fee: None,
                        twap_id: None,
                        crossed: true,
                        liquidation: None,
                        direction: None,
                    }],
                });
            }
        }

        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        coord.read_state(|s| {
            assert!(s.gap_resync_count >= 1);
            assert_eq!(s.activity_ring.len(), 1);
            assert_eq!(s.activity_ring[0].coin.as_deref(), Some("ETH"));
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

        let lease1 = coord.register_pane(PaneInterest {
            visible: true,
            focused_wallet: Some(addr(8)),
            active_tab: DomainTab::Overview,
            history_window: HistoryWindow::D7,
            focus_seq: 1,
        });
        let lease2 = coord.register_pane(PaneInterest {
            visible: true,
            focused_wallet: Some(addr(9)),
            active_tab: DomainTab::Positions,
            history_window: HistoryWindow::D7,
            focus_seq: 2,
        });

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
