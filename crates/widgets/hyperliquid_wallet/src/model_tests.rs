use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    hyperliquid::{HyperliquidFundingEvent, HyperliquidLedgerEvent, HyperliquidUserFill},
    instrument::ListingKey,
    market::TradeSide,
    venue::{HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};
use smol_str::SmolStr;

use crate::{
    address_book::BundleId,
    model::{
        DetailTarget, EffectiveStreamKind, EndpointFaultMap, EndpointKind, EndpointStatus,
        HistoryTableKind, HistoryTableWatermark, MAX_HISTORY_WINDOW_MS, MAX_SESSION_HISTORY_ITEMS,
        MasterSortColumn, RowKey, SlotBitset, WalletAccountState, WalletHistoryState,
        canonical_listing_key, canonical_spot_token_key, dec_to_f64, display_coin_label,
        extract_base_symbol, extract_quote_symbol, is_spot_listing,
    },
};

fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[19] = n;
    EvmAddress::from_bytes(b)
}

fn make_fill(wallet: EvmAddress, ts_ms: i64, tid: u64, oid: u64) -> HyperliquidUserFill {
    HyperliquidUserFill {
        address: wallet,
        listing: ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        tid,
        oid,
        hash: None,
        timestamp: UnixMillis::new(ts_ms).unwrap(),
        side: TradeSide::Buy,
        quantity: Decimal::new(1, 0),
        price: Decimal::new(50_000, 0),
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::new(5, 0),
        fee_token: SmolStr::new("USDC"),
        builder_fee: None,
        twap_id: None,
        crossed: true,
        liquidation: None,
        direction: None,
    }
}

fn make_funding(wallet: EvmAddress, ts_ms: i64, usdc: i64) -> HyperliquidFundingEvent {
    HyperliquidFundingEvent {
        address: wallet,
        listing: ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        timestamp: UnixMillis::new(ts_ms).unwrap(),
        hash: None,
        usdc: Decimal::new(usdc, 2),
        position_size: Decimal::new(1, 0),
        funding_rate: Decimal::new(1, 4),
    }
}

fn make_ledger(wallet: EvmAddress, ts_ms: i64, kind: &str, amt: i64) -> HyperliquidLedgerEvent {
    HyperliquidLedgerEvent {
        address: wallet,
        hash: None,
        kind: SmolStr::new(kind),
        asset: Some(SmolStr::new("USDC")),
        amount: Some(Decimal::new(amt, 0)),
        value: Some(Decimal::new(amt, 0)),
        transfer_direction: None,
        timestamp: UnixMillis::new(ts_ms).unwrap(),
        detail: None,
    }
}

#[test]
fn row_keys_and_detail_target_are_deterministic_and_distinct() {
    let a = addr(1);
    let b = addr(2);
    let k_wallet = RowKey::wallet(a);
    let k_sub = RowKey::sub_account(a, b);
    let k_perp = RowKey::perp(a, HYPERLIQUID_CORE_PERP, "BTC/USDC:USDC");
    let k_spot = RowKey::spot(a, "BTC");
    let k_order = RowKey::open_order(a, 42);
    let k_twap = RowKey::twap_active(a, 42);
    assert_eq!(k_wallet, RowKey::wallet(a));
    assert_ne!(k_wallet, k_sub);
    assert_ne!(k_sub, RowKey::wallet(b));
    assert_ne!(k_wallet, k_perp);
    assert_ne!(k_perp, k_spot);
    assert_ne!(k_order, k_twap);

    let t_bundle = DetailTarget::Bundle(BundleId::new_static("desk"));
    let t_wallet = DetailTarget::Wallet { address: a };
    let t_sub = DetailTarget::SubAccount { parent: a, sub: b };
    assert!(t_bundle.is_bundle());
    assert!(t_bundle.ws_target_addr().is_none());
    assert_eq!(t_wallet.ws_target_addr(), Some(a));
    assert_eq!(t_sub.ws_target_addr(), Some(b));
    assert!(t_sub.is_single_account());
    assert_ne!(
        t_sub.row_key(),
        DetailTarget::Wallet { address: b }.row_key()
    );
    assert_eq!(MasterSortColumn::ALL.len(), 6);
}

#[test]
fn endpoint_fault_map_tracks_independent_statuses() {
    let mut map = EndpointFaultMap::default();
    assert!(!map.has_failures());
    assert!(map.last_updated_ms().is_none());

    map.set_loading(EndpointKind::Clearinghouse);
    assert_eq!(
        map.status(EndpointKind::Clearinghouse),
        &EndpointStatus::Loading
    );

    map.set_fresh(EndpointKind::Clearinghouse, 1_000);
    map.set_failed(EndpointKind::VaultEquities, "timeout", 1_500, true);
    assert!(map.has_failures());
    assert!(!map.has_core_failures());
    assert_eq!(map.last_updated_ms(), Some(1_000));
    let failed = map.failed_endpoints();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].0, EndpointKind::VaultEquities);

    map.set_failed(EndpointKind::Clearinghouse, "down", 2_000, true);
    map.set_failed(EndpointKind::SpotState, "down", 2_000, true);
    assert!(map.has_core_failures());

    map.clear();
    assert!(!map.has_failures());
}

#[test]
fn symbol_helpers_and_watermarks_work() {
    let core_perp = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        "BTC/USDC:USDC",
    );
    let hip3_perp = ListingKey::new(
        VenueRoute::new(VenueId::Hyperliquid, "perp-dex:flx"),
        "BTC/USDH:USDH",
    );
    let spot = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        "HYPE/USDC",
    );

    assert_ne!(
        canonical_listing_key(&core_perp),
        canonical_listing_key(&hip3_perp)
    );
    assert_eq!(extract_base_symbol(core_perp.symbol.as_str()), "BTC");
    assert_eq!(
        extract_quote_symbol(hip3_perp.symbol.as_str()),
        Some("USDH")
    );
    assert!(is_spot_listing(&spot));
    assert!(!is_spot_listing(&core_perp));
    assert_eq!(
        display_coin_label(&hip3_perp, Some("flx")).as_str(),
        "flx:BTC"
    );
    assert_eq!(canonical_spot_token_key("hype").as_str(), "token:HYPE");
    assert_eq!(dec_to_f64(Decimal::new(125, 2)), 1.25);

    let wm = HistoryTableWatermark {
        covered_start_ms: Some(1_000),
        covered_end_ms: Some(2_000),
        exhausted_left: false,
        ws_continuous: false,
    };
    assert!(wm.satisfies_start(1_000));
    assert!(wm.satisfies_start(1_500));
    assert!(!wm.satisfies_start(500));
    let wm_exhausted = HistoryTableWatermark {
        exhausted_left: true,
        ..wm
    };
    assert!(wm_exhausted.satisfies_start(0));

    assert!(EffectiveStreamKind::PermanentWs.is_ws());
    assert!(EffectiveStreamKind::TemporaryFocusWs.is_ws());
    assert!(!EffectiveStreamKind::RestFocused.is_ws());
    assert!(!EffectiveStreamKind::RestBackground.is_ws());

    let state = WalletAccountState::new(addr(9));
    assert_eq!(state.address, addr(9));
    assert_eq!(state.sub_writeback_ts, 0);
}

#[test]
fn slot_bitset_supports_over_128_slots_and_set_operations() {
    let mut a = SlotBitset::new();
    assert!(a.is_empty());
    a.set(0);
    a.set(63);
    a.set(64);
    a.set(129);
    a.set(200);
    assert!(!a.is_empty());
    assert!(a.contains(0));
    assert!(a.contains(63));
    assert!(a.contains(64));
    assert!(a.contains(129));
    assert!(a.contains(200));
    assert!(!a.contains(1));
    assert!(!a.contains(256));
    assert_eq!(a.count_ones(), 5);
    let ones: Vec<usize> = a.iter_ones().collect();
    assert_eq!(ones, vec![0, 63, 64, 129, 200]);

    let mut b = SlotBitset::new();
    b.set(64);
    b.set(300);
    a.or_assign(&b);
    let merged: Vec<usize> = a.iter_ones().collect();
    assert_eq!(merged, vec![0, 63, 64, 129, 200, 300]);

    a.clear();
    assert!(a.is_empty());
    assert_eq!(a.count_ones(), 0);
}

#[test]
fn history_ordered_slice_merge_dedup_90d_cutoff_and_50k_whole_ms_eviction() {
    let w = addr(1);
    let now_ms = 1_700_000_000_000i64;
    let mut hist = WalletHistoryState::default();

    assert!(hist.merge_fills(
        vec![
            make_fill(w, now_ms - 5_000, 2, 20),
            make_fill(w, now_ms - 10_000, 1, 10),
            make_fill(w, now_ms - MAX_HISTORY_WINDOW_MS - 1_000, 999, 999),
        ],
        now_ms
    ));
    assert_eq!(hist.fills.len(), 2);
    assert_eq!(hist.fills[0].tid, 1);
    assert_eq!(hist.fills[1].tid, 2);

    assert!(hist.merge_fills(
        vec![
            make_fill(w, now_ms - 5_000, 2, 20),
            make_fill(w, now_ms - 1_000, 3, 30),
        ],
        now_ms
    ));
    assert_eq!(hist.fills.len(), 3);
    assert_eq!(
        hist.fills.iter().map(|f| f.tid).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    assert!(hist.merge_fills(vec![make_fill(w, now_ms - 20_000, 0, 0)], now_ms));
    assert_eq!(
        hist.fills.iter().map(|f| f.tid).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );

    assert!(hist.merge_funding(
        vec![
            make_funding(w, now_ms - 1_000, 50),
            make_funding(w, now_ms - 1_000, 50),
            make_funding(w, now_ms - 1_000, 75),
        ],
        now_ms
    ));
    assert_eq!(hist.funding.len(), 2);

    assert!(hist.merge_ledger(
        vec![
            make_ledger(w, now_ms - 2_000, "deposit", 1_000),
            make_ledger(w, now_ms - 2_000, "deposit", 1_000),
            make_ledger(w, now_ms - 2_000, "withdraw", 500),
        ],
        now_ms
    ));
    assert_eq!(hist.ledger.len(), 2);

    let mut cap_hist = WalletHistoryState::default();
    let base_ts = now_ms - 100_000;
    let mut batch = Vec::with_capacity(MAX_SESSION_HISTORY_ITEMS + 5);
    for i in 0..10u64 {
        batch.push(make_fill(w, base_ts, i, i));
    }
    for i in 10..(MAX_SESSION_HISTORY_ITEMS as u64 + 5) {
        batch.push(make_fill(w, base_ts + 1 + (i as i64), i, i));
    }
    cap_hist.merge_fills(batch, now_ms);
    assert!(cap_hist.fills.len() <= MAX_SESSION_HISTORY_ITEMS);
    assert_eq!(cap_hist.fills.len(), MAX_SESSION_HISTORY_ITEMS - 5);
    assert!(
        cap_hist
            .fills
            .iter()
            .all(|f| f.timestamp.as_i64() > base_ts)
    );
    assert!(cap_hist.watermark(HistoryTableKind::Fills).exhausted_left);
    assert_eq!(
        cap_hist.watermark(HistoryTableKind::Fills).covered_start_ms,
        Some(cap_hist.fills[0].timestamp.as_i64())
    );
}
