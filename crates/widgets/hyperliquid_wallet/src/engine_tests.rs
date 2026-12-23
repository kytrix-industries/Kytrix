use ahash::AHashSet;
use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidFundingEvent,
        HyperliquidHistoricalOrder, HyperliquidLedgerEvent, HyperliquidMarginSummary,
        HyperliquidOpenOrder, HyperliquidOrderKind, HyperliquidPerpetualPosition,
        HyperliquidPerpetualState, HyperliquidSpotBalance, HyperliquidSpotPair,
        HyperliquidSpotState, HyperliquidTransferDirection, HyperliquidTwapSliceFill,
        HyperliquidUserFill, HyperliquidVaultEquity,
    },
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{PositionSide, TradeSide},
    venue::{
        CapabilitySet, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use smol_str::SmolStr;

use super::{
    analytics::PriceOracle,
    config::{HyperliquidWalletConfig, SortDirection, WalletEntry, WalletSortKey},
    engine::{
        LIVE_FEED_MAX_ITEMS, LiveFeedCategory, LiveFeedFilter, LiveFeedStore, MAX_TABLE_ROWS,
        TableKind, TableQuery, TableSortColumn, TableViewProjection, WalletAccountState,
        WalletDirtyFlags, WalletEngine,
    },
    format::DisplayPrecision,
};

fn core_perp() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP)
}

fn core_spot() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT)
}

fn listing(route: VenueRoute, sym: &str) -> ListingKey {
    ListingKey::new(route, sym)
}

fn test_precision() -> DisplayPrecision {
    let scopes = vec![
        ScopeDescriptor {
            route: core_spot(),
            capabilities: CapabilitySet::EMPTY,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: core_perp(),
            capabilities: CapabilitySet::EMPTY,
            has_catalog: true,
        },
    ];
    let listings = vec![
        ListingInfo {
            key: listing(core_spot(), "HYPE/USDC"),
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
            capabilities: CapabilitySet::EMPTY,
        },
        ListingInfo {
            key: listing(core_spot(), "HYPE/USDT"),
            instrument: Instrument::Spot {
                base: SmolStr::new_static("HYPE"),
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@108"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 2),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: CapabilitySet::EMPTY,
        },
        ListingInfo {
            key: listing(core_perp(), "BTC/USDC:USDC"),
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
            capabilities: CapabilitySet::EMPTY,
        },
    ];
    let snap = market_model::instrument::CatalogSnapshot::new(1, scopes, listings);
    DisplayPrecision::from_snapshot(&snap, &[core_spot(), core_perp()]).expect("precision")
}

#[test]
fn fast_price_book_resolves_preferred_spot_quote_and_contexts() {
    let mut engine = WalletEngine::new();
    engine.set_precision(test_precision());
    engine.apply_spot_pairs(&[
        HyperliquidSpotPair {
            base: SmolStr::new_static("HYPE"),
            quote: SmolStr::new_static("USDT"),
        },
        HyperliquidSpotPair {
            base: SmolStr::new_static("HYPE"),
            quote: SmolStr::new_static("USDC"),
        },
    ]);

    let changed = engine.apply_fast_contexts(&[
        HyperliquidAssetContext {
            listing: listing(core_spot(), "HYPE/USDC"),
            mark_price: Some(Decimal::from(24)),
            mid_price: None,
        },
        HyperliquidAssetContext {
            listing: listing(core_spot(), "HYPE/USDT"),
            mark_price: Some(Decimal::from(26)),
            mid_price: None,
        },
        HyperliquidAssetContext {
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            mark_price: Some(Decimal::from(65_000)),
            mid_price: None,
        },
    ]);
    assert!(changed);
    assert_eq!(engine.price_book.spot_price("USDC"), Some(Decimal::ONE));
    assert_eq!(
        engine.price_book.spot_price("HYPE"),
        Some(Decimal::from(24))
    );
    assert_eq!(
        engine
            .price_book
            .listing_price(&listing(core_perp(), "BTC/USDC:USDC")),
        Some(Decimal::from(65_000))
    );
    assert!(!engine.apply_fast_contexts(&[HyperliquidAssetContext {
        listing: listing(core_perp(), "BTC/USDC:USDC"),
        mark_price: Some(Decimal::from(65_000)),
        mid_price: None,
    }]));
}

#[test]
fn per_dex_open_orders_replacement_preserves_other_dex_and_dedups_fills() {
    let addr = EvmAddress::from_bytes([1; 20]);
    let mut state = WalletAccountState::new(addr);

    let core_order = HyperliquidOpenOrder {
        listing: listing(core_perp(), "BTC/USDC:USDC"),
        dex: None,
        order_id: 1,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        orig_quantity: Some(Decimal::ONE),
        price: Decimal::from(60_000),
        kind: HyperliquidOrderKind::Limit,
        reduce_only: false,
        is_trigger: false,
        is_position_tpsl: false,
        timestamp: UnixMillis::new(1_000).expect("ts"),
    };
    let hip3_order = HyperliquidOpenOrder {
        listing: listing(
            VenueRoute::new(VenueId::Hyperliquid, "xyz"),
            "SOL/USDC:USDC",
        ),
        dex: Some(SmolStr::new_static("xyz")),
        order_id: 2,
        side: TradeSide::Sell,
        quantity: Decimal::from(10),
        orig_quantity: None,
        price: Decimal::from(150),
        kind: HyperliquidOrderKind::Limit,
        reduce_only: false,
        is_trigger: false,
        is_position_tpsl: false,
        timestamp: UnixMillis::new(2_000).expect("ts"),
    };

    state.replace_open_orders(None, vec![core_order.clone()]);
    state.replace_open_orders(Some(SmolStr::new_static("xyz")), vec![hip3_order]);
    assert_eq!(state.merged_open_orders.len(), 2);

    state.replace_open_orders(Some(SmolStr::new_static("xyz")), Vec::new());
    assert_eq!(state.merged_open_orders, vec![core_order]);

    let f = HyperliquidUserFill {
        address: addr,
        listing: listing(core_perp(), "BTC/USDC:USDC"),
        tid: 77,
        oid: 1,
        hash: SmolStr::new_static("0xh"),
        timestamp: UnixMillis::new(5_000).expect("ts"),
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::from(60_000),
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::from(2),
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: false,
        direction: Some(HyperliquidFillDirection::OpenLong),
    };
    assert_eq!(state.ingest_fills(vec![f.clone(), f]).len(), 1);
    assert_eq!(state.fills.len(), 1);
}

#[test]
fn live_feed_bounds_at_500_dedups_and_projects_filters() {
    let mut feed = LiveFeedStore::new();
    let w1 = EvmAddress::from_bytes([1; 20]);
    let w2 = EvmAddress::from_bytes([2; 20]);

    for i in 0..550u64 {
        let fill = HyperliquidUserFill {
            address: if i % 2 == 0 { w1 } else { w2 },
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            tid: i,
            oid: i,
            hash: SmolStr::new_static("0x1"),
            timestamp: UnixMillis::new(1_000_000 + i as i64 * 100).expect("ts"),
            side: TradeSide::Buy,
            quantity: Decimal::from(2),
            price: Decimal::from(50_000),
            start_position: if i == 549 {
                Decimal::from(-1)
            } else {
                Decimal::ZERO
            },
            closed_pnl: Decimal::ZERO,
            fee: Decimal::ZERO,
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: i == 548,
            direction: None,
        };
        feed.push_fill(fill);
    }
    assert_eq!(feed.len(), LIVE_FEED_MAX_ITEMS);
    assert_eq!(
        feed.get(0).expect("latest").timestamp.as_i64(),
        1_000_000 + 549 * 100
    );

    let ledger_deposit = HyperliquidLedgerEvent {
        address: w1,
        hash: SmolStr::new_static("0xdep"),
        kind: SmolStr::new_static("deposit"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::from(500_000)),
        value: Some(Decimal::from(500_000)),
        transfer_direction: Some(HyperliquidTransferDirection::Incoming),
        timestamp: UnixMillis::new(2_000_000).expect("ts"),
    };
    assert!(feed.push_ledger(ledger_deposit.clone()));
    assert!(!feed.push_ledger(ledger_deposit));

    let mut cfg = HyperliquidWalletConfig::default();
    let mut e1 = WalletEntry::new(w1);
    e1.tags = vec![SmolStr::new_static("whale")];
    cfg.wallets = vec![e1, WalletEntry::new(w2)];

    let mut out = Vec::new();
    let filter_transfers = LiveFeedFilter {
        wallet: None,
        tag: Some(SmolStr::new_static("whale")),
        category: LiveFeedCategory::Transfers,
        min_notional_usd: 100_000,
    };
    feed.project_indices(&filter_transfers, &cfg, &mut out);
    assert_eq!(out.len(), 1);
    assert!(feed.get(out[0]).expect("entry").is_transfer);

    let filter_liq_flips = LiveFeedFilter {
        wallet: None,
        tag: None,
        category: LiveFeedCategory::LiqAndFlips,
        min_notional_usd: 0,
    };
    feed.project_indices(&filter_liq_flips, &cfg, &mut out);
    assert_eq!(out.len(), 2);

    let mut active = AHashSet::new();
    active.insert(w1);
    feed.retain_wallets(&active);
    assert!(feed.entries().iter().all(|e| e.wallet == w1));
}

#[test]
fn table_view_projection_covers_all_9_detail_tables_and_2k_cap() {
    let addr = EvmAddress::from_bytes([5; 20]);
    let mut state = WalletAccountState::new(addr);
    let mut engine = WalletEngine::new();
    engine.set_precision(test_precision());

    state.set_clearinghouse(HyperliquidPerpetualState {
        margin_summary: HyperliquidMarginSummary {
            account_value: Decimal::from(50_000),
            ..Default::default()
        },
        positions: vec![
            HyperliquidPerpetualPosition {
                listing: listing(core_perp(), "BTC/USDC:USDC"),
                dex: None,
                size: Decimal::from(2),
                side: PositionSide::Long,
                entry_price: Some(Decimal::from(50_000)),
                mark_price: Some(Decimal::from(55_000)),
                liquidation_price: Some(Decimal::from(40_000)),
                position_value: Some(Decimal::from(110_000)),
                unrealized_pnl: Decimal::from(10_000),
                margin: Some(Decimal::from(10_000)),
                funding_since_open: Decimal::ZERO,
                leverage: None,
                return_on_equity: None,
                max_leverage: None,
            },
            HyperliquidPerpetualPosition {
                listing: listing(
                    VenueRoute::new(VenueId::Hyperliquid, "xyz"),
                    "SOL/USDC:USDC",
                ),
                dex: Some(SmolStr::new_static("xyz")),
                size: Decimal::from(100),
                side: PositionSide::Short,
                entry_price: Some(Decimal::from(150)),
                mark_price: Some(Decimal::from(160)),
                liquidation_price: Some(Decimal::from(200)),
                position_value: Some(Decimal::from(16_000)),
                unrealized_pnl: Decimal::from(-1_000),
                margin: Some(Decimal::from(3_000)),
                funding_since_open: Decimal::ZERO,
                leverage: None,
                return_on_equity: None,
                max_leverage: None,
            },
        ],
        ..Default::default()
    });
    state.set_spot(HyperliquidSpotState {
        balances: vec![
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("USDC"),
                total: Decimal::from(1_000),
                hold: Decimal::ZERO,
                entry_ntl: None,
            },
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("HYPE"),
                total: Decimal::from(1),
                hold: Decimal::ZERO,
                entry_ntl: None,
            },
        ],
    });
    engine.apply_spot_pairs(&[HyperliquidSpotPair {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
    }]);
    engine.apply_fast_contexts(&[HyperliquidAssetContext {
        listing: listing(core_spot(), "HYPE/USDC"),
        mark_price: Some(Decimal::new(5, 1)),
        mid_price: None,
    }]);
    state.set_vaults(vec![HyperliquidVaultEquity {
        vault_address: addr,
        equity: Decimal::from(1_000),
        locked_until: None,
    }]);
    state.replace_all_open_orders(vec![HyperliquidOpenOrder {
        listing: listing(core_perp(), "BTC/USDC:USDC"),
        dex: None,
        order_id: 10,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        orig_quantity: None,
        price: Decimal::from(45_000),
        kind: HyperliquidOrderKind::Limit,
        reduce_only: false,
        is_trigger: false,
        is_position_tpsl: false,
        timestamp: UnixMillis::new(1_000).expect("ts"),
    }]);
    state.set_historical_orders(vec![HyperliquidHistoricalOrder {
        listing: listing(core_perp(), "BTC/USDC:USDC"),
        order_id: 11,
        side: TradeSide::Sell,
        quantity: Decimal::ONE,
        price: Decimal::from(52_000),
        kind: HyperliquidOrderKind::Limit,
        reduce_only: true,
        status: SmolStr::new_static("filled"),
        timestamp: UnixMillis::new(2_000).expect("ts"),
    }]);
    state.ingest_twap_fills(vec![HyperliquidTwapSliceFill {
        twap_id: 9,
        fill: HyperliquidUserFill {
            address: addr,
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            tid: 1,
            oid: 1,
            hash: SmolStr::new_static("0x1"),
            timestamp: UnixMillis::new(3_000).expect("ts"),
            side: TradeSide::Buy,
            quantity: Decimal::ONE,
            price: Decimal::from(50_000),
            start_position: Decimal::ZERO,
            closed_pnl: Decimal::ZERO,
            fee: Decimal::ONE,
            fee_token: SmolStr::new_static("USDC"),
            crossed: false,
            liquidation: false,
            direction: None,
        },
    }]);
    let many_fills: Vec<HyperliquidUserFill> = (0..2_200u64)
        .map(|i| HyperliquidUserFill {
            address: addr,
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            tid: i,
            oid: i,
            hash: SmolStr::new_static("0xf"),
            timestamp: UnixMillis::new(10_000 + i as i64 * 1_000).expect("ts"),
            side: TradeSide::Buy,
            quantity: Decimal::ONE,
            price: Decimal::from(50_000),
            start_position: Decimal::ZERO,
            closed_pnl: Decimal::from(i as i64),
            fee: Decimal::ONE,
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: false,
            direction: None,
        })
        .collect();
    state.ingest_fills(many_fills);
    state.ingest_ledger(vec![HyperliquidLedgerEvent {
        address: addr,
        hash: SmolStr::new_static("0xl"),
        kind: SmolStr::new_static("deposit"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::from(100)),
        value: Some(Decimal::from(100)),
        transfer_direction: Some(HyperliquidTransferDirection::Incoming),
        timestamp: UnixMillis::new(4_000).expect("ts"),
    }]);
    state.ingest_fundings(vec![HyperliquidFundingEvent {
        address: addr,
        listing: listing(core_perp(), "BTC/USDC:USDC"),
        timestamp: UnixMillis::new(5_000).expect("ts"),
        hash: SmolStr::new_static("0xfund"),
        usdc: Decimal::from(-12),
        position_size: Decimal::ONE,
        funding_rate: Decimal::new(1, 4),
    }]);

    let mut proj = TableViewProjection::default();

    let mut perp_q = TableQuery::for_kind(TableKind::PerpPositions);
    perp_q.dex_filter = Some(SmolStr::new_static("xyz"));
    assert_eq!(
        proj.project_wallet(&mut state, &engine.price_book, &perp_q)
            .len(),
        1
    );

    let mut spot_q = TableQuery::for_kind(TableKind::SpotBalances);
    spot_q.hide_spot_dust = true;
    let spot_rows = proj.project_wallet(&mut state, &engine.price_book, &spot_q);
    assert_eq!(spot_rows.len(), 1);
    assert_eq!(state.spot.balances[spot_rows[0]].asset, "USDC");

    for kind in [
        TableKind::VaultEquities,
        TableKind::OpenOrders,
        TableKind::HistoricalOrders,
        TableKind::TwapFills,
        TableKind::LedgerTransfers,
        TableKind::FundingHistory,
    ] {
        let q = TableQuery::for_kind(kind);
        assert_eq!(
            proj.project_wallet(&mut state, &engine.price_book, &q)
                .len(),
            1
        );
    }

    let mut fills_q = TableQuery::for_kind(TableKind::Fills);
    assert_eq!(
        proj.project_wallet(&mut state, &engine.price_book, &fills_q)
            .len(),
        MAX_TABLE_ROWS
    );
    fills_q.sort_col = TableSortColumn::Pnl;
    fills_q.sort_dir = SortDirection::Asc;
    let sorted = proj.project_wallet(&mut state, &engine.price_book, &fills_q);
    assert!(state.fills[sorted[0]].closed_pnl <= state.fills[sorted[1]].closed_pnl);

    fills_q.time_bucket_filter = Some((250_000, 252_000));
    assert_eq!(
        proj.project_wallet(&mut state, &engine.price_book, &fills_q)
            .len(),
        3
    );
}

#[test]
fn wallet_engine_sorts_and_aggregates_multi_wallet_summary() {
    let mut engine = WalletEngine::new();
    let w1 = EvmAddress::from_bytes([1; 20]);
    let w2 = EvmAddress::from_bytes([2; 20]);
    let mut e1 = WalletEntry::new(w1);
    e1.tags = vec![SmolStr::new_static("alpha")];
    let mut e2 = WalletEntry::new(w2);
    e2.tags = vec![SmolStr::new_static("beta")];

    let mut cfg = HyperliquidWalletConfig {
        wallets: vec![e1, e2],
        wallet_sort_key: WalletSortKey::Equity,
        wallet_sort_dir: SortDirection::Desc,
        ..Default::default()
    };
    engine.sync_config(&cfg);
    engine
        .wallets
        .get_mut(&w1)
        .expect("w1")
        .set_clearinghouse(HyperliquidPerpetualState {
            margin_summary: HyperliquidMarginSummary {
                account_value: Decimal::from(10_000),
                ..Default::default()
            },
            ..Default::default()
        });
    engine
        .wallets
        .get_mut(&w2)
        .expect("w2")
        .set_clearinghouse(HyperliquidPerpetualState {
            margin_summary: HyperliquidMarginSummary {
                account_value: Decimal::from(25_000),
                ..Default::default()
            },
            ..Default::default()
        });

    assert_eq!(engine.sorted_filtered_wallets(&cfg), vec![w2, w1]);
    let summary = engine.aggregate_summary(&cfg);
    assert_eq!(summary.wallet_count, 2);
    assert_eq!(summary.total_equity, Decimal::from(35_000));

    cfg.tag_filter = Some(SmolStr::new_static("alpha"));
    assert_eq!(engine.sorted_filtered_wallets(&cfg), vec![w1]);
    assert_eq!(
        engine.aggregate_summary(&cfg).total_equity,
        Decimal::from(10_000)
    );
}

#[test]
fn usdh_and_usde_resolve_as_stablecoins_before_catalog_pairs_load() {
    let book = super::engine::FastPriceBook::new();
    let precision = DisplayPrecision::money_only();
    for asset in ["USDC", "USDT", "USDH", "USDE"] {
        assert!(book.is_stable(asset));
        assert!(precision.is_stable_asset(asset));
        assert_eq!(book.spot_price(asset), Some(Decimal::ONE));
    }

    let spot = HyperliquidSpotState {
        balances: vec![
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("USDH"),
                total: Decimal::from(250),
                hold: Decimal::ZERO,
                entry_ntl: Some(Decimal::from(250)),
            },
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("USDE"),
                total: Decimal::from(400),
                hold: Decimal::from(50),
                entry_ntl: None,
            },
        ],
    };
    let exp = super::analytics::compute_exposure_breakdown(
        &HyperliquidPerpetualState::default(),
        &spot,
        &[],
        &book,
    );
    assert_eq!(exp.live_spot_value, Decimal::from(650));
    assert!(exp.spot_rows[0].avg_entry.is_none());
    assert!(exp.spot_rows[0].spot_upnl.is_none());
    assert_eq!(exp.spot_rows[1].available, Decimal::from(350));
    assert!(exp.spot_rows[1].avg_entry.is_none());
}

#[test]
fn apply_fast_contexts_scoped_invalidates_only_holding_wallets_and_price_sensitive_tables() {
    let mut engine = WalletEngine::new();
    engine.set_precision(test_precision());
    engine.apply_spot_pairs(&[HyperliquidSpotPair {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
    }]);

    let w1 = EvmAddress::from_bytes([11; 20]);
    let w2 = EvmAddress::from_bytes([22; 20]);
    let cfg = HyperliquidWalletConfig {
        wallets: vec![WalletEntry::new(w1), WalletEntry::new(w2)],
        ..Default::default()
    };
    engine.sync_config(&cfg);
    engine
        .wallets
        .get_mut(&w1)
        .expect("w1")
        .set_clearinghouse(HyperliquidPerpetualState {
            positions: vec![HyperliquidPerpetualPosition {
                listing: listing(core_perp(), "BTC/USDC:USDC"),
                dex: None,
                size: Decimal::ONE,
                side: PositionSide::Long,
                entry_price: Some(Decimal::from(60_000)),
                mark_price: Some(Decimal::from(61_000)),
                liquidation_price: None,
                position_value: Some(Decimal::from(61_000)),
                unrealized_pnl: Decimal::from(1_000),
                margin: Some(Decimal::from(6_000)),
                funding_since_open: Decimal::ZERO,
                leverage: None,
                return_on_equity: None,
                max_leverage: None,
            }],
            ..Default::default()
        });
    engine
        .wallets
        .get_mut(&w2)
        .expect("w2")
        .set_spot(HyperliquidSpotState {
            balances: vec![HyperliquidSpotBalance {
                asset: SmolStr::new_static("HYPE"),
                total: Decimal::from(100),
                hold: Decimal::ZERO,
                entry_ntl: Some(Decimal::from(2_000)),
            }],
        });

    engine.dirty = WalletDirtyFlags::empty();
    let w1_rev0 = engine.wallets[&w1].price_rev;
    let w2_rev0 = engine.wallets[&w2].price_rev;

    assert!(engine.apply_fast_contexts_scoped(
        &[HyperliquidAssetContext {
            listing: listing(core_perp(), "SOL/USDC:USDC"),
            mark_price: Some(Decimal::from(180)),
            mid_price: None,
        }],
        Some(w1),
        true,
    ));
    assert_eq!(engine.wallets[&w1].price_rev, w1_rev0);
    assert_eq!(engine.wallets[&w2].price_rev, w2_rev0);
    assert!(engine.dirty.is_empty());

    assert!(engine.apply_fast_contexts_scoped(
        &[HyperliquidAssetContext {
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            mark_price: Some(Decimal::from(62_000)),
            mid_price: None,
        }],
        Some(w2),
        true,
    ));
    assert_eq!(engine.wallets[&w1].price_rev, w1_rev0 + 1);
    assert_eq!(engine.wallets[&w2].price_rev, w2_rev0);
    assert!(engine.dirty.contains(WalletDirtyFlags::OVERVIEW));
    assert!(!engine.dirty.contains(WalletDirtyFlags::DETAIL_KPI));
    assert!(!engine.dirty.contains(WalletDirtyFlags::DETAIL_TABLE));

    engine.dirty = WalletDirtyFlags::empty();
    assert!(engine.apply_fast_contexts_scoped(
        &[HyperliquidAssetContext {
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            mark_price: Some(Decimal::from(63_000)),
            mid_price: None,
        }],
        Some(w1),
        false,
    ));
    assert!(engine.dirty.contains(WalletDirtyFlags::DETAIL_KPI));
    assert!(engine.dirty.contains(WalletDirtyFlags::DETAIL_ANALYTICS));
    assert!(!engine.dirty.contains(WalletDirtyFlags::DETAIL_TABLE));

    engine.dirty = WalletDirtyFlags::empty();
    assert!(engine.apply_fast_contexts_scoped(
        &[HyperliquidAssetContext {
            listing: listing(core_spot(), "HYPE/USDC"),
            mark_price: Some(Decimal::from(25)),
            mid_price: None,
        }],
        Some(w2),
        true,
    ));
    assert_eq!(engine.wallets[&w2].price_rev, w2_rev0 + 1);
    assert!(engine.dirty.contains(WalletDirtyFlags::DETAIL_TABLE));
}

#[test]
fn incremental_record_ingestion_preserves_descending_order_for_small_and_large_batches() {
    let addr = EvmAddress::from_bytes([7; 20]);
    let mut state = WalletAccountState::new(addr);

    let initial: Vec<HyperliquidUserFill> = (0..100u64)
        .map(|i| HyperliquidUserFill {
            address: addr,
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            tid: i * 10,
            oid: i,
            hash: SmolStr::new_static("0xinit"),
            timestamp: UnixMillis::new(10_000 + i as i64 * 1_000).expect("ts"),
            side: TradeSide::Buy,
            quantity: Decimal::ONE,
            price: Decimal::from(50_000),
            start_position: Decimal::ZERO,
            closed_pnl: Decimal::ZERO,
            fee: Decimal::ONE,
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: false,
            direction: None,
        })
        .collect();
    state.ingest_fills(initial);
    assert_eq!(state.fills.len(), 100);
    assert!(
        state
            .fills
            .windows(2)
            .all(|w| w[0].timestamp >= w[1].timestamp)
    );

    let small_ooo: Vec<HyperliquidUserFill> = [500_i64, 55_500, 150_000]
        .into_iter()
        .enumerate()
        .map(|(idx, t)| HyperliquidUserFill {
            address: addr,
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            tid: 50_000 + idx as u64,
            oid: 50_000 + idx as u64,
            hash: SmolStr::new_static("0xsmall"),
            timestamp: UnixMillis::new(t).expect("ts"),
            side: TradeSide::Sell,
            quantity: Decimal::ONE,
            price: Decimal::from(51_000),
            start_position: Decimal::ZERO,
            closed_pnl: Decimal::ZERO,
            fee: Decimal::ONE,
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: false,
            direction: None,
        })
        .collect();
    let inserted_small = state.ingest_fills(small_ooo);
    assert_eq!(inserted_small.len(), 3);
    assert_eq!(state.fills.len(), 103);
    assert_eq!(state.fills[0].timestamp.as_i64(), 150_000);
    assert!(
        state
            .fills
            .windows(2)
            .all(|w| w[0].timestamp >= w[1].timestamp)
    );

    let large_merge: Vec<HyperliquidUserFill> = (0..32u64)
        .map(|i| HyperliquidUserFill {
            address: addr,
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            tid: 90_000 + i,
            oid: 90_000 + i,
            hash: SmolStr::new_static("0xlarge"),
            timestamp: UnixMillis::new(20_500 + ((i * 7) % 32) as i64 * 2_000).expect("ts"),
            side: TradeSide::Buy,
            quantity: Decimal::ONE,
            price: Decimal::from(52_000),
            start_position: Decimal::ZERO,
            closed_pnl: Decimal::ZERO,
            fee: Decimal::ONE,
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: false,
            direction: None,
        })
        .collect();
    let inserted_large = state.ingest_fills(large_merge);
    assert_eq!(inserted_large.len(), 32);
    assert_eq!(state.fills.len(), 135);
    assert!(
        state
            .fills
            .windows(2)
            .all(|w| w[0].timestamp >= w[1].timestamp)
    );
}

#[test]
fn live_feed_would_accept_timestamp_rejects_stale_items_when_full() {
    let mut feed = LiveFeedStore::new();
    let w1 = EvmAddress::from_bytes([9; 20]);
    for i in 0..LIVE_FEED_MAX_ITEMS as u64 {
        let fill = HyperliquidUserFill {
            address: w1,
            listing: listing(core_perp(), "BTC/USDC:USDC"),
            tid: i,
            oid: i,
            hash: SmolStr::new_static("0xfull"),
            timestamp: UnixMillis::new(2_000_000 + i as i64 * 100).expect("ts"),
            side: TradeSide::Buy,
            quantity: Decimal::ONE,
            price: Decimal::from(50_000),
            start_position: Decimal::ZERO,
            closed_pnl: Decimal::ZERO,
            fee: Decimal::ZERO,
            fee_token: SmolStr::new_static("USDC"),
            crossed: true,
            liquidation: false,
            direction: None,
        };
        assert!(feed.push_fill(fill));
    }
    let rev_full = feed.rev();
    assert!(!feed.would_accept_timestamp(UnixMillis::new(1_999_999).expect("ts")));
    assert!(feed.would_accept_timestamp(UnixMillis::new(2_000_000).expect("ts")));

    let stale = HyperliquidUserFill {
        address: w1,
        listing: listing(core_perp(), "BTC/USDC:USDC"),
        tid: 999_999,
        oid: 999_999,
        hash: SmolStr::new_static("0xstale"),
        timestamp: UnixMillis::new(1_000_000).expect("ts"),
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::from(50_000),
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::ZERO,
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: false,
        direction: None,
    };
    assert!(!feed.push_fill(stale));
    assert_eq!(feed.rev(), rev_full);
}
