use data_core::{address::EvmAddress, decimal::Decimal};
use market_model::{
    instrument::ListingKey,
    venue::{HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};

use crate::{
    config::HistoryWindow,
    model::{
        EffectiveStreamKind, EndpointFaultMap, EndpointKind, EndpointStatus, HistoryCoverage,
        RowKey, WalletAccountState, canonical_listing_key, canonical_spot_token_key, dec_to_f64,
        display_coin_label, extract_base_symbol, extract_quote_symbol, is_spot_listing,
    },
};

fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[19] = n;
    EvmAddress::from_bytes(b)
}

#[test]
fn row_keys_are_deterministic_and_distinct_across_domains() {
    let a = addr(1);
    let k_wallet = RowKey::wallet(a);
    let k_perp = RowKey::perp(a, HYPERLIQUID_CORE_PERP, "BTC/USDC:USDC");
    let k_spot = RowKey::spot(a, "BTC");
    let k_order = RowKey::open_order(a, 42);
    let k_twap = RowKey::twap_active(a, 42);
    assert_eq!(k_wallet, RowKey::wallet(a));
    assert_ne!(k_wallet, k_perp);
    assert_ne!(k_perp, k_spot);
    assert_ne!(k_order, k_twap);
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
fn symbol_helpers_and_history_coverage_work() {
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

    let cov = HistoryCoverage {
        covered_window: Some(HistoryWindow::D30),
        fetched_at_ms: 100,
    };
    assert!(cov.satisfies(HistoryWindow::H24));
    assert!(cov.satisfies(HistoryWindow::D30));
    assert!(!cov.satisfies(HistoryWindow::D90));

    assert!(EffectiveStreamKind::PermanentWs.is_ws());
    assert!(EffectiveStreamKind::TemporaryFocusWs.is_ws());
    assert!(!EffectiveStreamKind::RestFocused.is_ws());
    assert!(!EffectiveStreamKind::RestBackground.is_ws());

    let state = WalletAccountState::new(addr(9));
    assert_eq!(state.address, addr(9));
    assert!(!state.fills_truncated);
}
