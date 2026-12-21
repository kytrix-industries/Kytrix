use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidMarginSummary, HyperliquidOpenOrder,
        HyperliquidOrderKind, HyperliquidPerpetualState, HyperliquidPortfolio,
        HyperliquidPortfolioPeriod, HyperliquidPortfolioPoint, HyperliquidPortfolioSeries,
        HyperliquidSpotState, HyperliquidUserFill, HyperliquidVaultEquity, HyperliquidWalletUpdate,
    },
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::TradeSide,
    memory::InMemoryMarketHub,
    venue::{
        CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, ScopeDescriptor,
        VenueId, VenueRoute,
    },
};
use smol_str::SmolStr;
use ui::runtime::types::Dispatcher;

use super::{
    clock::ManualWalletClock,
    config::{HistoryWindow, MAX_WALLET_ADDRESSES},
    service::{
        HistoryFetchKind, HyperliquidWalletService, PORTFOLIO_REFRESH_INTERVAL_MS,
        POST_ACTIVITY_DEBOUNCE_MS, WalletServiceEvent, WalletStreamKey, normalize_dex_name,
    },
};

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

fn setup_hub() -> Arc<InMemoryMarketHub> {
    let hub = Arc::new(InMemoryMarketHub::new());
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let wallet_caps = CapabilitySet::EMPTY.with(CapabilityId::Wallet);

    let scopes = vec![
        ScopeDescriptor {
            route: spot_route.clone(),
            capabilities: wallet_caps,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: perp_route.clone(),
            capabilities: wallet_caps,
            has_catalog: true,
        },
    ];
    let listings = vec![
        ListingInfo {
            key: ListingKey::new(spot_route, "HYPE/USDC"),
            instrument: Instrument::Spot {
                base: SmolStr::new_static("HYPE"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: None,
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@107"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 2),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: wallet_caps,
        },
        ListingInfo {
            key: ListingKey::new(perp_route, "BTC/USDC:USDC"),
            instrument: Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC"),
            price_tick: Decimal::new(1, 1),
            qty_step: Decimal::new(1, 4),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: wallet_caps,
        },
    ];
    hub.set_catalog(scopes, listings);
    hub
}

#[test]
fn single_shared_fast_ctx_across_10_wallets_and_detail_unsubscribes_on_leave() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let clock = Arc::new(ManualWalletClock::new(1_750_000_000_000));
        let mut service = HyperliquidWalletService::new(
            hub.clone(),
            hub.clone(),
            clock,
            handle,
            Dispatcher::new(),
        );

        for i in 1..=MAX_WALLET_ADDRESSES {
            service.start_wallet_core(EvmAddress::from_bytes([i as u8; 20]), i as u64);
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut snapshots = 0usize;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if matches!(ev, WalletServiceEvent::WalletCoreSnapshot { .. }) {
                    snapshots += 1;
                }
            }
            if snapshots == MAX_WALLET_ADDRESSES {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(snapshots, MAX_WALLET_ADDRESSES);

        let counts = hub.hl_sub_counts();
        assert_eq!(counts.fast_ctx.created, 1);
        assert_eq!(counts.fast_ctx.active, 1);
        assert_eq!(counts.clearinghouse.active, MAX_WALLET_ADDRESSES);
        assert_eq!(counts.spot.active, MAX_WALLET_ADDRESSES);
        assert_eq!(counts.user_fills.active, MAX_WALLET_ADDRESSES);
        assert_eq!(counts.user_ledger.active, MAX_WALLET_ADDRESSES);
        assert_eq!(counts.open_orders.active, 0);

        let w1 = EvmAddress::from_bytes([1; 20]);
        service.start_detail_live(w1, 1);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_detail = false;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if matches!(ev, WalletServiceEvent::DetailLiveSnapshot { .. }) {
                    got_detail = true;
                }
            }
            if got_detail {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(got_detail);
        let detail_counts = hub.hl_sub_counts();
        assert_eq!(detail_counts.open_orders.active, 1);
        assert_eq!(detail_counts.user_fundings.active, 1);
        assert_eq!(detail_counts.user_twap_slice_fills.active, 1);

        service.stop_detail_live();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let c = hub.hl_sub_counts();
            if c.open_orders.active == 0
                && c.user_fundings.active == 0
                && c.user_twap_slice_fills.active == 0
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let after_leave = hub.hl_sub_counts();
        assert_eq!(after_leave.open_orders.active, 0);
        assert_eq!(after_leave.user_fundings.active, 0);
        assert_eq!(after_leave.user_twap_slice_fills.active, 0);

        let fast_ctx_item = HyperliquidWalletUpdate::FastAssetContexts {
            contexts: Arc::from([HyperliquidAssetContext {
                listing: ListingKey::new(
                    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                    "BTC/USDC:USDC",
                ),
                mark_price: Some(Decimal::from(70_000)),
                mid_price: None,
            }]),
        };
        let _ = hub.state.read().hl_fast_ctx_producers[0].try_push(fast_ctx_item);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_fast = false;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if matches!(ev, WalletServiceEvent::FastAssetContexts { .. }) {
                    got_fast = true;
                }
            }
            if got_fast {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(got_fast);

        service.stop_all();
    });
}

#[test]
fn rest_hip3_dex_name_strips_perp_dex_prefix() {
    assert_eq!(normalize_dex_name("perp-dex/xyz"), "xyz");
    assert_eq!(normalize_dex_name("xyz"), "xyz");

    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryMarketHub::new());
        let core_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
        let wallet_caps = CapabilitySet::EMPTY.with(CapabilityId::Wallet);
        hub.set_catalog(
            vec![
                ScopeDescriptor {
                    route: core_route,
                    capabilities: wallet_caps,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: dex_route,
                    capabilities: wallet_caps,
                    has_catalog: true,
                },
            ],
            Vec::new(),
        );
        let addr = EvmAddress::from_bytes([8; 20]);
        hub.state.write().hl_perp_states.insert(
            addr,
            Ok(HyperliquidPerpetualState {
                margin_summary: HyperliquidMarginSummary {
                    account_value: Decimal::from(5_000),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );

        let clock = Arc::new(ManualWalletClock::new(1_750_000_000_000));
        let mut service =
            HyperliquidWalletService::new(hub.clone(), hub, clock, handle, Dispatcher::new());
        service.start_wallet_core(addr, 1);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut dex_names = Vec::new();
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if let WalletServiceEvent::WalletCoreSnapshot { perp, .. } = ev {
                    dex_names = perp.dex_states.iter().map(|d| d.dex.clone()).collect();
                }
            }
            if !dex_names.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(dex_names, vec![SmolStr::new_static("xyz")]);
        service.stop_all();
    });
}

#[test]
fn deterministic_clock_drives_debounce_periodic_and_gap_recovery() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = setup_hub();
        let addr = EvmAddress::from_bytes([7; 20]);
        {
            let mut st = hub.state.write();
            st.hl_portfolios.insert(
                addr,
                Ok(HyperliquidPortfolio {
                    periods: vec![HyperliquidPortfolioSeries {
                        period: HyperliquidPortfolioPeriod::Week,
                        account_value_history: vec![HyperliquidPortfolioPoint {
                            timestamp: UnixMillis::new(1_750_000_000_000).expect("ts"),
                            value: Decimal::from(10_000),
                        }],
                        pnl_history: Vec::new(),
                        volume: Decimal::ZERO,
                    }],
                }),
            );
            st.hl_vault_equities.insert(
                addr,
                Ok(vec![HyperliquidVaultEquity {
                    vault_address: addr,
                    equity: Decimal::from(500),
                    locked_until: None,
                }]),
            );
        }

        let clock = Arc::new(ManualWalletClock::new(1_750_000_000_000));
        let mut service = HyperliquidWalletService::new(
            hub.clone(),
            hub.clone(),
            clock.clone(),
            handle,
            Dispatcher::new(),
        );
        service.start_wallet_core(addr, 1);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_snap = false;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if matches!(ev, WalletServiceEvent::WalletCoreSnapshot { .. }) {
                    got_snap = true;
                }
            }
            if got_snap {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(got_snap);

        let fill = HyperliquidUserFill {
            address: addr,
            listing: ListingKey::new(
                VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                "BTC/USDC:USDC",
            ),
            tid: 99,
            oid: 1,
            hash: SmolStr::new_static("0x99"),
            timestamp: UnixMillis::new(1_750_000_000_500).expect("ts"),
            side: TradeSide::Buy,
            quantity: Decimal::ONE,
            price: Decimal::from(60_000),
            start_position: Decimal::ZERO,
            closed_pnl: Decimal::ZERO,
            fee: Decimal::ONE,
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: false,
            direction: None,
        };
        let _ = hub.state.read().hl_user_fills_producers[0].try_push(
            HyperliquidWalletUpdate::UserFills {
                is_snapshot: false,
                fills: vec![fill.clone()],
            },
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = service.drain_events();

        hub.state.write().hl_vault_equities.insert(
            addr,
            Ok(vec![HyperliquidVaultEquity {
                vault_address: addr,
                equity: Decimal::from(1_500),
                locked_until: None,
            }]),
        );

        clock.advance_ms(POST_ACTIVITY_DEBOUNCE_MS);
        service.notify_clock_changed();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut refreshed_equity = None;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if let WalletServiceEvent::PortfolioAndVaultsRefreshed { vaults, .. } = ev {
                    refreshed_equity = vaults.first().map(|v| v.equity);
                }
            }
            if refreshed_equity.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(refreshed_equity, Some(Decimal::from(1_500)));

        hub.state.write().hl_vault_equities.insert(
            addr,
            Ok(vec![HyperliquidVaultEquity {
                vault_address: addr,
                equity: Decimal::from(2_200),
                locked_until: None,
            }]),
        );
        clock.advance_ms(PORTFOLIO_REFRESH_INTERVAL_MS);
        service.notify_clock_changed();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut periodic_equity = None;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if let WalletServiceEvent::PortfolioAndVaultsRefreshed { vaults, .. } = ev {
                    periodic_equity = vaults.first().map(|v| v.equity);
                }
            }
            if periodic_equity.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(periodic_equity, Some(Decimal::from(2_200)));

        hub.state.write().hl_perp_states.insert(
            addr,
            Ok(HyperliquidPerpetualState {
                margin_summary: HyperliquidMarginSummary {
                    account_value: Decimal::from(42_000),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
        hub.state
            .write()
            .hl_spot_states
            .insert(addr, Ok(HyperliquidSpotState::default()));
        hub.state.write().hl_user_fills.insert(addr, Ok(vec![fill]));

        hub.state.read().hl_clearinghouse_producers[0].mark_gap();
        hub.state.read().hl_user_fills_producers[0].mark_gap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_ch_backfill = false;
        let mut saw_fills_backfill = false;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                match ev {
                    WalletServiceEvent::ClearinghouseUpdate {
                        state,
                        is_backfill: true,
                        ..
                    } if state.margin_summary.account_value == Decimal::from(42_000) => {
                        saw_ch_backfill = true;
                    }
                    WalletServiceEvent::UserFillsUpdate {
                        is_backfill: true,
                        fills,
                        ..
                    } if !fills.is_empty() => {
                        saw_fills_backfill = true;
                    }
                    _ => {}
                }
            }
            if saw_ch_backfill && saw_fills_backfill {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_ch_backfill);
        assert!(saw_fills_backfill);

        service.start_detail_live(addr, 1);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_detail = false;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if matches!(ev, WalletServiceEvent::DetailLiveSnapshot { .. }) {
                    got_detail = true;
                }
            }
            if got_detail {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(got_detail);

        hub.state.write().hl_open_orders.insert(
            addr,
            Ok(vec![HyperliquidOpenOrder {
                listing: ListingKey::new(
                    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                    "BTC/USDC:USDC",
                ),
                dex: None,
                order_id: 55,
                side: TradeSide::Buy,
                quantity: Decimal::ONE,
                orig_quantity: None,
                price: Decimal::from(50_000),
                kind: HyperliquidOrderKind::Limit,
                reduce_only: false,
                is_trigger: false,
                is_position_tpsl: false,
                timestamp: UnixMillis::new(1_750_000_001_000).expect("ts"),
            }]),
        );
        hub.state.read().hl_open_orders_producers[0].mark_gap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_orders_backfill = false;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if let WalletServiceEvent::OpenOrdersUpdate {
                    replace_all: true,
                    orders,
                    ..
                } = ev
                    && orders.len() == 1
                    && orders[0].order_id == 55
                {
                    saw_orders_backfill = true;
                }
            }
            if saw_orders_backfill {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_orders_backfill);

        service.request_detail_history(addr, HistoryFetchKind::Fills, HistoryWindow::D7, 1);
        service.request_detail_history(addr, HistoryFetchKind::Fills, HistoryWindow::D90, 2);
        assert!(
            !service.is_stream_active(&WalletStreamKey::DetailHistoryFetch {
                address: addr,
                kind: HistoryFetchKind::Fills,
                window: HistoryWindow::D7,
            })
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_90d = false;
        while Instant::now() < deadline {
            for ev in service.drain_events() {
                if matches!(
                    ev,
                    WalletServiceEvent::DetailHistoryLoaded {
                        window: HistoryWindow::D90,
                        generation: 2,
                        ..
                    }
                ) {
                    got_90d = true;
                }
            }
            if got_90d {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(got_90d);

        service.stop_all();
    });
}
