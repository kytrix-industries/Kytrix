use ahash::{AHashMap, AHashSet};
use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidMarginSummary, HyperliquidPerpetualPosition,
        HyperliquidPerpetualState, HyperliquidSpotBalance, HyperliquidSpotState,
        HyperliquidSubAccount, HyperliquidUserAbstraction, HyperliquidUserFill,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
    venue::{HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    address_book::{AddressBookDocument, BundleId, WalletBundle, WalletEntry, WalletStreamMode},
    analytics::{aggregate_wallet_metrics, compute_wallet_metrics},
    config::{DustFilter, SortDirection, SortSpec},
    engine::{
        MasterCategory, MasterProjection, MasterProjectionQuery, MasterRowRef, ProjectionScratch,
        WalletEngine, ascii_contains_ignore_case,
    },
    model::{DetailTarget, MasterSortColumn, RowKey, WalletAccountState, WalletHistoryState},
};

fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[19] = n;
    EvmAddress::from_bytes(b)
}

fn addr_u16(n: u16) -> EvmAddress {
    let mut b = [0u8; 20];
    b[18..20].copy_from_slice(&n.to_be_bytes());
    EvmAddress::from_bytes(b)
}

fn perp_key(sym: &str) -> ListingKey {
    ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        sym,
    )
}

fn spot_key(sym: &str) -> ListingKey {
    ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        sym,
    )
}

fn dec(v: i64, scale: u32) -> Decimal {
    Decimal::new(v, scale)
}

fn btc_long_perp_state(av: i64, size: i64, entry: i64) -> HyperliquidPerpetualState {
    HyperliquidPerpetualState {
        collateral_token: SmolStr::new("USDC"),
        margin_summary: HyperliquidMarginSummary {
            account_value: dec(av, 0),
            ..HyperliquidMarginSummary::default()
        },
        positions: vec![HyperliquidPerpetualPosition {
            listing: perp_key("BTC/USDC:USDC"),
            dex: None,
            size: dec(size, 0),
            side: PositionSide::Long,
            entry_price: Some(dec(entry, 0)),
            mark_price: Some(dec(entry, 0)),
            liquidation_price: Some(dec(entry / 2, 0)),
            position_value: Some(dec(size * entry, 0)),
            unrealized_pnl: dec(0, 0),
            margin: Some(dec(10_000, 0)),
            funding_all_time: None,
            funding_since_open: dec(0, 0),
            funding_since_change: None,
            leverage: None,
            return_on_equity: None,
            max_leverage: None,
        }],
        ..HyperliquidPerpetualState::default()
    }
}

#[test]
fn fast_tick_touches_only_holders_and_updates_dirty_bitsets() {
    let mut engine = WalletEngine::new();
    let bid = BundleId::new_static("b1");
    let book = AddressBookDocument {
        schema_version: 1,
        wallets: vec![
            WalletEntry {
                address: addr(1),
                alias: SmolStr::new("BTC Holder"),
                note: SmolStr::default(),
                tags: Vec::new(),
                color_slot: 0,
                pinned: false,
                stream_mode: WalletStreamMode::RealtimeWs,
                alerts_enabled: true,
                created_at_ms: 0,
            },
            WalletEntry {
                address: addr(2),
                alias: SmolStr::new("ETH Holder"),
                note: SmolStr::default(),
                tags: Vec::new(),
                color_slot: 1,
                pinned: false,
                stream_mode: WalletStreamMode::RealtimeWs,
                alerts_enabled: true,
                created_at_ms: 0,
            },
        ],
        bundles: vec![WalletBundle {
            id: bid.clone(),
            name: SmolStr::new("B1"),
            color_slot: 0,
            pinned: false,
            members: vec![addr(1)],
            include_sub_accounts: false,
        }],
    };
    engine.sync_address_book(&book);

    let mut w1 = WalletAccountState::new(addr(1));
    w1.perp_state = Some(btc_long_perp_state(50_000, 1, 50_000));
    engine.upsert_wallet_state(w1);

    let mut w2 = WalletAccountState::new(addr(2));
    w2.perp_state = Some(HyperliquidPerpetualState {
        collateral_token: SmolStr::new("USDC"),
        margin_summary: HyperliquidMarginSummary {
            account_value: dec(30_000, 0),
            ..HyperliquidMarginSummary::default()
        },
        positions: vec![HyperliquidPerpetualPosition {
            listing: perp_key("ETH/USDC:USDC"),
            dex: None,
            size: dec(5, 0),
            side: PositionSide::Short,
            entry_price: Some(dec(3_000, 0)),
            mark_price: Some(dec(3_000, 0)),
            liquidation_price: Some(dec(4_000, 0)),
            position_value: Some(dec(15_000, 0)),
            unrealized_pnl: dec(0, 0),
            margin: Some(dec(5_000, 0)),
            funding_all_time: None,
            funding_since_open: dec(0, 0),
            funding_since_change: None,
            leverage: None,
            return_on_equity: None,
            max_leverage: None,
        }],
        ..HyperliquidPerpetualState::default()
    });
    engine.upsert_wallet_state(w2);

    let delta = engine.on_fast_asset_ctxs(
        &[HyperliquidAssetContext {
            listing: perp_key("BTC/USDC:USDC"),
            mark_price: Some(dec(52_000, 0)),
            mid_price: None,
        }],
        1.0,
        false,
    );
    assert!(delta.dirty_wallets.contains(0));
    assert!(!delta.dirty_wallets.contains(1));
    assert!(delta.dirty_bundles.contains(0));
    assert_eq!(delta.touched_positions, 1);
    assert!((engine.account_metrics(addr(1)).unwrap().perp_upnl - 2_000.0).abs() < 1e-6);
    assert!((engine.state(addr(1)).unwrap().metrics.perp_upnl - 2_000.0).abs() < 1e-6);
    assert!((engine.bundle_aggregate(&bid).unwrap().perp_upnl - 2_000.0).abs() < 1e-6);
}

#[test]
fn sub_account_light_mount_on_demand_activation_and_over_128_slot_bitset() {
    let mut engine = WalletEngine::new();
    let mut wallets = Vec::new();
    for i in 1..=50u16 {
        wallets.push(WalletEntry {
            address: addr_u16(i),
            alias: SmolStr::new(format!("W{i}")),
            note: SmolStr::default(),
            tags: Vec::new(),
            color_slot: 0,
            pinned: false,
            stream_mode: WalletStreamMode::RestPoll,
            alerts_enabled: true,
            created_at_ms: 0,
        });
    }
    let book = AddressBookDocument {
        schema_version: 1,
        wallets,
        bundles: Vec::new(),
    };
    engine.sync_address_book(&book);

    let mut next_sub = 1_000u16;
    let mut last_volatile_sub = addr_u16(1_000);
    let mut pure_stable_sub = addr_u16(1_000);
    for i in 1..=45u16 {
        let parent = addr_u16(i);
        let mut st = WalletAccountState::new(parent);
        let s1 = addr_u16(next_sub);
        next_sub += 1;
        let s2 = addr_u16(next_sub);
        next_sub += 1;
        if i == 1 {
            pure_stable_sub = s1;
        }
        last_volatile_sub = s2;
        st.sub_accounts = vec![
            HyperliquidSubAccount {
                name: SmolStr::new("Stable"),
                sub_account_user: s1,
                master: parent,
                clearinghouse_state: HyperliquidPerpetualState::default(),
                spot_state: HyperliquidSpotState {
                    balances: vec![HyperliquidSpotBalance {
                        asset: SmolStr::new("USDC"),
                        token_index: Some(0),
                        total: dec(4_000, 0),
                        hold: dec(0, 0),
                        entry_ntl: None,
                    }],
                    ..HyperliquidSpotState::default()
                },
            },
            HyperliquidSubAccount {
                name: SmolStr::new("Perp"),
                sub_account_user: s2,
                master: parent,
                clearinghouse_state: btc_long_perp_state(20_000, 1, 50_000),
                spot_state: HyperliquidSpotState::default(),
            },
        ];
        engine.upsert_wallet_state(st);
    }

    assert_eq!(engine.account_slot_count(), 140);
    assert_eq!(engine.account_is_light_mounted(pure_stable_sub), Some(true));
    assert_eq!(
        engine.account_is_light_mounted(last_volatile_sub),
        Some(true)
    );
    assert!(
        (engine
            .account_metrics(pure_stable_sub)
            .unwrap()
            .total_equity
            - 4_000.0)
            .abs()
            < 1e-6
    );

    let mut active = AHashSet::new();
    active.insert(pure_stable_sub);
    active.insert(last_volatile_sub);
    engine.set_active_sub_accounts(&active);
    assert_eq!(engine.account_is_light_mounted(pure_stable_sub), Some(true));
    assert_eq!(
        engine.account_is_light_mounted(last_volatile_sub),
        Some(false)
    );

    let slot_idx = engine.slot_index(last_volatile_sub).unwrap().0 as usize;
    assert!(slot_idx >= 128);

    let delta = engine.on_fast_asset_ctxs(
        &[HyperliquidAssetContext {
            listing: perp_key("BTC/USDC:USDC"),
            mark_price: Some(dec(55_000, 0)),
            mid_price: None,
        }],
        1.0,
        true,
    );
    assert!(delta.dirty_wallets.contains(slot_idx));
    assert!((engine.account_metrics(last_volatile_sub).unwrap().perp_upnl - 5_000.0).abs() < 1e-6);
}

#[test]
fn bundle_and_master_sub_rollup_deduplicates_overlapping_addresses_even_on_fast_tick() {
    let mut engine = WalletEngine::new();
    let master = addr(1);
    let sub_addr = addr(2);
    let bid = BundleId::new_static("overlap");
    let book = AddressBookDocument {
        schema_version: 1,
        wallets: vec![
            WalletEntry {
                address: master,
                alias: SmolStr::new("Master"),
                note: SmolStr::default(),
                tags: Vec::new(),
                color_slot: 0,
                pinned: false,
                stream_mode: WalletStreamMode::RealtimeWs,
                alerts_enabled: true,
                created_at_ms: 0,
            },
            WalletEntry {
                address: sub_addr,
                alias: SmolStr::new("SubListedAlso"),
                note: SmolStr::default(),
                tags: Vec::new(),
                color_slot: 1,
                pinned: false,
                stream_mode: WalletStreamMode::RestPoll,
                alerts_enabled: true,
                created_at_ms: 0,
            },
        ],
        bundles: vec![WalletBundle {
            id: bid.clone(),
            name: SmolStr::new("Overlap Bundle"),
            color_slot: 0,
            pinned: false,
            members: vec![master, sub_addr],
            include_sub_accounts: true,
        }],
    };
    engine.sync_address_book(&book);

    let mut st_master = WalletAccountState::new(master);
    st_master.perp_state = Some(HyperliquidPerpetualState {
        collateral_token: SmolStr::new("USDC"),
        margin_summary: HyperliquidMarginSummary {
            account_value: dec(10_000, 0),
            ..HyperliquidMarginSummary::default()
        },
        ..HyperliquidPerpetualState::default()
    });
    st_master.sub_accounts = vec![HyperliquidSubAccount {
        name: SmolStr::new("Sub 1"),
        sub_account_user: sub_addr,
        master,
        clearinghouse_state: btc_long_perp_state(5_000, 1, 50_000),
        spot_state: HyperliquidSpotState::default(),
    }];
    engine.upsert_wallet_state(st_master);

    let mut st_sub = WalletAccountState::new(sub_addr);
    st_sub.perp_state = Some(btc_long_perp_state(5_000, 1, 50_000));
    engine.upsert_wallet_state(st_sub);

    assert_eq!(engine.account_slot_count(), 2);
    let bundle_agg = engine.bundle_aggregate(&bid).unwrap();
    assert_eq!(bundle_agg.wallet_count, 2);
    assert!((bundle_agg.total_equity - 15_000.0).abs() < 1e-6);

    let _ = engine.on_fast_asset_ctxs(
        &[HyperliquidAssetContext {
            listing: perp_key("BTC/USDC:USDC"),
            mark_price: Some(dec(51_000, 0)),
            mid_price: None,
        }],
        1.0,
        true,
    );
    let after_tick = engine.bundle_aggregate(&bid).unwrap();
    assert!((after_tick.perp_upnl - 1_000.0).abs() < 1e-6);
}

#[test]
fn master_projection_respects_bands_intra_band_sort_filter_and_sub_expand() {
    let mut engine = WalletEngine::new();
    let book = AddressBookDocument {
        schema_version: 1,
        wallets: vec![
            WalletEntry {
                address: addr(1),
                alias: SmolStr::new("Beta"),
                note: SmolStr::default(),
                tags: vec![SmolStr::new("mm")],
                color_slot: 0,
                pinned: true,
                stream_mode: WalletStreamMode::RealtimeWs,
                alerts_enabled: true,
                created_at_ms: 0,
            },
            WalletEntry {
                address: addr(2),
                alias: SmolStr::new("Alpha"),
                note: SmolStr::default(),
                tags: vec![SmolStr::new("mm")],
                color_slot: 1,
                pinned: true,
                stream_mode: WalletStreamMode::RealtimeWs,
                alerts_enabled: true,
                created_at_ms: 0,
            },
            WalletEntry {
                address: addr(3),
                alias: SmolStr::new("Gamma"),
                note: SmolStr::default(),
                tags: vec![SmolStr::new("arb")],
                color_slot: 2,
                pinned: false,
                stream_mode: WalletStreamMode::RestPoll,
                alerts_enabled: true,
                created_at_ms: 0,
            },
        ],
        bundles: vec![WalletBundle {
            id: BundleId::new_static("desk"),
            name: SmolStr::new("MM Desk"),
            color_slot: 0,
            pinned: true,
            members: vec![addr(1), addr(2)],
            include_sub_accounts: false,
        }],
    };
    engine.sync_address_book(&book);

    let mut w1 = WalletAccountState::new(addr(1));
    w1.perp_state = Some(btc_long_perp_state(100_000, 1, 50_000));
    w1.sub_accounts = vec![HyperliquidSubAccount {
        name: SmolStr::new("Sub A"),
        sub_account_user: addr(9),
        master: addr(1),
        clearinghouse_state: HyperliquidPerpetualState::default(),
        spot_state: HyperliquidSpotState::default(),
    }];
    engine.upsert_wallet_state(w1);

    let mut w2 = WalletAccountState::new(addr(2));
    w2.perp_state = Some(btc_long_perp_state(20_000, 1, 50_000));
    engine.upsert_wallet_state(w2);

    let mut w3 = WalletAccountState::new(addr(3));
    w3.perp_state = Some(btc_long_perp_state(500_000, 1, 50_000));
    engine.upsert_wallet_state(w3);

    let mut expanded = AHashSet::new();
    expanded.insert(addr(1));
    let mut proj = MasterProjection::default();
    engine.project_master(
        &MasterProjectionQuery {
            book: &book,
            sort_col: Some(MasterSortColumn::Equity),
            sort_dir: SortDirection::Desc,
            tag_filter: None,
            search_query: "",
            bundles_collapsed: false,
            wallets_collapsed: false,
            expanded_subs: Some(&expanded),
            include_section_headers: true,
        },
        &mut proj,
    );

    assert_eq!(proj.total_matching_bundles, 1);
    assert_eq!(proj.total_matching_wallets, 3);
    assert_eq!(proj.pinned_wallet_count, 2);
    assert_eq!(
        proj.rows[0],
        MasterRowRef::SectionHeader {
            category: MasterCategory::Bundles,
            count: 1,
            collapsed: false,
        }
    );
    assert!(matches!(
        proj.rows[1],
        MasterRowRef::Bundle {
            bundle_idx: 0,
            pinned: true
        }
    ));
    assert!(matches!(
        proj.rows[2],
        MasterRowRef::SectionHeader {
            category: MasterCategory::Wallets,
            count: 3,
            collapsed: false,
        }
    ));
    assert!(matches!(
        proj.rows[3],
        MasterRowRef::Wallet {
            wallet_idx: 0,
            pinned: true,
            expanded: true,
            ..
        }
    ));
    assert!(
        matches!(proj.rows[4], MasterRowRef::SubAccount { parent, sub, .. } if parent == addr(1) && sub == addr(9))
    );
    assert!(matches!(
        proj.rows[5],
        MasterRowRef::Wallet {
            wallet_idx: 1,
            pinned: true,
            ..
        }
    ));
    assert!(matches!(
        proj.rows[6],
        MasterRowRef::Wallet {
            wallet_idx: 2,
            pinned: false,
            ..
        }
    ));

    engine.project_master(
        &MasterProjectionQuery {
            book: &book,
            sort_col: None,
            sort_dir: SortDirection::Desc,
            tag_filter: Some("mm"),
            search_query: "",
            bundles_collapsed: false,
            wallets_collapsed: false,
            expanded_subs: None,
            include_section_headers: true,
        },
        &mut proj,
    );
    assert_eq!(proj.total_matching_bundles, 1);
    assert_eq!(proj.total_matching_wallets, 2);
}

#[test]
fn cold_history_borrow_collects_fills_without_storing_in_account_state() {
    let mut engine = WalletEngine::new();
    let book = AddressBookDocument {
        schema_version: 1,
        wallets: vec![WalletEntry {
            address: addr(1),
            alias: SmolStr::new("Trader"),
            note: SmolStr::default(),
            tags: Vec::new(),
            color_slot: 0,
            pinned: false,
            stream_mode: WalletStreamMode::RealtimeWs,
            alerts_enabled: true,
            created_at_ms: 0,
        }],
        bundles: Vec::new(),
    };
    engine.sync_address_book(&book);

    let mut histories: AHashMap<EvmAddress, WalletHistoryState> = AHashMap::new();
    let mut h = WalletHistoryState::default();
    h.merge_fills(
        vec![HyperliquidUserFill {
            address: addr(1),
            listing: perp_key("BTC/USDC:USDC"),
            tid: 11,
            oid: 22,
            hash: None,
            timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
            side: TradeSide::Buy,
            quantity: dec(2, 0),
            price: dec(50_000, 0),
            start_position: Decimal::ZERO,
            closed_pnl: dec(100, 0),
            fee: dec(5, 0),
            fee_token: SmolStr::new("USDC"),
            builder_fee: None,
            twap_id: None,
            crossed: true,
            liquidation: None,
            direction: None,
        }],
        1_700_000_000_000,
    );
    histories.insert(addr(1), h);

    let rows = engine.collect_fill_rows(
        &DetailTarget::Wallet { address: addr(1) },
        &book,
        &histories,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].coin.as_str(), "BTC");
    assert!((rows[0].notional_usd - 100_000.0).abs() < 1e-6);
}

#[test]
fn hover_frozen_projection_and_dust_filter_and_ascii_search() {
    assert!(ascii_contains_ignore_case("Hyperliquid-BTC", b"btc"));
    assert!(!ascii_contains_ignore_case("ETH", b"btc"));

    let mut scratch = ProjectionScratch::new();
    let mut rows = vec![(RowKey(1), 100.0), (RowKey(2), 200.0), (RowKey(3), 50.0)];
    let idx = scratch.project_indices(
        &rows,
        |_| true,
        |r| r.0,
        |r| crate::engine::SortKey::F64(r.1),
        SortDirection::Desc,
    );
    assert_eq!(idx, &[1, 0, 2]);
    let frozen_keys: Vec<RowKey> = idx.iter().map(|&i| rows[i as usize].0).collect();
    scratch.set_hover_frozen(true, &frozen_keys);

    rows[2].1 = 999.0;
    let frozen_idx = scratch.project_indices(
        &rows,
        |_| true,
        |r| r.0,
        |r| crate::engine::SortKey::F64(r.1),
        SortDirection::Desc,
    );
    assert_eq!(frozen_idx, &[1, 0, 2]);

    scratch.set_hover_frozen(false, &[]);
    let unfrozen_idx = scratch.project_indices(
        &rows,
        |_| true,
        |r| r.0,
        |r| crate::engine::SortKey::F64(r.1),
        SortDirection::Desc,
    );
    assert_eq!(unfrozen_idx, &[2, 1, 0]);

    let mut engine = WalletEngine::new();
    let book = AddressBookDocument {
        schema_version: 1,
        wallets: vec![WalletEntry {
            address: addr(1),
            alias: SmolStr::new("Spot"),
            note: SmolStr::default(),
            tags: Vec::new(),
            color_slot: 0,
            pinned: false,
            stream_mode: WalletStreamMode::RealtimeWs,
            alerts_enabled: true,
            created_at_ms: 0,
        }],
        bundles: Vec::new(),
    };
    engine.sync_address_book(&book);
    engine.set_price("token:HYPE", 20.0);
    let mut st = WalletAccountState::new(addr(1));
    st.spot_state = Some(HyperliquidSpotState {
        balances: vec![
            HyperliquidSpotBalance {
                asset: SmolStr::new("USDC"),
                token_index: Some(0),
                total: dec(50, 2),
                hold: dec(0, 0),
                entry_ntl: None,
            },
            HyperliquidSpotBalance {
                asset: SmolStr::new("HYPE"),
                token_index: Some(150),
                total: dec(10, 0),
                hold: dec(0, 0),
                entry_ntl: Some(dec(150, 0)),
            },
        ],
        ..HyperliquidSpotState::default()
    });
    engine.upsert_wallet_state(st);
    let target = DetailTarget::Wallet { address: addr(1) };
    assert_eq!(
        engine
            .collect_spot_rows(&target, &book, DustFilter::Off)
            .len(),
        2
    );
    assert_eq!(
        engine
            .collect_spot_rows(&target, &book, DustFilter::Usd1)
            .len(),
        1
    );

    let perps = engine.collect_perp_rows(&target, &book, None);
    let sorted = WalletEngine::sort_perp_rows(
        &perps,
        SortSpec {
            column: 0,
            direction: SortDirection::Desc,
        },
        "",
        &mut scratch,
    );
    assert!(sorted.is_empty());
}

proptest! {
    #[test]
    fn incremental_fast_tick_matches_full_recompute(
        btc_px in 20_000u32..120_000u32,
        eth_px in 1_000u32..8_000u32,
        hype_px in 5u32..100u32,
        unified_flags in prop::collection::vec(any::<bool>(), 4..=4),
    ) {
        let mut engine = WalletEngine::new();
        let bid = BundleId::new_static("b_all");
        let wallets: Vec<WalletEntry> = (1..=4u8)
            .map(|i| WalletEntry {
                address: addr(i),
                alias: SmolStr::new(format!("W{i}")),
                note: SmolStr::default(),
                tags: Vec::new(),
                color_slot: i,
                pinned: false,
                stream_mode: WalletStreamMode::RealtimeWs,
                alerts_enabled: true,
                created_at_ms: 0,
            })
            .collect();
        let book = AddressBookDocument {
            schema_version: 1,
            wallets,
            bundles: vec![WalletBundle {
                id: bid.clone(),
                name: SmolStr::new("All4"),
                color_slot: 0,
                pinned: false,
                members: vec![addr(1), addr(2), addr(3), addr(4)],
                include_sub_accounts: false,
            }],
        };
        engine.sync_address_book(&book);

        for i in 1..=4u8 {
            let mut st = WalletAccountState::new(addr(i));
            if unified_flags[(i - 1) as usize] {
                st.abstraction = HyperliquidUserAbstraction::UnifiedAccount;
            }
            st.spot_state = Some(HyperliquidSpotState {
                balances: vec![
                    HyperliquidSpotBalance {
                        asset: SmolStr::new("USDC"),
                        token_index: Some(0),
                        total: dec(20_000 * i64::from(i), 0),
                        hold: dec(0, 0),
                        entry_ntl: None,
                    },
                    HyperliquidSpotBalance {
                        asset: SmolStr::new("HYPE"),
                        token_index: Some(150),
                        total: dec(50 * i64::from(i), 0),
                        hold: dec(0, 0),
                        entry_ntl: Some(dec(1_000 * i64::from(i), 0)),
                    },
                ],
                ..HyperliquidSpotState::default()
            });
            st.perp_state = Some(HyperliquidPerpetualState {
                collateral_token: SmolStr::new("USDC"),
                margin_summary: HyperliquidMarginSummary {
                    account_value: dec(25_000 * i64::from(i), 0),
                    total_margin_used: dec(5_000, 0),
                    ..HyperliquidMarginSummary::default()
                },
                positions: vec![
                    HyperliquidPerpetualPosition {
                        listing: perp_key("BTC/USDC:USDC"),
                        dex: None,
                        size: dec(i64::from(i), 1),
                        side: if i % 2 == 0 { PositionSide::Short } else { PositionSide::Long },
                        entry_price: Some(dec(50_000, 0)),
                        mark_price: Some(dec(50_000, 0)),
                        liquidation_price: Some(if i % 2 == 0 { dec(150_000, 0) } else { dec(10_000, 0) }),
                        position_value: Some(dec(5_000 * i64::from(i), 0)),
                        unrealized_pnl: dec(0, 0),
                        margin: Some(dec(2_000, 0)),
                        funding_all_time: None,
                        funding_since_open: dec(0, 0),
                        funding_since_change: None,
                        leverage: None,
                        return_on_equity: None,
                        max_leverage: None,
                    },
                    HyperliquidPerpetualPosition {
                        listing: perp_key("ETH/USDC:USDC"),
                        dex: None,
                        size: dec(i64::from(i) * 2, 0),
                        side: PositionSide::Long,
                        entry_price: Some(dec(3_000, 0)),
                        mark_price: Some(dec(3_000, 0)),
                        liquidation_price: Some(dec(500, 0)),
                        position_value: Some(dec(6_000 * i64::from(i), 0)),
                        unrealized_pnl: dec(0, 0),
                        margin: Some(dec(1_000, 0)),
                        funding_all_time: None,
                        funding_since_open: dec(0, 0),
                        funding_since_change: None,
                        leverage: None,
                        return_on_equity: None,
                        max_leverage: None,
                    },
                ],
                ..HyperliquidPerpetualState::default()
            });
            engine.upsert_wallet_state(st);
        }

        let ctxs = vec![
            HyperliquidAssetContext {
                listing: perp_key("BTC/USDC:USDC"),
                mark_price: Some(dec(i64::from(btc_px), 0)),
                mid_price: None,
            },
            HyperliquidAssetContext {
                listing: perp_key("ETH/USDC:USDC"),
                mark_price: Some(dec(i64::from(eth_px), 0)),
                mid_price: None,
            },
            HyperliquidAssetContext {
                listing: spot_key("HYPE/USDC"),
                mark_price: Some(dec(i64::from(hype_px), 0)),
                mid_price: None,
            },
        ];
        let _ = engine.on_fast_asset_ctxs(&ctxs, 2.0, true);

        let price_fn = |k: &str| engine.mark_price(k);
        let funding_fn = |k: &str| engine.funding_rate_hr(k);
        let mut expected_metrics = Vec::new();
        for i in 1..=4u8 {
            let st = engine.state(addr(i)).unwrap();
            let m = engine.account_metrics(addr(i)).unwrap();
            let exact = compute_wallet_metrics(st, &price_fn, &funding_fn);
            prop_assert!((m.total_equity - exact.total_equity).abs() <= 1e-6);
            prop_assert!((m.perp_upnl - exact.perp_upnl).abs() <= 1e-6);
            prop_assert!((m.spot_upnl - exact.spot_upnl).abs() <= 1e-6);
            prop_assert!((m.total_upnl - exact.total_upnl).abs() <= 1e-6);
            prop_assert!((m.gross_exposure - exact.gross_exposure).abs() <= 1e-6);
            prop_assert!((m.net_exposure - exact.net_exposure).abs() <= 1e-6);
            expected_metrics.push(exact);
        }
        let expected_agg = aggregate_wallet_metrics(expected_metrics.iter());
        let actual_agg = engine.all_wallets_aggregate();
        prop_assert!((actual_agg.total_equity - expected_agg.total_equity).abs() <= 1e-5);
        prop_assert!((actual_agg.total_upnl - expected_agg.total_upnl).abs() <= 1e-5);
        prop_assert!((actual_agg.gross_exposure - expected_agg.gross_exposure).abs() <= 1e-5);

        let b_agg = engine.bundle_aggregate(&bid).unwrap();
        prop_assert!((b_agg.total_equity - expected_agg.total_equity).abs() <= 1e-5);
    }
}
