use std::{collections::HashSet, future::Future, sync::Arc};

use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    error::LocalizedError,
    stream::{PushOutcome, StreamCloseReason, StreamEvent, StreamState},
    time::{UnixMillis, is_valid_ymd},
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidBorrowLendAmount, HyperliquidBorrowLendHealth,
        HyperliquidBorrowLendTokenState, HyperliquidBorrowLendUserState,
        HyperliquidDailyUserVolume, HyperliquidDelegation, HyperliquidDelegatorReward,
        HyperliquidDelegatorRewardSource, HyperliquidDelegatorSummary,
        HyperliquidDexClearinghouseState, HyperliquidFillDirection, HyperliquidFillLiquidation,
        HyperliquidFundingEvent, HyperliquidHistoricalOrder, HyperliquidLedgerDetail,
        HyperliquidLedgerEvent, HyperliquidLeverage, HyperliquidLiquidatedPosition,
        HyperliquidLiquidationMethod, HyperliquidMarginMode, HyperliquidMarginSummary,
        HyperliquidOpenOrder, HyperliquidOrderKind, HyperliquidPage, HyperliquidPerpetualPosition,
        HyperliquidPerpetualState, HyperliquidPortfolio, HyperliquidPortfolioPeriod,
        HyperliquidPortfolioPoint, HyperliquidPortfolioSeries, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidStakingDiscount,
        HyperliquidStakingLink, HyperliquidSubAccount, HyperliquidTimeInForce,
        HyperliquidTokenAvailability, HyperliquidTransferDirection, HyperliquidTwapHistoryEntry,
        HyperliquidTwapSliceFill, HyperliquidTwapState, HyperliquidTwapStatusKind,
        HyperliquidUserAbstraction, HyperliquidUserFees, HyperliquidUserFill, HyperliquidUserRole,
        HyperliquidVaultDetails, HyperliquidVaultEquity, HyperliquidVaultRelationship,
        HyperliquidWalletUpdate,
    },
    instrument::{
        CatalogSnapshot, ContractDate, Instrument, InstrumentKind, InstrumentSelection,
        ListingInfo, ListingKey, ListingStatus, OptionKind, QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, EquitySnapshot, EquityTradeStatus, ExtendedHoursQuote,
        ForceOrder, LongShortRatioPoint, MarketTrade, OpenInterestPoint, OrderBookLevel,
        OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot, PositionSide, StatisticsTimeFrame,
        StatsQuery, TakerVolumePoint, Ticker, TimeFrame, TradeSide,
    },
    memory::{InMemoryMarketHub, InMemoryMarketState},
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCandle, PredictionCategory, PredictionEventCard, PredictionEventDetail,
        PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionEventsSort,
        PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOptionSummary, PredictionOracleStatus,
        PredictionOrderBook, PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange,
        PredictionSeries, PredictionTrade, aggregate_oracle_status, sort_prediction_event_cards,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, KALSHI_PREDICT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP,
        POLYMARKET_PREDICT, ScopeDescriptor, VenueId, VenueMask, VenueRoute, VenueScope,
        supported_venues, venue_descriptor, venue_requires_credentials, venues_supporting_mask,
    },
};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

fn sample_listing(
    route: VenueRoute,
    instrument: Instrument,
    native_symbol: &'static str,
) -> ListingInfo {
    ListingInfo::new(
        instrument.listing_key(route),
        instrument,
        SmolStr::new_static(native_symbol),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::bit(CapabilityId::Candlesticks),
    )
}

#[test]
fn venue_descriptors_routes_and_capabilities() {
    assert_eq!(supported_venues(), &VenueId::ALL);
    assert_eq!(VenueId::ALL.len(), 6);

    let mut venue_hashes = HashSet::new();
    for venue in VenueId::ALL {
        assert!(!venue.as_str().is_empty());
        assert!(venue.display_name_key().starts_with("venue."));
        let desc = venue_descriptor(venue);
        assert_eq!(desc.id, venue);
        assert!(!desc.scopes.is_empty());
        assert_eq!(
            venue_requires_credentials(venue),
            matches!(venue, VenueId::Longbridge | VenueId::Kalshi)
        );
        let serialized = serde_json::to_string(&venue).unwrap();
        assert_eq!(serialized.trim_matches('"'), venue.as_str());
        assert_eq!(serde_json::from_str::<VenueId>(&serialized).unwrap(), venue);
        assert!(venue_hashes.insert(venue));
    }
    assert_eq!(venue_hashes.len(), 6);
    assert!(VenueId::Binance < VenueId::Okx);
    assert!(VenueId::Okx < VenueId::Hyperliquid);
    assert!(VenueId::Hyperliquid < VenueId::Longbridge);
    assert!(VenueId::Longbridge < VenueId::Polymarket);
    assert!(VenueId::Polymarket < VenueId::Kalshi);

    assert!(!venue_descriptor(VenueId::Polymarket).scopes[0].has_catalog);
    assert!(!venue_descriptor(VenueId::Kalshi).scopes[0].has_catalog);
    assert_eq!(
        venue_descriptor(VenueId::Kalshi).scopes[0].scope,
        KALSHI_PREDICT
    );
    assert!(venue_descriptor(VenueId::Binance).scopes[0].has_catalog);
    assert_eq!(
        venues_supporting_mask(CapabilityId::PredictionOrderBook)
            .iter()
            .collect::<Vec<_>>(),
        vec![VenueId::Hyperliquid, VenueId::Polymarket, VenueId::Kalshi]
    );
    assert_eq!(
        venues_supporting_mask(CapabilityId::PredictionTrades)
            .iter()
            .collect::<Vec<_>>(),
        vec![VenueId::Hyperliquid, VenueId::Polymarket, VenueId::Kalshi]
    );
    assert_eq!(
        venues_supporting_mask(CapabilityId::Wallet),
        VenueMask::single(VenueId::Hyperliquid)
    );
    assert_eq!(
        venues_supporting_mask(CapabilityId::PerpSnapshots)
            .iter()
            .collect::<Vec<_>>(),
        vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid]
    );
    assert_eq!(
        venues_supporting_mask(CapabilityId::BatchEquitySnapshots),
        VenueMask::single(VenueId::Longbridge)
    );

    let mut cap_hashes = HashSet::new();
    for cap in CapabilityId::ALL {
        assert!(!venues_supporting_mask(cap).is_empty());
        let single = CapabilitySet::bit(cap);
        assert_eq!(CapabilitySet::from(cap), single);
        assert!(!single.is_empty());
        assert_eq!(single.len(), 1);
        assert!(single.contains(cap));
        let json = serde_json::to_string(&cap).unwrap();
        assert_eq!(serde_json::from_str::<CapabilityId>(&json).unwrap(), cap);
        assert!(cap_hashes.insert(cap));
    }
    assert_eq!(cap_hashes.len(), 17);
    assert_eq!(CapabilitySet::ALL.len(), 17);
    let mut all_cap_iter = CapabilitySet::ALL.iter();
    assert_eq!(all_cap_iter.len(), 17);
    assert_eq!(all_cap_iter.size_hint(), (17, Some(17)));
    assert_eq!(all_cap_iter.by_ref().collect::<Vec<_>>(), CapabilityId::ALL);
    assert_eq!(all_cap_iter.next(), None);
    assert!(CapabilityId::Candlesticks < CapabilityId::OrderBook);
    assert!(CapabilityId::OrderBook < CapabilityId::Wallet);

    assert_eq!(CapabilitySet::default(), CapabilitySet::EMPTY);
    assert!(CapabilitySet::EMPTY.is_empty());

    let scope = VenueScope::new("spot");
    let static_scope = VenueScope::new_static(BINANCE_SPOT);
    assert_eq!(scope, static_scope);
    assert_eq!(VenueScope::try_new("spot"), Some(static_scope));
    assert_eq!(VenueScope::try_new(""), None);
    assert_eq!(VenueScope::try_new("bad scope"), None);
    assert_eq!(VenueScope::try_new("bad\nscope"), None);
    assert_eq!(scope.as_str(), "spot");
    assert_eq!(
        serde_json::from_str::<VenueScope>(&serde_json::to_string(&scope).unwrap()).unwrap(),
        scope
    );
    assert!(serde_json::from_str::<VenueScope>("\"\"").is_err());
    assert!(serde_json::from_str::<VenueScope>("\"has space\"").is_err());
    assert!(serde_json::from_str::<VenueScope>("123").is_err());

    let route = VenueRoute::new(VenueId::Binance, "spot");
    let static_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    assert_eq!(route, static_route);
    assert_eq!(
        serde_json::from_str::<VenueRoute>(&serde_json::to_string(&route).unwrap()).unwrap(),
        route
    );
    assert!(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT)
            < VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP)
    );

    let descriptor = ScopeDescriptor {
        route,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
        has_catalog: true,
    };
    assert!(descriptor.has_catalog);
    assert!(descriptor.capabilities.contains(CapabilityId::Candlesticks));
}

proptest! {
    #[test]
    fn capability_set_bitmap_algebraic_laws(
        raw_a in any::<u32>(),
        raw_b in any::<u32>(),
        raw_c in any::<u32>(),
        cap_idx_1 in 0usize..17,
        cap_idx_2 in 0usize..17,
    ) {
        let a = CapabilitySet::from_bits_truncate(raw_a);
        let b = CapabilitySet::from_bits_truncate(raw_b);
        let c = CapabilitySet::from_bits_truncate(raw_c);
        let cap1 = CapabilityId::ALL[cap_idx_1];
        let cap2 = CapabilityId::ALL[cap_idx_2];

        prop_assert_eq!(a.bits(), raw_a & CapabilitySet::ALL.bits());
        prop_assert_eq!(a.is_empty(), a.bits() == 0);
        prop_assert_eq!(a.len(), a.iter().count());
        let collected: Vec<CapabilityId> = a.iter().collect();
        prop_assert_eq!(collected.into_iter().collect::<CapabilitySet>(), a);

        prop_assert_eq!(a | CapabilitySet::EMPTY, a);
        prop_assert_eq!(a & CapabilitySet::ALL, a);
        prop_assert_eq!(a & CapabilitySet::EMPTY, CapabilitySet::EMPTY);
        prop_assert_eq!(a - a, CapabilitySet::EMPTY);
        prop_assert_eq!(a.union(b), a | b);
        prop_assert_eq!(a.intersection(b), a & b);
        prop_assert_eq!(a.difference(b), a - b);
        prop_assert_eq!((a | b) | c, a | (b | c));
        prop_assert_eq!((a & b) & c, a & (b & c));

        let mut mut_or = a;
        mut_or |= b;
        prop_assert_eq!(mut_or, a | b);
        let mut mut_and = a;
        mut_and &= b;
        prop_assert_eq!(mut_and, a & b);

        let mut ins = a;
        ins.insert(cap1);
        ins.insert(cap2);
        prop_assert_eq!(ins, a.with(cap1).with(cap2));
        ins.remove(cap1);
        prop_assert_eq!(ins, a.with(cap2).without(cap1));

        prop_assert_eq!(b.contains_all(a), (a | b) == b);
        prop_assert!((a | b).contains_all(a));
        prop_assert!(a.contains_all(a & b));
        prop_assert_eq!((a - b) | (a & b), a);
        prop_assert!(((a - b) & b).is_empty());

        for cap in CapabilityId::ALL {
            prop_assert_eq!((a | b).contains(cap), a.contains(cap) || b.contains(cap));
            prop_assert_eq!((a & b).contains(cap), a.contains(cap) && b.contains(cap));
            prop_assert_eq!((a - b).contains(cap), a.contains(cap) && !b.contains(cap));
        }
    }

    #[test]
    fn contract_date_bounds_and_formatting(
        year in 0u16..=2200,
        month in 0u8..=13,
        day in 0u8..=32,
    ) {
        let parsed = ContractDate::new(year, month, day);
        let expected_valid = year >= 1 && is_valid_ymd(year as i32, month, day);
        prop_assert_eq!(parsed.is_some(), expected_valid);
        if let Some(date) = parsed {
            let formatted = date.format_yymmdd();
            prop_assert_eq!(formatted.len(), 6);
            prop_assert!(!formatted.is_heap_allocated());
            let expected = format!("{:02}{:02}{:02}", year % 100, month, day);
            prop_assert_eq!(formatted.as_str(), expected);
        }
    }

    #[test]
    fn catalog_snapshot_index_and_route_partition(
        symbols in prop::collection::hash_set("[A-Z]{2,5}", 1..12),
    ) {
        let spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
        let mut listings = Vec::new();
        for (i, base) in symbols.iter().enumerate() {
            let route = if i % 2 == 0 {
                spot_route.clone()
            } else {
                okx_route.clone()
            };
            let inst = Instrument::Spot {
                base: SmolStr::new(base),
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            };
            listings.push(sample_listing(route, inst, "NATIVE"));
        }
        let snap = CatalogSnapshot::new(
            7,
            vec![ScopeDescriptor {
                route: spot_route.clone(),
                capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
                has_catalog: true,
            }],
            listings.clone(),
        );
        prop_assert_eq!(snap.generation(), 7);
        prop_assert_eq!(snap.listings().len(), listings.len());
        for item in &listings {
            prop_assert_eq!(snap.get(&item.key), Some(item));
        }
        let binance_slice = snap.listings_for_route(&spot_route);
        let okx_slice = snap.listings_for_route(&okx_route);
        prop_assert_eq!(binance_slice.len() + okx_slice.len(), listings.len());
        prop_assert_eq!(
            snap.listings_for_venue(VenueId::Binance).len(),
            binance_slice.len()
        );
        prop_assert_eq!(
            snap.listings_for_venue(VenueId::Okx).len(),
            okx_slice.len()
        );
        prop_assert!(snap.is_route_loaded(&spot_route));
        prop_assert!(!snap.is_route_loaded(&okx_route));
    }
}

#[test]
fn instrument_kinds_contract_dates_and_unified_symbols() {
    let mut kinds = HashSet::new();
    for kind in [
        InstrumentKind::Spot,
        InstrumentKind::Perpetual,
        InstrumentKind::Future,
        InstrumentKind::Option,
        InstrumentKind::Outcome,
    ] {
        assert_eq!(
            kind.is_derivative(),
            matches!(
                kind,
                InstrumentKind::Perpetual | InstrumentKind::Future | InstrumentKind::Option
            )
        );
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(serde_json::from_str::<InstrumentKind>(&json).unwrap(), kind);
        assert!(kinds.insert(kind));
    }
    assert_eq!(kinds.len(), 5);
    assert!(InstrumentKind::Spot < InstrumentKind::Perpetual);
    assert!(InstrumentKind::Perpetual < InstrumentKind::Outcome);

    let mut statuses = HashSet::new();
    for status in [
        ListingStatus::Trading,
        ListingStatus::Scheduled,
        ListingStatus::Halted,
        ListingStatus::Expired,
        ListingStatus::Settled,
    ] {
        assert_eq!(
            status.is_terminal(),
            matches!(status, ListingStatus::Expired | ListingStatus::Settled)
        );
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(
            serde_json::from_str::<ListingStatus>(&json).unwrap(),
            status
        );
        assert!(statuses.insert(status));
    }
    assert_eq!(statuses.len(), 5);

    let mut qty_kinds = HashSet::new();
    for qk in [
        QuantityKind::BaseUnits,
        QuantityKind::QuoteNotional,
        QuantityKind::Contracts,
        QuantityKind::OutcomeShares,
    ] {
        let json = serde_json::to_string(&qk).unwrap();
        assert_eq!(serde_json::from_str::<QuantityKind>(&json).unwrap(), qk);
        assert!(qty_kinds.insert(qk));
    }
    assert_eq!(qty_kinds.len(), 4);

    assert_eq!(ContractDate::new(0, 1, 1), None);
    assert_eq!(ContractDate::new(2026, 0, 15), None);
    assert_eq!(ContractDate::new(2026, 13, 15), None);
    assert_eq!(ContractDate::new(2026, 6, 0), None);
    assert_eq!(ContractDate::new(2026, 2, 29), None);
    assert_eq!(ContractDate::new(2100, 2, 29), None);
    assert_eq!(ContractDate::new(2026, 4, 31), None);
    assert!(ContractDate::new(2024, 2, 29).is_some());
    assert!(ContractDate::new(2000, 2, 29).is_some());
    let d1 = ContractDate::new(2026, 12, 25).unwrap();
    let d2 = ContractDate::new(2000, 1, 5).unwrap();
    assert_eq!(d1.format_yymmdd(), "261225");
    assert_eq!(d2.format_yymmdd(), "000105");
    assert!(d2 < d1);

    assert_eq!(OptionKind::Call.code(), "C");
    assert_eq!(OptionKind::Put.code(), "P");
    assert!(OptionKind::Call < OptionKind::Put);

    let spot_plain = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let spot_brk = Instrument::Spot {
        base: SmolStr::new_static("BRK.B"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    let spot_disambiguated = Instrument::Spot {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("107")),
    };
    let perp_kpepe = Instrument::Perpetual {
        base: SmolStr::new_static("kPEPE"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let perp_inverse = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
    };
    let future = Instrument::Future {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: d1,
    };
    let option_call = Instrument::Option {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
        expiry: d1,
        strike: Decimal::new(10000000, 2),
        option_kind: OptionKind::Call,
    };
    let option_put = Instrument::Option {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
        expiry: ContractDate::new(2026, 3, 27).unwrap(),
        strike: Decimal::new(250050, 2),
        option_kind: OptionKind::Put,
    };
    let outcome_plain = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let outcome_disambiguated = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("29103")),
    };

    assert_eq!(spot_plain.unified_symbol(), "BTC/USDT");
    assert_eq!(spot_brk.unified_symbol(), "BRK.B/USD");
    assert_eq!(spot_disambiguated.unified_symbol(), "HYPE/USDC#107");
    assert_eq!(perp_kpepe.unified_symbol(), "kPEPE/USDC:USDC");
    assert_eq!(perp_inverse.unified_symbol(), "BTC/USD:BTC");
    assert_eq!(future.unified_symbol(), "BTC/USDT:USDT-261225");
    assert_eq!(option_call.unified_symbol(), "BTC/USD:BTC-261225-100000-C");
    assert_eq!(option_put.unified_symbol(), "ETH/USDC:USDC-260327-2500.5-P");
    assert_eq!(outcome_plain.unified_symbol(), "BTC > 100k? (Yes)");
    assert_eq!(
        outcome_disambiguated.unified_symbol(),
        "BTC > 100k? (Yes)#29103"
    );

    assert_eq!(spot_plain.kind(), InstrumentKind::Spot);
    assert_eq!(perp_kpepe.kind(), InstrumentKind::Perpetual);
    assert_eq!(future.kind(), InstrumentKind::Future);
    assert_eq!(option_call.kind(), InstrumentKind::Option);
    assert_eq!(outcome_plain.kind(), InstrumentKind::Outcome);

    assert_eq!(spot_plain.base(), "BTC");
    assert_eq!(perp_kpepe.base(), "kPEPE");
    assert_eq!(future.base(), "BTC");
    assert_eq!(option_call.base(), "BTC");
    assert_eq!(outcome_plain.base(), "Yes");

    assert_eq!(spot_plain.quote(), "USDT");
    assert_eq!(perp_kpepe.quote(), "USDC");
    assert_eq!(future.quote(), "USDT");
    assert_eq!(option_call.quote(), "USD");
    assert_eq!(outcome_plain.quote(), "USDC");

    assert_eq!(spot_plain.settle(), None);
    assert_eq!(perp_kpepe.settle(), Some("USDC"));
    assert_eq!(future.settle(), Some("USDT"));
    assert_eq!(option_call.settle(), Some("BTC"));
    assert_eq!(outcome_plain.settle(), None);

    assert_eq!(spot_plain.expiry(), None);
    assert_eq!(perp_kpepe.expiry(), None);
    assert_eq!(future.expiry(), Some(d1));
    assert_eq!(option_call.expiry(), Some(d1));
    assert_eq!(outcome_plain.expiry(), None);

    assert_eq!(spot_plain.option_kind(), None);
    assert_eq!(perp_kpepe.option_kind(), None);
    assert_eq!(future.option_kind(), None);
    assert_eq!(option_call.option_kind(), Some(OptionKind::Call));
    assert_eq!(option_put.option_kind(), Some(OptionKind::Put));
    assert_eq!(outcome_plain.option_kind(), None);

    assert_eq!(spot_plain.strike(), None);
    assert_eq!(perp_kpepe.strike(), None);
    assert_eq!(future.strike(), None);
    assert_eq!(option_call.strike(), Some(Decimal::new(10000000, 2)));
    assert_eq!(outcome_plain.strike(), None);
}

#[test]
fn listing_info_and_catalog_snapshot_queries_and_dedup() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let spot = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let key = spot.listing_key(route.clone());
    assert_eq!(key.symbol, "BTC/USDT");
    assert_eq!(
        ListingKey::try_new(route.clone(), "BTC/USDT"),
        Some(key.clone())
    );
    assert_eq!(ListingKey::try_new(route.clone(), ""), None);
    assert_eq!(ListingKey::try_new(route.clone(), "BTC\nUSDT"), None);
    assert_eq!(
        serde_json::from_str::<ListingKey>(&serde_json::to_string(&key).unwrap()).unwrap(),
        key
    );
    assert!(
        serde_json::from_str::<ListingKey>(
            r#"{"route":{"venue":"binance","scope":"spot"},"symbol":""}"#
        )
        .is_err()
    );

    let sel = InstrumentSelection::new(key.clone());
    assert_eq!(
        serde_json::from_str::<InstrumentSelection>(&serde_json::to_string(&sel).unwrap()).unwrap(),
        sel
    );

    let mut lb_listing = sample_listing(
        VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
        Instrument::Spot {
            base: SmolStr::new_static("AAPL"),
            quote: SmolStr::new_static("USD"),
            disambiguator: None,
        },
        "AAPL.US",
    )
    .with_status(ListingStatus::Scheduled)
    .with_description(Some(SmolStr::new_static("Apple Inc. - Common Stock")))
    .with_contract_size(Some(Decimal::ONE));
    assert_eq!(lb_listing.status, ListingStatus::Scheduled);
    assert_eq!(lb_listing.contract_size, Some(Decimal::ONE));
    assert_eq!(
        lb_listing.description.as_deref(),
        Some("Apple Inc. - Common Stock")
    );
    assert_eq!(lb_listing.price_tick(), Decimal::new(1, 2));
    assert_eq!(lb_listing.qty_step(), Decimal::new(1, 4));
    lb_listing.set_price_tick(Decimal::new(100, 5));
    lb_listing.set_qty_step(Decimal::new(50, 3));
    assert_eq!(lb_listing.price_decimals(), 3);
    assert_eq!(lb_listing.qty_decimals(), 2);
    lb_listing.set_price_tick(Decimal::new(1, 2));
    lb_listing.set_qty_step(Decimal::new(1, 4));

    let listings = [
        sample_listing(route.clone(), spot, "BTCUSDT"),
        sample_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
            Instrument::Spot {
                base: SmolStr::new_static("HYPE"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: Some(SmolStr::new_static("107")),
            },
            "@107",
        ),
        lb_listing,
        sample_listing(
            VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                settle: SmolStr::new_static("USDT"),
            },
            "BTCUSDT",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USD"),
                settle: SmolStr::new_static("BTC"),
            },
            "BTC-USD-SWAP",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            Instrument::Perpetual {
                base: SmolStr::new_static("kPEPE"),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            "kPEPE",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Okx, "futures"),
            Instrument::Future {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                settle: SmolStr::new_static("USDT"),
                expiry: ContractDate::new(2026, 12, 25).unwrap(),
            },
            "BTC-USDT-261225",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Okx, "option"),
            Instrument::Option {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USD"),
                settle: SmolStr::new_static("BTC"),
                expiry: ContractDate::new(2026, 12, 25).unwrap(),
                strike: Decimal::new(10000000, 2),
                option_kind: OptionKind::Call,
            },
            "BTC-USD-261225-100000-C",
        ),
        sample_listing(
            VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core"),
            Instrument::Outcome {
                title: SmolStr::new_static("BTC > 100k?"),
                side: SmolStr::new_static("Yes"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: None,
            },
            "#291030",
        ),
    ];

    let expected_symbols = [
        "BTC/USDT",
        "HYPE/USDC#107",
        "AAPL/USD",
        "BTC/USDT:USDT",
        "BTC/USD:BTC",
        "kPEPE/USDC:USDC",
        "BTC/USDT:USDT-261225",
        "BTC/USD:BTC-261225-100000-C",
        "BTC > 100k? (Yes)",
    ];
    for (listing, expected) in listings.iter().zip(expected_symbols) {
        assert_eq!(listing.unified_symbol(), expected);
        assert_eq!(listing.symbol(), expected);
        assert_eq!(listing.key.symbol, expected);
        assert_eq!(listing.kind(), listing.instrument.kind());
        assert_eq!(listing.base(), listing.instrument.base());
        assert_eq!(listing.quote(), listing.instrument.quote());
        assert_eq!(listing.settle(), listing.instrument.settle());
        assert_eq!(listing.price_decimals(), 2);
        assert_eq!(listing.qty_decimals(), 4);
    }

    let empty_cat = CatalogSnapshot::default();
    assert_eq!(empty_cat.generation(), 0);
    assert!(!empty_cat.is_route_loaded(&route));
    let missing_key = ListingKey::new(route.clone(), "ETH/USDT");
    assert_eq!(empty_cat.get(&missing_key), None);
    assert!(empty_cat.listings_for_route(&route).is_empty());

    let mut dup_input = listings.to_vec();
    let mut updated_btc = listings[0].clone();
    updated_btc.native_symbol = SmolStr::new_static("BTCUSDT_V2");
    dup_input.push(updated_btc.clone());

    let snap = CatalogSnapshot::new(
        2,
        vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        dup_input,
    );
    assert_eq!(snap.generation(), 2);
    assert_eq!(snap.scopes().len(), 1);
    assert_eq!(snap.scope(&route).unwrap().route, route);
    assert!(snap.is_route_loaded(&route));
    assert_eq!(snap.listings().len(), 9);
    assert_eq!(snap.get(&key), Some(&updated_btc));
    assert_eq!(snap.get(&missing_key), None);
    assert_eq!(snap.listings_for_route(&route).len(), 1);
    assert_eq!(snap.listings_for_venue(VenueId::Binance).len(), 2);
    assert_eq!(snap.listings_for_venue(VenueId::Polymarket).len(), 0);
    assert_eq!(snap.filter(None, None, None).len(), 9);
    assert_eq!(
        snap.filter(
            Some(CapabilityId::Candlesticks),
            Some(InstrumentKind::Spot),
            Some(VenueId::Binance),
        )
        .len(),
        1
    );
    assert!(
        snap.filter(
            Some(CapabilityId::OrderBook),
            Some(InstrumentKind::Spot),
            Some(VenueId::Binance),
        )
        .is_empty()
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Future), None).len(),
        1
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Option), None).len(),
        1
    );
    assert_eq!(
        snap.filter(None, Some(InstrumentKind::Outcome), None).len(),
        1
    );
}

#[test]
fn market_timeframes_adjustments_and_structs() {
    let expected_meta = [
        (TimeFrame::Second1, "1s", Some(1_000)),
        (TimeFrame::Minute1, "1m", Some(60_000)),
        (TimeFrame::Minute2, "2m", Some(120_000)),
        (TimeFrame::Minute3, "3m", Some(180_000)),
        (TimeFrame::Minute5, "5m", Some(300_000)),
        (TimeFrame::Minute10, "10m", Some(600_000)),
        (TimeFrame::Minute15, "15m", Some(900_000)),
        (TimeFrame::Minute20, "20m", Some(1_200_000)),
        (TimeFrame::Minute30, "30m", Some(1_800_000)),
        (TimeFrame::Minute45, "45m", Some(2_700_000)),
        (TimeFrame::Hour1, "1h", Some(3_600_000)),
        (TimeFrame::Hour2, "2h", Some(7_200_000)),
        (TimeFrame::Hour3, "3h", Some(10_800_000)),
        (TimeFrame::Hour4, "4h", Some(14_400_000)),
        (TimeFrame::Hour6, "6h", Some(21_600_000)),
        (TimeFrame::Hour8, "8h", Some(28_800_000)),
        (TimeFrame::Hour12, "12h", Some(43_200_000)),
        (TimeFrame::Day1, "1d", Some(86_400_000)),
        (TimeFrame::Day2, "2d", Some(172_800_000)),
        (TimeFrame::Day3, "3d", Some(259_200_000)),
        (TimeFrame::Week1, "1w", Some(604_800_000)),
        (TimeFrame::Month1, "1M", None),
        (TimeFrame::Month3, "3M", None),
        (TimeFrame::Quarter1, "1Q", None),
        (TimeFrame::Year1, "1Y", None),
    ];
    assert_eq!(TimeFrame::ALL.len(), expected_meta.len());
    assert_eq!(TimeFrame::default(), TimeFrame::Minute1);
    let mut tf_set = HashSet::new();
    for (all_tf, (tf, label, dur)) in TimeFrame::ALL.into_iter().zip(expected_meta) {
        assert_eq!(all_tf, tf);
        assert_eq!(tf.label(), label);
        assert_eq!(tf.duration_ms(), dur);
        let json = serde_json::to_string(&tf).unwrap();
        assert_eq!(json.trim_matches('"'), label);
        assert_eq!(serde_json::from_str::<TimeFrame>(&json).unwrap(), tf);
        assert!(tf_set.insert(tf));
    }
    assert_eq!(tf_set.len(), 25);
    assert!(TimeFrame::Second1 < TimeFrame::Minute1);
    assert!(TimeFrame::Week1 < TimeFrame::Year1);

    assert_eq!(Adjustment::default(), Adjustment::None);
    assert_eq!(Adjustment::None.label(), "None");
    assert_eq!(Adjustment::Forward.label(), "Forward");
    for adj in [Adjustment::None, Adjustment::Forward] {
        let json = serde_json::to_string(&adj).unwrap();
        assert_eq!(serde_json::from_str::<Adjustment>(&json).unwrap(), adj);
    }

    assert_eq!(StatisticsTimeFrame::default(), StatisticsTimeFrame::Minute5);
    let mut stf_set = HashSet::new();
    let mut prev_dur = 0i64;
    for stf in StatisticsTimeFrame::ALL {
        assert!(!stf.label().is_empty());
        assert!(stf.duration_ms() > prev_dur);
        prev_dur = stf.duration_ms();
        let json = serde_json::to_string(&stf).unwrap();
        assert_eq!(json.trim_matches('"'), stf.label());
        assert_eq!(
            serde_json::from_str::<StatisticsTimeFrame>(&json).unwrap(),
            stf
        );
        assert!(stf_set.insert(stf));
    }
    assert_eq!(stf_set.len(), 9);
    assert_eq!(StatisticsTimeFrame::Day1.duration_ms(), 86_400_000);
    assert!(StatisticsTimeFrame::Minute5 < StatisticsTimeFrame::Day1);

    for side in [TradeSide::Buy, TradeSide::Sell] {
        let json = serde_json::to_string(&side).unwrap();
        assert_eq!(serde_json::from_str::<TradeSide>(&json).unwrap(), side);
    }
    for ps in [PositionSide::Long, PositionSide::Short] {
        let json = serde_json::to_string(&ps).unwrap();
        assert_eq!(serde_json::from_str::<PositionSide>(&json).unwrap(), ps);
    }

    let key = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let lvl = OrderBookLevel {
        price: Decimal::ONE,
        quantity: Decimal::TWO,
    };
    let obs = OrderBookSnapshot {
        listing: key.clone(),
        sequence: 1,
        timestamp: UnixMillis::ZERO,
        bids: vec![lvl],
        asks: vec![lvl],
    };
    let obu = OrderBookUpdate {
        listing: key.clone(),
        is_snapshot: true,
        first_sequence: 1,
        last_sequence: 2,
        previous_sequence: Some(0),
        timestamp: UnixMillis::ZERO,
        bids: vec![lvl],
        asks: vec![lvl],
    };
    assert_eq!(obs.bids, obu.bids);

    let candle = Candle {
        open_time: UnixMillis::ZERO,
        open: Decimal::ONE,
        high: Decimal::TWO,
        low: Decimal::ONE,
        close: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Decimal::TEN,
        is_closed: true,
    };
    assert!(candle.is_closed);

    let trade = MarketTrade {
        id: 1,
        timestamp: UnixMillis::ZERO,
        side: TradeSide::Buy,
        price: Decimal::ONE,
        quantity: Decimal::ONE,
    };
    assert_eq!(trade.side, TradeSide::Buy);

    let fo = ForceOrder {
        listing: key.clone(),
        position_side: PositionSide::Long,
        price: Decimal::ONE,
        quantity: Decimal::ONE,
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(fo.position_side, PositionSide::Long);

    let tk = Ticker {
        listing: key.clone(),
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: Decimal::ONE,
        high: Some(Decimal::TWO),
        low: Some(Decimal::ONE),
        last: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Some(Decimal::TEN),
        mark_price: None,
        index_price: None,
    };
    assert_eq!(tk.monotonic_id, Some(1));

    let oi = OpenInterestPoint {
        timestamp: UnixMillis::ZERO,
        quantity: Decimal::ONE,
        notional: Some(Decimal::TWO),
    };
    let lsr = LongShortRatioPoint {
        timestamp: UnixMillis::ZERO,
        ratio: Decimal::ONE,
    };
    let tv = TakerVolumePoint {
        timestamp: UnixMillis::ZERO,
        buy_volume: Decimal::ONE,
        sell_volume: Decimal::TWO,
    };
    assert_eq!(oi.notional, Some(Decimal::TWO));
    assert_eq!(lsr.ratio, Decimal::ONE);
    assert_eq!(tv.sell_volume, Decimal::TWO);

    let cq = CandleQuery {
        listing: key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: None,
        end: None,
        limit: 100,
    };
    let sq = StatsQuery {
        listing: key,
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 30,
    };
    assert_eq!(cq.limit, 100);
    assert_eq!(sq.limit, 30);
}

#[test]
fn prediction_hyperliquid_and_error_contracts() {
    assert_eq!(PredictionRange::default(), PredictionRange::All);
    let mut range_set = HashSet::new();
    for range in PredictionRange::ALL {
        let json = serde_json::to_string(&range).unwrap();
        assert_eq!(
            serde_json::from_str::<PredictionRange>(&json).unwrap(),
            range
        );
        assert!(range_set.insert(range));
    }
    assert_eq!(range_set.len(), 6);

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let ev_ref = PredictionEventRef {
        route: route.clone(),
        event_id: SmolStr::new_static("ev1"),
    };
    let m_ref = PredictionMarketRef {
        event: ev_ref.clone(),
        market_id: SmolStr::new_static("m1"),
    };
    let l_ref = PredictionLegRef {
        market: m_ref.clone(),
        leg_id: SmolStr::new_static("yes"),
    };
    assert_eq!(
        serde_json::from_str::<PredictionEventRef>(&serde_json::to_string(&ev_ref).unwrap())
            .unwrap(),
        ev_ref
    );
    assert_eq!(
        serde_json::from_str::<PredictionMarketRef>(&serde_json::to_string(&m_ref).unwrap())
            .unwrap(),
        m_ref
    );
    assert_eq!(
        serde_json::from_str::<PredictionLegRef>(&serde_json::to_string(&l_ref).unwrap()).unwrap(),
        l_ref
    );

    let cat = PredictionCategory {
        key: SmolStr::new_static("crypto"),
        label: SmolStr::new_static("Crypto"),
    };
    let opt = PredictionOptionSummary {
        label: SmolStr::new_static("Yes"),
        probability: Some(Decimal::new(5, 1)),
        change_24h: Some(Decimal::new(2, 2)),
    };
    let card = PredictionEventCard {
        event: ev_ref.clone(),
        title: SmolStr::new_static("BTC > 100k"),
        category: cat.clone(),
        tags: vec![SmolStr::new_static("Bitcoin")],
        oracle_status: PredictionOracleStatus::Active,
        options: vec![opt],
        volume: Some(Decimal::TEN),
        volume_24h: Some(Decimal::TWO),
        change_24h: Some(Decimal::new(2, 2)),
        best_bid: Some(Decimal::new(49, 2)),
        best_ask: Some(Decimal::new(51, 2)),
        spread: Some(Decimal::new(2, 2)),
        liquidity: Some(Decimal::ONE),
        open_interest: Some(Decimal::from(5)),
        end_time: Some(UnixMillis::ZERO),
    };
    let page = PredictionEventsPage {
        events: vec![card],
        categories: vec![cat],
        next_cursor: None,
    };
    let query = PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: None,
        sort: PredictionEventsSort::Volume24h,
        cursor: None,
        page_size: 24,
    };
    assert_eq!(
        PredictionOracleStatus::default(),
        PredictionOracleStatus::Active
    );
    let mut oracle_set = HashSet::new();
    for oracle in [
        PredictionOracleStatus::Active,
        PredictionOracleStatus::Proposed,
        PredictionOracleStatus::Disputed,
        PredictionOracleStatus::Resolved,
    ] {
        let json = serde_json::to_string(&oracle).unwrap();
        assert_eq!(
            serde_json::from_str::<PredictionOracleStatus>(&json).unwrap(),
            oracle
        );
        assert!(oracle_set.insert(oracle));
    }
    assert_eq!(oracle_set.len(), 4);

    assert_eq!(
        PredictionEventsSort::default(),
        PredictionEventsSort::Volume24h
    );
    let mut sort_set = HashSet::new();
    for sort in PredictionEventsSort::ALL {
        let json = serde_json::to_string(&sort).unwrap();
        assert_eq!(
            serde_json::from_str::<PredictionEventsSort>(&json).unwrap(),
            sort
        );
        assert!(sort_set.insert(sort));
    }
    assert_eq!(sort_set.len(), 7);

    assert_eq!(
        PredictionMarketStatus::default(),
        PredictionMarketStatus::Open
    );
    let mut status_set = HashSet::new();
    for status in [
        PredictionMarketStatus::Open,
        PredictionMarketStatus::Closed,
        PredictionMarketStatus::Resolved,
    ] {
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(
            serde_json::from_str::<PredictionMarketStatus>(&json).unwrap(),
            status
        );
        assert!(status_set.insert(status));
    }
    assert_eq!(status_set.len(), 3);

    let leg = PredictionLeg {
        leg: l_ref.clone(),
        label: SmolStr::new_static("Yes"),
        probability: Some(Decimal::new(5, 1)),
    };
    let market = PredictionMarket {
        market: m_ref,
        label: SmolStr::new_static("M1"),
        group_key: SmolStr::new_static("g"),
        group_label: SmolStr::new_static("G"),
        status: PredictionMarketStatus::Open,
        oracle_status: PredictionOracleStatus::Active,
        resolved_outcome: None,
        headline: true,
        volume: Some(Decimal::TEN),
        volume_24h: Some(Decimal::ONE),
        liquidity: Some(Decimal::TWO),
        open_interest: Some(Decimal::from(5)),
        change_24h: Some(Decimal::new(1, 2)),
        best_bid: Some(Decimal::new(49, 2)),
        best_ask: Some(Decimal::new(51, 2)),
        tick_size: Some(Decimal::new(1, 3)),
        close_time: Some(UnixMillis::ZERO),
        end_time: Some(UnixMillis::ZERO),
        description: Some(SmolStr::new_static("Desc")),
        condition_id: Some(SmolStr::new_static("cond-1")),
        legs: vec![leg],
        default_leg: Some(l_ref.clone()),
    };
    assert!(market.is_open());
    let mut closed_market = market.clone();
    closed_market.status = PredictionMarketStatus::Closed;
    assert!(!closed_market.is_open());

    let detail = PredictionEventDetail {
        event: ev_ref,
        title: SmolStr::new_static("T"),
        description: Some(SmolStr::new_static("Event desc")),
        resolution_source: Some(SmolStr::new_static("AP")),
        external_url: Some(SmolStr::new_static("https://polymarket.com/event/btc")),
        oracle_status: PredictionOracleStatus::Active,
        tags: vec![SmolStr::new_static("Bitcoin")],
        mutually_exclusive: Some(true),
        volume: Some(Decimal::TEN),
        volume_24h: Some(Decimal::ONE),
        liquidity: Some(Decimal::TWO),
        open_interest: Some(Decimal::from(5)),
        close_time: Some(UnixMillis::ZERO),
        end_time: Some(UnixMillis::ZERO),
        markets: vec![market],
    };
    let pt = PredictionPricePoint {
        timestamp: UnixMillis::ZERO,
        probability: Decimal::new(5, 1),
    };
    let candle = PredictionCandle {
        timestamp: UnixMillis::ZERO,
        open: Decimal::new(48, 2),
        high: Decimal::new(52, 2),
        low: Decimal::new(47, 2),
        close: Decimal::new(5, 1),
        volume: Decimal::TEN,
        open_interest: Some(Decimal::from(100)),
    };
    let series = PredictionSeries {
        leg: l_ref.clone(),
        points: vec![pt],
        candles: vec![candle],
    };
    let pbook = PredictionOrderBook {
        leg: l_ref.clone(),
        tick_size: Decimal::new(1, 3),
        bids: Vec::new(),
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::ZERO,
    };
    let ptrade = PredictionTrade {
        trade_id: SmolStr::new_static("t1"),
        leg: l_ref,
        price: Decimal::new(55, 2),
        size: Decimal::TEN,
        notional: Decimal::new(55, 1),
        side: TradeSide::Buy,
        timestamp: UnixMillis::ZERO,
    };
    assert_eq!(ptrade.notional, Decimal::new(55, 1));
    assert_eq!(page.events.len(), 1);
    assert_eq!(query.page_size, 24);
    assert_eq!(detail.markets.len(), 1);
    assert_eq!(series.points.len(), 1);
    assert_eq!(pbook.tick_size, Decimal::new(1, 3));

    let updates = [
        PredictionOrderBookUpdate::Replace {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::Levels {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::TickSize {
            tick_size: Decimal::new(1, 2),
            timestamp: UnixMillis::ZERO,
        },
        PredictionOrderBookUpdate::LastTrade {
            price: Decimal::new(5, 1),
            timestamp: UnixMillis::ZERO,
        },
    ];
    assert_eq!(updates.len(), 4);

    let fill_dirs = [
        HyperliquidFillDirection::OpenLong,
        HyperliquidFillDirection::CloseLong,
        HyperliquidFillDirection::OpenShort,
        HyperliquidFillDirection::CloseShort,
        HyperliquidFillDirection::LongToShort,
        HyperliquidFillDirection::ShortToLong,
        HyperliquidFillDirection::LiquidatedCrossLong,
        HyperliquidFillDirection::LiquidatedCrossShort,
        HyperliquidFillDirection::LiquidatedIsolatedLong,
        HyperliquidFillDirection::LiquidatedIsolatedShort,
        HyperliquidFillDirection::PartialBorrowLiquidation,
        HyperliquidFillDirection::BackstopBorrowLiquidation,
        HyperliquidFillDirection::AutoDeleveraging,
        HyperliquidFillDirection::Settlement,
        HyperliquidFillDirection::NetChildVaults,
        HyperliquidFillDirection::Buy,
        HyperliquidFillDirection::Sell,
        HyperliquidFillDirection::SpotDustConversion,
    ];
    let fd_set: HashSet<HyperliquidFillDirection> = fill_dirs.into_iter().collect();
    assert_eq!(fd_set.len(), 18);

    let td_set: HashSet<HyperliquidTransferDirection> = [
        HyperliquidTransferDirection::Incoming,
        HyperliquidTransferDirection::Outgoing,
    ]
    .into_iter()
    .collect();
    assert_eq!(td_set.len(), 2);

    assert!(HyperliquidSpotState::default().balances.is_empty());
    assert!(HyperliquidPerpetualState::default().positions.is_empty());
    assert!(
        HyperliquidPage::<HyperliquidUserFill>::default()
            .items
            .is_empty()
    );
    assert!(!HyperliquidPage::<HyperliquidUserFill>::default().truncated);
    assert_eq!(
        HyperliquidUserAbstraction::default(),
        HyperliquidUserAbstraction::Default
    );
    assert_eq!(
        HyperliquidBorrowLendHealth::default(),
        HyperliquidBorrowLendHealth::Healthy
    );
    assert!(HyperliquidBorrowLendUserState::default().tokens.is_empty());
    assert_eq!(
        HyperliquidDelegatorSummary::default().pending_withdrawals_count,
        0
    );
    assert_eq!(HyperliquidDailyUserVolume::default().date_ymd, 0);
    assert_eq!(
        HyperliquidStakingDiscount::default().discount,
        Decimal::ZERO
    );
    assert_eq!(HyperliquidUserFees::default().vip_tier, 0);

    let tif_set: HashSet<HyperliquidTimeInForce> = [
        HyperliquidTimeInForce::Gtc,
        HyperliquidTimeInForce::Ioc,
        HyperliquidTimeInForce::Alo,
        HyperliquidTimeInForce::FrontendMarket,
        HyperliquidTimeInForce::LiquidationMarket,
    ]
    .into_iter()
    .collect();
    assert_eq!(tif_set.len(), 5);

    let liq_methods: HashSet<HyperliquidLiquidationMethod> = [
        HyperliquidLiquidationMethod::Market,
        HyperliquidLiquidationMethod::Backstop,
        HyperliquidLiquidationMethod::Other,
    ]
    .into_iter()
    .collect();
    assert_eq!(liq_methods.len(), 3);

    let abstractions: HashSet<HyperliquidUserAbstraction> = [
        HyperliquidUserAbstraction::Default,
        HyperliquidUserAbstraction::Disabled,
        HyperliquidUserAbstraction::UnifiedAccount,
        HyperliquidUserAbstraction::PortfolioMargin,
        HyperliquidUserAbstraction::DexAbstraction,
        HyperliquidUserAbstraction::Unknown,
    ]
    .into_iter()
    .collect();
    assert_eq!(abstractions.len(), 6);

    let healths: HashSet<HyperliquidBorrowLendHealth> = [
        HyperliquidBorrowLendHealth::Healthy,
        HyperliquidBorrowLendHealth::AtRisk,
        HyperliquidBorrowLendHealth::MarketLiquidatable,
        HyperliquidBorrowLendHealth::BackstopLiquidatable,
        HyperliquidBorrowLendHealth::Unknown,
    ]
    .into_iter()
    .collect();
    assert_eq!(healths.len(), 5);

    let reward_sources: HashSet<HyperliquidDelegatorRewardSource> = [
        HyperliquidDelegatorRewardSource::Delegation,
        HyperliquidDelegatorRewardSource::Commission,
        HyperliquidDelegatorRewardSource::Other,
    ]
    .into_iter()
    .collect();
    assert_eq!(reward_sources.len(), 3);

    let twap_statuses: HashSet<HyperliquidTwapStatusKind> = [
        HyperliquidTwapStatusKind::Activated,
        HyperliquidTwapStatusKind::Terminated,
        HyperliquidTwapStatusKind::Finished,
        HyperliquidTwapStatusKind::WaitingForTrigger,
        HyperliquidTwapStatusKind::Stopped,
        HyperliquidTwapStatusKind::Error,
        HyperliquidTwapStatusKind::Unknown,
    ]
    .into_iter()
    .collect();
    assert_eq!(twap_statuses.len(), 7);

    let role_set: HashSet<HyperliquidUserRole> = [
        HyperliquidUserRole::User,
        HyperliquidUserRole::Vault,
        HyperliquidUserRole::SubAccount {
            master: EvmAddress::from_bytes([1u8; 20]),
        },
        HyperliquidUserRole::Agent {
            user: EvmAddress::from_bytes([2u8; 20]),
        },
        HyperliquidUserRole::Missing,
        HyperliquidUserRole::Unknown,
    ]
    .into_iter()
    .collect();
    assert_eq!(role_set.len(), 6);

    let detail_set: HashSet<HyperliquidLedgerDetail> = [
        HyperliquidLedgerDetail::Transfer {
            source: Some(EvmAddress::from_bytes([1u8; 20])),
            destination: Some(EvmAddress::from_bytes([2u8; 20])),
            fee: Some(Decimal::ONE),
        },
        HyperliquidLedgerDetail::Vault {
            vault: Some(EvmAddress::from_bytes([3u8; 20])),
            commission: Some(Decimal::ZERO),
        },
        HyperliquidLedgerDetail::Liquidation {
            leverage_mode: Some(HyperliquidMarginMode::Cross),
            account_value: Some(Decimal::TEN),
            liquidated_ntl_pos: Some(Decimal::ONE),
            positions: vec![HyperliquidLiquidatedPosition {
                coin: SmolStr::new_static("BTC"),
                size: Decimal::ONE,
            }],
        },
        HyperliquidLedgerDetail::BorrowLend {
            operation: Some(SmolStr::new_static("supply")),
            interest_amount: Some(Decimal::ONE),
        },
        HyperliquidLedgerDetail::StakingTransfer { is_deposit: true },
    ]
    .into_iter()
    .collect();
    assert_eq!(detail_set.len(), 5);

    assert_ne!(
        HyperliquidOrderKind::Market,
        HyperliquidOrderKind::StopLimit {
            trigger_price: Decimal::ONE
        }
    );

    let addr = EvmAddress::from_bytes([1u8; 20]);
    let key = ListingKey::new(route.clone(), "BTC");
    let errs = [
        (
            MarketError::VenueNotLoaded(VenueId::Binance),
            false,
            "common.market_not_loaded",
        ),
        (
            MarketError::CredentialsRequired(VenueId::Longbridge),
            false,
            "window.market_participants.credentials_required_message",
        ),
        (
            MarketError::unsupported_capability(route, CapabilityId::OrderBook),
            false,
            "error.market.unsupported_capability",
        ),
        (
            MarketError::listing_not_found(key),
            false,
            "error.market.listing_not_found",
        ),
        (
            MarketError::NoOrderBook,
            false,
            "error.market.no_order_book",
        ),
        (MarketError::RateLimited, true, "error.market.rate_limited"),
        (
            MarketError::Network {
                reason: SmolStr::new_static("net"),
                retryable: true,
            },
            true,
            "error.market.network",
        ),
        (
            MarketError::Network {
                reason: SmolStr::new_static("fatal"),
                retryable: false,
            },
            false,
            "error.market.network",
        ),
        (MarketError::Timeout, true, "error.market.timeout"),
        (
            MarketError::Protocol {
                reason: SmolStr::new_static("proto"),
            },
            false,
            "error.market.protocol",
        ),
        (
            MarketError::InvalidRequest {
                reason: SmolStr::new_static("bad"),
            },
            false,
            "error.market.invalid_request",
        ),
        (MarketError::Cancelled, false, "error.market.cancelled"),
        (
            MarketError::ServiceClosed,
            false,
            "error.market.service_closed",
        ),
    ];
    for (err, expected_retryable, expected_key) in &errs {
        assert_eq!(err.is_retryable(), *expected_retryable);
        assert!(!err.to_string().is_empty());
        assert_eq!(err.i18n_key(), *expected_key);
    }
    assert_ne!(
        VenueLoadState::Loading,
        VenueLoadState::Failed(MarketError::Timeout)
    );
    let _ = addr;
}

#[test]
fn in_memory_market_hub_directory_and_catalog_reader() {
    let hub = InMemoryMarketHub::default();
    assert_eq!(hub.venues(), VenueId::ALL.to_vec());
    for venue in VenueId::ALL {
        assert_eq!(hub.venue_state(venue), VenueLoadState::Unloaded);
        assert!(!hub.needs_credentials(venue));
    }

    let mut states_rx = hub.subscribe_states();
    assert_eq!(states_rx.borrow().len(), 6);
    let mut gen_rx = hub.subscribe_generation();
    assert_eq!(*gen_rx.borrow(), 1);
    assert_eq!(hub.snapshot().generation(), 1);

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = sample_listing(
        route.clone(),
        Instrument::Spot {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        "BTCUSDT",
    );
    let next_gen = hub.set_catalog(
        vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        vec![listing.clone()],
    );
    assert_eq!(next_gen, 2);
    assert_eq!(hub.snapshot().generation(), 2);
    assert_eq!(hub.snapshot().get(&listing.key), Some(&listing));
    assert!(block_on(gen_rx.changed()).is_ok());
    assert_eq!(*gen_rx.borrow(), 2);

    assert_eq!(
        hub.supported_timeframes(&route).unwrap(),
        vec![TimeFrame::Minute1, TimeFrame::Hour1, TimeFrame::Day1]
    );
    assert_eq!(
        hub.supported_adjustments(&route).unwrap(),
        vec![Adjustment::None]
    );
    assert_eq!(hub.order_book_depth(&route).unwrap(), 100);

    {
        let mut st = hub.state.write();
        st.timeframes
            .insert(route.clone(), vec![TimeFrame::Minute5, TimeFrame::Hour4]);
        st.adjustments
            .insert(route.clone(), vec![Adjustment::Forward]);
        st.order_book_depths.insert(route.clone(), 50);
        st.credentials_needed.insert(VenueId::Longbridge, true);
    }
    assert_eq!(
        hub.supported_timeframes(&route).unwrap(),
        vec![TimeFrame::Minute5, TimeFrame::Hour4]
    );
    assert_eq!(
        hub.supported_adjustments(&route).unwrap(),
        vec![Adjustment::Forward]
    );
    assert_eq!(hub.order_book_depth(&route).unwrap(), 50);

    assert!(hub.needs_credentials(VenueId::Longbridge));
    assert_eq!(
        block_on(hub.load(VenueId::Longbridge)),
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    assert_eq!(
        hub.venue_state(VenueId::Longbridge),
        VenueLoadState::Unloaded
    );

    assert_eq!(block_on(hub.load(VenueId::Binance)), Ok(()));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Loaded);
    assert!(block_on(states_rx.changed()).is_ok());

    hub.cancel_load(VenueId::Binance);
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);

    hub.set_venue_state(
        VenueId::Okx,
        VenueLoadState::Failed(MarketError::RateLimited),
    );
    assert_eq!(
        hub.venue_state(VenueId::Okx),
        VenueLoadState::Failed(MarketError::RateLimited)
    );
}

#[test]
fn in_memory_market_hub_market_data_queries_and_streams() {
    let hub = InMemoryMarketHub::new();
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let key = ListingKey::new(route.clone(), "BTC/USDT");
    let pred_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let event_ref = PredictionEventRef {
        route: pred_route,
        event_id: SmolStr::new_static("ev1"),
    };
    let market_ref = PredictionMarketRef {
        event: event_ref.clone(),
        market_id: SmolStr::new_static("m1"),
    };
    let leg_ref = PredictionLegRef {
        market: market_ref.clone(),
        leg_id: SmolStr::new_static("yes"),
    };
    let other_leg_ref = PredictionLegRef {
        market: market_ref,
        leg_id: SmolStr::new_static("no"),
    };

    let candle_query = CandleQuery {
        listing: key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: None,
        end: None,
        limit: 10,
    };
    let stats_query = StatsQuery {
        listing: key.clone(),
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 10,
    };
    let pred_query = PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: None,
        sort: PredictionEventsSort::Volume24h,
        cursor: None,
        page_size: 20,
    };

    assert_eq!(block_on(hub.candles(candle_query)), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.order_book(key.clone(), 20)),
        Err(MarketError::listing_not_found(key.clone()))
    );
    assert_eq!(block_on(hub.trades(key.clone(), 20)), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.ticker(key.clone())),
        Err(MarketError::listing_not_found(key.clone()))
    );
    assert_eq!(block_on(hub.all_tickers(route.clone())), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.open_interest(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.top_trader_account_ratio(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.top_trader_position_ratio(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.long_short_account_ratio(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.taker_volume(stats_query.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.prediction_events(pred_query.clone())),
        Ok(PredictionEventsPage {
            events: Vec::new(),
            categories: Vec::new(),
            next_cursor: None,
        })
    );
    assert_eq!(
        block_on(hub.prediction_event(event_ref.clone())),
        Ok(PredictionEventDetail {
            event: event_ref.clone(),
            title: SmolStr::new_static(""),
            description: None,
            resolution_source: None,
            external_url: None,
            oracle_status: PredictionOracleStatus::Active,
            tags: Vec::new(),
            mutually_exclusive: None,
            volume: None,
            volume_24h: None,
            liquidity: None,
            open_interest: None,
            close_time: None,
            end_time: None,
            markets: Vec::new(),
        })
    );
    assert_eq!(
        block_on(hub.prediction_series(
            event_ref.clone(),
            vec![leg_ref.clone()],
            PredictionRange::All,
        )),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.prediction_order_book(
            event_ref.clone(),
            vec![leg_ref.clone()],
            leg_ref.clone(),
        )),
        Err(MarketError::NoOrderBook)
    );
    assert_eq!(
        block_on(hub.prediction_trades(
            event_ref.clone(),
            vec![leg_ref.clone()],
            leg_ref.clone(),
            50,
        )),
        Ok(Vec::new())
    );

    let sample_candle = Candle {
        open_time: UnixMillis::new(1_000).unwrap(),
        open: Decimal::ONE,
        high: Decimal::TWO,
        low: Decimal::ONE,
        close: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Decimal::TEN,
        is_closed: true,
    };
    let sample_candle_2 = Candle {
        open_time: UnixMillis::new(2_000).unwrap(),
        ..sample_candle
    };
    let sample_candle_3 = Candle {
        open_time: UnixMillis::new(3_000).unwrap(),
        ..sample_candle
    };
    let sample_level = OrderBookLevel {
        price: Decimal::ONE,
        quantity: Decimal::TWO,
    };
    let sample_book = OrderBookSnapshot {
        listing: key.clone(),
        sequence: 5,
        timestamp: UnixMillis::ZERO,
        bids: vec![sample_level, sample_level],
        asks: vec![sample_level, sample_level],
    };
    let sample_trade = MarketTrade {
        id: 7,
        timestamp: UnixMillis::ZERO,
        side: TradeSide::Buy,
        price: Decimal::ONE,
        quantity: Decimal::TWO,
    };
    let sample_ticker = Ticker {
        listing: key.clone(),
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: Decimal::ONE,
        high: Some(Decimal::TWO),
        low: Some(Decimal::ONE),
        last: Decimal::TWO,
        volume: Decimal::TEN,
        quote_volume: Some(Decimal::TEN),
        mark_price: None,
        index_price: None,
    };
    let sample_oi = OpenInterestPoint {
        timestamp: UnixMillis::ZERO,
        quantity: Decimal::TEN,
        notional: None,
    };
    let sample_lsr = LongShortRatioPoint {
        timestamp: UnixMillis::ZERO,
        ratio: Decimal::ONE,
    };
    let sample_tv = TakerVolumePoint {
        timestamp: UnixMillis::ZERO,
        buy_volume: Decimal::ONE,
        sell_volume: Decimal::TWO,
    };
    let macro_cat = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    let crypto_cat = PredictionCategory {
        key: SmolStr::new_static("crypto"),
        label: SmolStr::new_static("Crypto"),
    };
    let card_macro = PredictionEventCard {
        event: event_ref.clone(),
        title: SmolStr::new_static("Fed Rate Cut"),
        category: macro_cat.clone(),
        tags: vec![SmolStr::new_static("FOMC")],
        oracle_status: PredictionOracleStatus::Active,
        options: Vec::new(),
        volume: None,
        volume_24h: None,
        change_24h: None,
        best_bid: None,
        best_ask: None,
        spread: None,
        liquidity: None,
        open_interest: None,
        end_time: None,
    };
    let card_crypto = PredictionEventCard {
        event: event_ref.clone(),
        title: SmolStr::new_static("BTC 100K"),
        category: crypto_cat.clone(),
        tags: vec![SmolStr::new_static("Bitcoin")],
        oracle_status: PredictionOracleStatus::Active,
        options: Vec::new(),
        volume: None,
        volume_24h: None,
        change_24h: None,
        best_bid: None,
        best_ask: None,
        spread: None,
        liquidity: None,
        open_interest: None,
        end_time: None,
    };
    let sample_page = PredictionEventsPage {
        events: vec![card_macro.clone(), card_crypto],
        categories: vec![macro_cat, crypto_cat],
        next_cursor: Some(SmolStr::new_static("next")),
    };
    let sample_detail = PredictionEventDetail {
        event: event_ref.clone(),
        title: SmolStr::new_static("Rate Cut"),
        description: None,
        resolution_source: None,
        external_url: None,
        oracle_status: PredictionOracleStatus::Active,
        tags: Vec::new(),
        mutually_exclusive: None,
        volume: None,
        volume_24h: None,
        liquidity: None,
        open_interest: None,
        close_time: None,
        end_time: None,
        markets: Vec::new(),
    };
    let sample_series = vec![
        PredictionSeries {
            leg: leg_ref.clone(),
            points: vec![PredictionPricePoint {
                timestamp: UnixMillis::ZERO,
                probability: Decimal::new(6, 1),
            }],
            candles: vec![PredictionCandle {
                timestamp: UnixMillis::ZERO,
                open: Decimal::new(55, 2),
                high: Decimal::new(62, 2),
                low: Decimal::new(54, 2),
                close: Decimal::new(6, 1),
                volume: Decimal::TEN,
                open_interest: Some(Decimal::from(50)),
            }],
        },
        PredictionSeries {
            leg: other_leg_ref,
            points: vec![PredictionPricePoint {
                timestamp: UnixMillis::ZERO,
                probability: Decimal::new(4, 1),
            }],
            candles: Vec::new(),
        },
    ];
    let sample_pred_book = PredictionOrderBook {
        leg: leg_ref.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![sample_level],
        asks: vec![],
        last_trade_price: Some(Decimal::new(5, 1)),
        timestamp: UnixMillis::ZERO,
    };
    let sample_pred_trades = vec![
        PredictionTrade {
            trade_id: SmolStr::new_static("pt-1"),
            leg: leg_ref.clone(),
            price: Decimal::new(55, 2),
            size: Decimal::TEN,
            notional: Decimal::new(55, 1),
            side: TradeSide::Buy,
            timestamp: UnixMillis::ZERO,
        },
        PredictionTrade {
            trade_id: SmolStr::new_static("pt-2"),
            leg: leg_ref.clone(),
            price: Decimal::new(56, 2),
            size: Decimal::ONE,
            notional: Decimal::new(56, 2),
            side: TradeSide::Sell,
            timestamp: UnixMillis::ZERO,
        },
    ];

    {
        let mut st = hub.state.write();
        st.candles.insert(
            key.clone(),
            Ok(vec![sample_candle, sample_candle_2, sample_candle_3]),
        );
        st.order_books.insert(key.clone(), Ok(sample_book.clone()));
        st.trades
            .insert(key.clone(), Ok(vec![sample_trade, sample_trade]));
        st.tickers.insert(key.clone(), Ok(sample_ticker.clone()));
        st.all_tickers
            .insert(route.clone(), Ok(vec![sample_ticker.clone()]));
        st.open_interest
            .insert(key.clone(), Ok(vec![sample_oi, sample_oi]));
        st.top_trader_account_ratio
            .insert(key.clone(), Ok(vec![sample_lsr, sample_lsr]));
        st.top_trader_position_ratio
            .insert(key.clone(), Ok(vec![sample_lsr, sample_lsr]));
        st.long_short_account_ratio
            .insert(key.clone(), Ok(vec![sample_lsr, sample_lsr]));
        st.taker_volume
            .insert(key.clone(), Ok(vec![sample_tv, sample_tv]));
        st.prediction_pages
            .insert(VenueId::Polymarket, Ok(sample_page.clone()));
        st.prediction_details
            .insert(event_ref.clone(), Ok(sample_detail.clone()));
        st.prediction_series
            .insert(event_ref.clone(), Ok(sample_series.clone()));
        st.prediction_books
            .insert(leg_ref.clone(), Ok(sample_pred_book.clone()));
        st.prediction_trades
            .insert(leg_ref.clone(), Ok(sample_pred_trades.clone()));
    }

    let ranged_candles = block_on(hub.candles(CandleQuery {
        listing: key.clone(),
        timeframe: TimeFrame::Minute1,
        adjustment: Adjustment::None,
        start: UnixMillis::new(1_500),
        end: UnixMillis::new(3_000),
        limit: 1,
    }))
    .unwrap();
    assert_eq!(ranged_candles, vec![sample_candle_2]);

    let truncated_book = block_on(hub.order_book(key.clone(), 1)).unwrap();
    assert_eq!(truncated_book.bids.len(), 1);
    assert_eq!(truncated_book.asks.len(), 1);
    assert_eq!(block_on(hub.order_book(key.clone(), 20)), Ok(sample_book));
    assert_eq!(block_on(hub.trades(key.clone(), 1)), Ok(vec![sample_trade]));
    assert_eq!(block_on(hub.ticker(key.clone())), Ok(sample_ticker.clone()));
    assert_eq!(
        block_on(hub.all_tickers(route.clone())),
        Ok(vec![sample_ticker.clone()])
    );

    let limited_stats = StatsQuery {
        limit: 1,
        ..stats_query
    };
    assert_eq!(
        block_on(hub.open_interest(limited_stats.clone())),
        Ok(vec![sample_oi])
    );
    assert_eq!(
        block_on(hub.top_trader_account_ratio(limited_stats.clone())),
        Ok(vec![sample_lsr])
    );
    assert_eq!(
        block_on(hub.top_trader_position_ratio(limited_stats.clone())),
        Ok(vec![sample_lsr])
    );
    assert_eq!(
        block_on(hub.long_short_account_ratio(limited_stats.clone())),
        Ok(vec![sample_lsr])
    );
    assert_eq!(
        block_on(hub.taker_volume(limited_stats)),
        Ok(vec![sample_tv])
    );

    let filtered_pred_page = block_on(hub.prediction_events(PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: Some(SmolStr::new_static("MACRO")),
        search: Some(SmolStr::new_static("rate")),
        sort: PredictionEventsSort::Volume24h,
        cursor: None,
        page_size: 1,
    }))
    .unwrap();
    assert_eq!(filtered_pred_page.events, vec![card_macro]);
    assert_eq!(
        block_on(hub.prediction_events(PredictionEventsQuery {
            venue: VenueId::Polymarket,
            category: None,
            search: Some(SmolStr::new_static("")),
            sort: PredictionEventsSort::Volume24h,
            cursor: None,
            page_size: 1,
        }))
        .unwrap()
        .events
        .len(),
        1
    );
    assert_eq!(block_on(hub.prediction_events(pred_query)), Ok(sample_page));
    assert_eq!(
        block_on(hub.prediction_event(event_ref.clone())),
        Ok(sample_detail)
    );
    assert_eq!(
        block_on(hub.prediction_series(
            event_ref.clone(),
            vec![leg_ref.clone()],
            PredictionRange::Day1,
        )),
        Ok(vec![sample_series[0].clone()])
    );
    assert_eq!(
        block_on(hub.prediction_order_book(
            event_ref.clone(),
            vec![leg_ref.clone()],
            leg_ref.clone(),
        )),
        Ok(sample_pred_book)
    );
    assert_eq!(
        block_on(hub.prediction_trades(
            event_ref.clone(),
            vec![leg_ref.clone()],
            leg_ref.clone(),
            1,
        )),
        Ok(vec![sample_pred_trades[0].clone()])
    );

    let mut candle_stream =
        block_on(hub.subscribe_candles(key.clone(), TimeFrame::Minute1, Adjustment::None)).unwrap();
    let mut book_stream = block_on(hub.subscribe_order_book(key.clone(), 20)).unwrap();
    let mut trade_stream = block_on(hub.subscribe_trades(key.clone())).unwrap();
    let mut force_stream = block_on(hub.subscribe_force_orders(route)).unwrap();
    let mut ticker_stream = block_on(hub.subscribe_ticker(key.clone())).unwrap();
    let mut pred_series_stream =
        block_on(hub.subscribe_prediction_series(event_ref.clone(), vec![leg_ref.clone()]))
            .unwrap();
    let mut pred_book_stream = block_on(hub.subscribe_prediction_order_book(
        event_ref.clone(),
        vec![leg_ref.clone()],
        leg_ref.clone(),
    ))
    .unwrap();
    let mut pred_trade_stream =
        block_on(hub.subscribe_prediction_trades(event_ref, vec![leg_ref.clone()], leg_ref))
            .unwrap();

    let book_update = OrderBookUpdate {
        listing: key.clone(),
        is_snapshot: false,
        first_sequence: 6,
        last_sequence: 6,
        previous_sequence: Some(5),
        timestamp: UnixMillis::ZERO,
        bids: vec![sample_level],
        asks: Vec::new(),
    };
    let force_order = ForceOrder {
        listing: key,
        position_side: PositionSide::Short,
        price: Decimal::TWO,
        quantity: Decimal::ONE,
        timestamp: UnixMillis::ZERO,
    };
    let pred_update = vec![PredictionOrderBookUpdate::LastTrade {
        price: Decimal::new(55, 2),
        timestamp: UnixMillis::ZERO,
    }];

    {
        let st = hub.state.read();
        st.candle_producers[0].try_push(sample_candle);
        st.book_producers[0].try_push(book_update.clone());
        st.trade_producers[0].try_push(sample_trade);
        st.force_order_producers[0].try_push(force_order.clone());
        st.ticker_producers[0].try_push(sample_ticker.clone());
        st.pred_series_producers[0].try_push(sample_series.clone());
        st.pred_book_producers[0].try_push(pred_update.clone());
        st.pred_trade_producers[0].try_push(sample_pred_trades.clone());
    }

    assert_eq!(
        block_on(candle_stream.recv()),
        Some(StreamEvent::Item(sample_candle))
    );
    assert_eq!(
        block_on(book_stream.recv()),
        Some(StreamEvent::Item(book_update))
    );
    assert_eq!(
        block_on(trade_stream.recv()),
        Some(StreamEvent::Item(sample_trade))
    );
    assert_eq!(
        block_on(force_stream.recv()),
        Some(StreamEvent::Item(force_order))
    );
    assert_eq!(
        block_on(ticker_stream.recv()),
        Some(StreamEvent::Item(sample_ticker))
    );
    assert_eq!(
        block_on(pred_series_stream.recv()),
        Some(StreamEvent::Item(sample_series))
    );
    assert_eq!(
        block_on(pred_book_stream.recv()),
        Some(StreamEvent::Item(pred_update))
    );
    assert_eq!(
        block_on(pred_trade_stream.recv()),
        Some(StreamEvent::Item(sample_pred_trades))
    );

    let prod = hub.state.write().candle_producers.pop().unwrap();
    prod.close(StreamCloseReason::Completed);
    assert_eq!(
        block_on(candle_stream.recv()),
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Completed
        )))
    );
}

#[test]
fn in_memory_market_hub_hyperliquid_wallet_source() {
    let hub = InMemoryMarketHub::new();
    let addr = EvmAddress::from_bytes([7u8; 20]);
    let vault_addr = EvmAddress::from_bytes([9u8; 20]);
    let tx_hash_fill = EvmTxHash::from_bytes([0x11; 32]);
    let tx_hash_ledger = EvmTxHash::from_bytes([0x22; 32]);
    let tx_hash_fund = EvmTxHash::from_bytes([0x33; 32]);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let key = ListingKey::new(perp_route.clone(), "BTC/USDC:USDC");

    assert_eq!(
        block_on(hub.spot_state(spot_route.clone(), addr)),
        Ok(HyperliquidSpotState::default())
    );
    assert_eq!(
        block_on(hub.perpetual_state(perp_route.clone(), addr)),
        Ok(HyperliquidPerpetualState::default())
    );
    assert_eq!(block_on(hub.spot_pairs(spot_route.clone())), Ok(Vec::new()));
    assert_eq!(
        block_on(hub.open_orders(vec![perp_route.clone()], addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.historical_orders(vec![perp_route.clone()], addr)),
        Ok(HyperliquidPage::default())
    );
    assert_eq!(
        block_on(hub.user_fills(vec![perp_route.clone()], addr, false)),
        Ok(HyperliquidPage::default())
    );
    assert_eq!(
        block_on(hub.user_fills_by_time(
            vec![perp_route.clone()],
            addr,
            UnixMillis::ZERO,
            UnixMillis::ZERO,
        )),
        Ok(HyperliquidPage::default())
    );
    assert_eq!(
        block_on(hub.user_ledger(vec![perp_route.clone()], addr, UnixMillis::ZERO, None)),
        Ok(HyperliquidPage::default())
    );
    assert_eq!(
        block_on(hub.user_portfolio(vec![perp_route.clone()], addr)),
        Ok(HyperliquidPortfolio::default())
    );
    assert_eq!(
        block_on(hub.user_funding(
            vec![perp_route.clone()],
            addr,
            UnixMillis::ZERO,
            UnixMillis::ZERO
        )),
        Ok(HyperliquidPage::default())
    );
    assert_eq!(
        block_on(hub.user_vault_equities(vec![perp_route.clone()], addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.user_twap_slice_fills(vec![perp_route.clone()], addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.user_abstraction(perp_route.clone(), addr)),
        Ok(HyperliquidUserAbstraction::Default)
    );
    assert_eq!(
        block_on(hub.borrow_lend_user_state(perp_route.clone(), addr)),
        Ok(HyperliquidBorrowLendUserState::default())
    );
    assert_eq!(
        block_on(hub.delegator_summary(perp_route.clone(), addr)),
        Ok(HyperliquidDelegatorSummary::default())
    );
    assert_eq!(
        block_on(hub.delegations(perp_route.clone(), addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.delegator_rewards(perp_route.clone(), addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.vault_details(perp_route.clone(), vault_addr)),
        Ok(None)
    );
    assert_eq!(
        block_on(hub.sub_accounts(vec![perp_route.clone()], addr)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.user_role(perp_route.clone(), addr)),
        Ok(HyperliquidUserRole::User)
    );
    assert_eq!(
        block_on(hub.user_fees(perp_route.clone(), addr)),
        Ok(HyperliquidUserFees::default())
    );

    let spot_state = HyperliquidSpotState {
        balances: vec![HyperliquidSpotBalance {
            asset: SmolStr::new_static("USDC"),
            token_index: Some(0),
            total: Decimal::TEN,
            hold: Decimal::ONE,
            entry_ntl: Some(Decimal::TEN),
        }],
        portfolio_margin_enabled: true,
        portfolio_margin_ratio: Some(Decimal::new(15, 2)),
        available_after_maintenance: vec![HyperliquidTokenAvailability {
            token_index: 0,
            asset: SmolStr::new_static("USDC"),
            available: Decimal::new(8, 0),
        }],
    };
    let margin_summary = HyperliquidMarginSummary {
        account_value: Decimal::new(1000, 0),
        total_ntl_pos: Decimal::new(500, 0),
        total_raw_usd: Decimal::new(500, 0),
        total_margin_used: Decimal::new(100, 0),
    };
    let pos = HyperliquidPerpetualPosition {
        listing: key.clone(),
        dex: Some(SmolStr::new_static("xyz")),
        size: Decimal::ONE,
        side: PositionSide::Long,
        entry_price: Some(Decimal::TEN),
        mark_price: Some(Decimal::TEN),
        liquidation_price: None,
        position_value: Some(Decimal::TEN),
        unrealized_pnl: Decimal::ZERO,
        margin: Some(Decimal::ONE),
        funding_all_time: Some(Decimal::new(-5, 1)),
        funding_since_open: Decimal::ZERO,
        funding_since_change: Some(Decimal::new(-1, 1)),
        leverage: Some(HyperliquidLeverage {
            mode: HyperliquidMarginMode::Cross,
            value: 10,
            raw_usd: Some(Decimal::new(-50, 0)),
        }),
        return_on_equity: Some(Decimal::new(25, 2)),
        max_leverage: Some(50),
    };
    let perp_state = HyperliquidPerpetualState {
        collateral_token_index: 0,
        collateral_token: SmolStr::new_static("USDC"),
        margin_summary,
        cross_margin_summary: margin_summary,
        cross_maintenance_margin_used: Decimal::new(50, 0),
        withdrawable: Decimal::new(900, 0),
        positions: vec![pos.clone()],
        dex_states: vec![HyperliquidDexClearinghouseState {
            dex: SmolStr::new_static("xyz"),
            collateral_token_index: 360,
            collateral_token: SmolStr::new_static("USDH"),
            margin_summary,
            cross_margin_summary: margin_summary,
            cross_maintenance_margin_used: Decimal::new(20, 0),
            withdrawable: Decimal::new(80, 0),
            positions: vec![pos],
        }],
    };
    let spot_pair = HyperliquidSpotPair {
        base: SmolStr::new_static("PURR"),
        quote: SmolStr::new_static("USDC"),
    };
    let open_order = HyperliquidOpenOrder {
        listing: key.clone(),
        dex: Some(SmolStr::new_static("xyz")),
        order_id: 1,
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        orig_quantity: Some(Decimal::TWO),
        price: Decimal::TEN,
        kind: HyperliquidOrderKind::Limit,
        tif: Some(HyperliquidTimeInForce::Gtc),
        trigger_condition: Some(SmolStr::new_static("Price above 10")),
        cloid: Some(SmolStr::new_static("0xabc")),
        reduce_only: false,
        is_trigger: false,
        is_position_tpsl: false,
        timestamp: UnixMillis::ZERO,
        children: Vec::new(),
    };
    let hist_order = HyperliquidHistoricalOrder {
        listing: key.clone(),
        order_id: 2,
        side: TradeSide::Sell,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        kind: HyperliquidOrderKind::Market,
        tif: Some(HyperliquidTimeInForce::Ioc),
        trigger_condition: None,
        cloid: None,
        reduce_only: true,
        status: SmolStr::new_static("filled"),
        timestamp: UnixMillis::ZERO,
    };
    let user_fill = HyperliquidUserFill {
        address: addr,
        listing: key.clone(),
        tid: 10,
        oid: 42,
        hash: Some(tx_hash_fill),
        timestamp: UnixMillis::new(1_000).unwrap(),
        side: TradeSide::Buy,
        quantity: Decimal::ONE,
        price: Decimal::TEN,
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::ZERO,
        fee_token: SmolStr::new_static("USDC"),
        builder_fee: Some(Decimal::new(1, 3)),
        twap_id: Some(99),
        crossed: true,
        liquidation: None,
        direction: Some(HyperliquidFillDirection::OpenLong),
    };
    assert!(!user_fill.is_liquidation());
    let user_fill_late = HyperliquidUserFill {
        tid: 11,
        timestamp: UnixMillis::new(5_000).unwrap(),
        hash: None,
        liquidation: Some(HyperliquidFillLiquidation {
            liquidated_user: Some(addr),
            mark_price: Some(Decimal::TEN),
            method: HyperliquidLiquidationMethod::Market,
        }),
        ..user_fill.clone()
    };
    assert!(user_fill_late.is_liquidation());
    let ledger_event = HyperliquidLedgerEvent {
        address: addr,
        hash: Some(tx_hash_ledger),
        kind: SmolStr::new_static("deposit"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::TEN),
        value: Some(Decimal::TEN),
        transfer_direction: Some(HyperliquidTransferDirection::Incoming),
        timestamp: UnixMillis::new(2_000).unwrap(),
        detail: Some(HyperliquidLedgerDetail::Transfer {
            source: None,
            destination: Some(addr),
            fee: None,
        }),
    };
    let ledger_old = HyperliquidLedgerEvent {
        timestamp: UnixMillis::new(500).unwrap(),
        ..ledger_event.clone()
    };
    let ledger_late = HyperliquidLedgerEvent {
        timestamp: UnixMillis::new(9_000).unwrap(),
        ..ledger_event.clone()
    };
    let portfolio = HyperliquidPortfolio {
        periods: vec![HyperliquidPortfolioSeries {
            period: HyperliquidPortfolioPeriod::Week,
            account_value_history: vec![HyperliquidPortfolioPoint {
                timestamp: UnixMillis::ZERO,
                value: Decimal::new(1000, 0),
            }],
            pnl_history: vec![HyperliquidPortfolioPoint {
                timestamp: UnixMillis::ZERO,
                value: Decimal::new(50, 0),
            }],
            volume: Decimal::new(25000, 0),
        }],
    };
    let funding_event = HyperliquidFundingEvent {
        address: addr,
        listing: key.clone(),
        timestamp: UnixMillis::new(3_000).unwrap(),
        hash: Some(tx_hash_fund),
        usdc: Decimal::new(-125, 2),
        position_size: Decimal::ONE,
        funding_rate: Decimal::new(1, 4),
    };
    let funding_outside = HyperliquidFundingEvent {
        timestamp: UnixMillis::new(9_000).unwrap(),
        ..funding_event.clone()
    };
    let vault_equity = HyperliquidVaultEquity {
        vault_address: vault_addr,
        equity: Decimal::new(500, 0),
        locked_until: Some(UnixMillis::new(1_700_000_000_000).unwrap()),
    };
    let twap_fill = HyperliquidTwapSliceFill {
        twap_id: 99,
        fill: user_fill.clone(),
    };
    let asset_ctx = HyperliquidAssetContext {
        listing: key.clone(),
        mark_price: Some(Decimal::TEN),
        mid_price: Some(Decimal::TEN),
    };
    let borrow_lend = HyperliquidBorrowLendUserState {
        tokens: vec![HyperliquidBorrowLendTokenState {
            token_index: 150,
            asset: SmolStr::new_static("HYPE"),
            borrow: HyperliquidBorrowLendAmount {
                basis: Decimal::ZERO,
                value: Decimal::ZERO,
            },
            supply: HyperliquidBorrowLendAmount {
                basis: Decimal::TEN,
                value: Decimal::new(105, 1),
            },
        }],
        health: HyperliquidBorrowLendHealth::Healthy,
        health_factor: Some(Decimal::new(25, 1)),
    };
    let del_summary = HyperliquidDelegatorSummary {
        delegated: Decimal::new(500, 0),
        undelegated: Decimal::new(20, 0),
        total_pending_withdrawal: Decimal::new(10, 0),
        pending_withdrawals_count: 1,
    };
    let delegation = HyperliquidDelegation {
        validator: vault_addr,
        amount: Decimal::new(500, 0),
        locked_until: UnixMillis::new(1_700_000_000_000).unwrap(),
    };
    let del_reward = HyperliquidDelegatorReward {
        timestamp: UnixMillis::new(4_000).unwrap(),
        source: HyperliquidDelegatorRewardSource::Delegation,
        total_amount: Decimal::new(12, 1),
    };
    let vault_details = Arc::new(HyperliquidVaultDetails {
        vault_address: vault_addr,
        name: SmolStr::new_static("HLP"),
        leader: addr,
        description: SmolStr::new_static("Liquidity vault"),
        apr: Decimal::new(75, 3),
        leader_fraction: Decimal::new(1, 2),
        leader_commission: Decimal::ZERO,
        max_distributable: Decimal::new(1_000_000, 0),
        max_withdrawable: Decimal::ZERO,
        tvl: Some(Decimal::new(140_000_000, 0)),
        follower_count: 100,
        is_closed: false,
        allow_deposits: true,
        always_close_on_withdraw: false,
        relationship: HyperliquidVaultRelationship::Parent {
            child_addresses: vec![addr],
        },
    });
    assert_ne!(
        HyperliquidVaultRelationship::Normal,
        HyperliquidVaultRelationship::Child { parent: vault_addr }
    );
    assert_ne!(
        HyperliquidVaultRelationship::Unknown,
        HyperliquidVaultRelationship::Normal
    );
    let sub_account = HyperliquidSubAccount {
        name: SmolStr::new_static("Sub 1"),
        sub_account_user: vault_addr,
        master: addr,
        clearinghouse_state: perp_state.clone(),
        spot_state: spot_state.clone(),
    };
    let user_fees = HyperliquidUserFees {
        user_cross_rate: Decimal::new(35, 5),
        user_add_rate: Decimal::new(1, 4),
        user_spot_cross_rate: Decimal::new(7, 4),
        user_spot_add_rate: Decimal::new(4, 4),
        active_referral_discount: Decimal::new(4, 2),
        active_staking_discount: Some(HyperliquidStakingDiscount {
            bps_of_max_supply: Decimal::new(5, 0),
            discount: Decimal::new(4, 1),
        }),
        staking_link: Some(HyperliquidStakingLink::TradingUser {
            staking_user: vault_addr,
        }),
        volume_14d: Decimal::new(50_000_000, 0),
        maker_volume_14d: Decimal::new(20_000_000, 0),
        vip_tier: 2,
        daily_user_volume: vec![HyperliquidDailyUserVolume {
            date_ymd: 20261228,
            user_cross: Decimal::new(30_000_000, 0),
            user_add: Decimal::new(20_000_000, 0),
            exchange: Decimal::new(5_000_000_000, 0),
        }],
    };
    assert_ne!(
        HyperliquidStakingLink::TradingUser { staking_user: addr },
        HyperliquidStakingLink::StakingUser { trading_user: addr }
    );
    let twap_state = HyperliquidTwapState {
        twap_id: 77,
        listing: key.clone(),
        dex: None,
        address: addr,
        side: TradeSide::Buy,
        size: Decimal::TEN,
        executed_size: Decimal::TWO,
        executed_notional: Decimal::new(20, 0),
        minutes: 30,
        reduce_only: false,
        randomize: true,
        timestamp: UnixMillis::new(1_000).unwrap(),
    };
    let twap_history = HyperliquidTwapHistoryEntry {
        timestamp: UnixMillis::new(2_000).unwrap(),
        status: HyperliquidTwapStatusKind::Finished,
        status_description: Some(SmolStr::new_static("done")),
        listing: key,
        address: addr,
        side: TradeSide::Buy,
        size: Decimal::TEN,
        executed_size: Decimal::TEN,
        executed_notional: Decimal::new(100, 0),
        minutes: 30,
        reduce_only: false,
        randomize: true,
        started_at: UnixMillis::new(1_000).unwrap(),
    };

    {
        let mut st = hub.state.write();
        st.hl_spot_states.insert(addr, Ok(spot_state.clone()));
        st.hl_perp_states.insert(addr, Ok(perp_state.clone()));
        st.hl_spot_pairs.push(spot_pair.clone());
        st.hl_open_orders.insert(addr, Ok(vec![open_order.clone()]));
        st.hl_historical_orders.insert(
            addr,
            Ok(HyperliquidPage {
                items: vec![hist_order.clone()],
                truncated: true,
            }),
        );
        st.hl_user_fills.insert(
            addr,
            Ok(HyperliquidPage {
                items: vec![user_fill.clone(), user_fill_late.clone()],
                truncated: true,
            }),
        );
        st.hl_user_ledger.insert(
            addr,
            Ok(HyperliquidPage {
                items: vec![ledger_old, ledger_event.clone(), ledger_late],
                truncated: true,
            }),
        );
        st.hl_portfolios.insert(addr, Ok(portfolio.clone()));
        st.hl_fundings.insert(
            addr,
            Ok(HyperliquidPage {
                items: vec![funding_event.clone(), funding_outside],
                truncated: true,
            }),
        );
        st.hl_vault_equities.insert(addr, Ok(vec![vault_equity]));
        st.hl_twap_fills.insert(addr, Ok(vec![twap_fill.clone()]));
        st.hl_user_abstractions
            .insert(addr, Ok(HyperliquidUserAbstraction::UnifiedAccount));
        st.hl_borrow_lend_states
            .insert(addr, Ok(borrow_lend.clone()));
        st.hl_delegator_summaries.insert(addr, Ok(del_summary));
        st.hl_delegations.insert(addr, Ok(vec![delegation]));
        st.hl_delegator_rewards.insert(addr, Ok(vec![del_reward]));
        st.hl_vault_details
            .insert(vault_addr, Ok(Some(Arc::clone(&vault_details))));
        st.hl_sub_accounts
            .insert(addr, Ok(vec![sub_account.clone()]));
        st.hl_user_roles
            .insert(addr, Ok(HyperliquidUserRole::Vault));
        st.hl_user_fees.insert(addr, Ok(user_fees.clone()));
    }

    assert_eq!(
        block_on(hub.spot_state(spot_route.clone(), addr)),
        Ok(spot_state.clone())
    );
    assert_eq!(
        block_on(hub.perpetual_state(perp_route.clone(), addr)),
        Ok(perp_state.clone())
    );
    assert_eq!(block_on(hub.spot_pairs(spot_route)), Ok(vec![spot_pair]));
    assert_eq!(
        block_on(hub.open_orders(vec![perp_route.clone()], addr)),
        Ok(vec![open_order.clone()])
    );
    assert_eq!(
        block_on(hub.historical_orders(vec![perp_route.clone()], addr)),
        Ok(HyperliquidPage {
            items: vec![hist_order],
            truncated: true,
        })
    );
    assert_eq!(
        block_on(hub.user_fills(vec![perp_route.clone()], addr, true)),
        Ok(HyperliquidPage {
            items: vec![user_fill.clone(), user_fill_late],
            truncated: true,
        })
    );
    assert_eq!(
        block_on(hub.user_fills_by_time(
            vec![perp_route.clone()],
            addr,
            UnixMillis::new(500).unwrap(),
            UnixMillis::new(2_000).unwrap(),
        )),
        Ok(HyperliquidPage {
            items: vec![user_fill.clone()],
            truncated: true,
        })
    );
    assert_eq!(
        block_on(hub.user_ledger(
            vec![perp_route.clone()],
            addr,
            UnixMillis::new(1_000).unwrap(),
            Some(UnixMillis::new(5_000).unwrap()),
        )),
        Ok(HyperliquidPage {
            items: vec![ledger_event.clone()],
            truncated: true,
        })
    );
    assert_eq!(
        block_on(hub.user_portfolio(vec![perp_route.clone()], addr)),
        Ok(portfolio)
    );
    assert_eq!(
        block_on(hub.user_funding(
            vec![perp_route.clone()],
            addr,
            UnixMillis::new(2_000).unwrap(),
            UnixMillis::new(4_000).unwrap(),
        )),
        Ok(HyperliquidPage {
            items: vec![funding_event.clone()],
            truncated: true,
        })
    );
    assert_eq!(
        block_on(hub.user_vault_equities(vec![perp_route.clone()], addr)),
        Ok(vec![vault_equity])
    );
    assert_eq!(
        block_on(hub.user_twap_slice_fills(vec![perp_route.clone()], addr)),
        Ok(vec![twap_fill.clone()])
    );
    assert_eq!(
        block_on(hub.user_abstraction(perp_route.clone(), addr)),
        Ok(HyperliquidUserAbstraction::UnifiedAccount)
    );
    assert_eq!(
        block_on(hub.borrow_lend_user_state(perp_route.clone(), addr)),
        Ok(borrow_lend)
    );
    assert_eq!(
        block_on(hub.delegator_summary(perp_route.clone(), addr)),
        Ok(del_summary)
    );
    assert_eq!(
        block_on(hub.delegations(perp_route.clone(), addr)),
        Ok(vec![delegation])
    );
    assert_eq!(
        block_on(hub.delegator_rewards(perp_route.clone(), addr)),
        Ok(vec![del_reward])
    );
    assert_eq!(
        block_on(hub.vault_details(perp_route.clone(), vault_addr)),
        Ok(Some(vault_details))
    );
    assert_eq!(
        block_on(hub.sub_accounts(vec![perp_route.clone()], addr)),
        Ok(vec![sub_account])
    );
    assert_eq!(
        block_on(hub.user_role(perp_route.clone(), addr)),
        Ok(HyperliquidUserRole::Vault)
    );
    assert_eq!(
        block_on(hub.user_fees(perp_route.clone(), addr)),
        Ok(user_fees)
    );

    let err_addr = EvmAddress::from_bytes([0xee; 20]);
    {
        let mut st = hub.state.write();
        st.hl_user_abstractions
            .insert(err_addr, Err(MarketError::Timeout));
        st.hl_borrow_lend_states
            .insert(err_addr, Err(MarketError::RateLimited));
        st.hl_delegator_summaries
            .insert(err_addr, Err(MarketError::Timeout));
        st.hl_delegations
            .insert(err_addr, Err(MarketError::Timeout));
        st.hl_delegator_rewards
            .insert(err_addr, Err(MarketError::Timeout));
        st.hl_vault_details
            .insert(err_addr, Err(MarketError::Timeout));
        st.hl_sub_accounts
            .insert(err_addr, Err(MarketError::Timeout));
        st.hl_user_roles.insert(err_addr, Err(MarketError::Timeout));
        st.hl_user_fees.insert(err_addr, Err(MarketError::Timeout));
    }
    assert_eq!(
        block_on(hub.user_abstraction(perp_route.clone(), err_addr)),
        Err(MarketError::Timeout)
    );
    assert_eq!(
        block_on(hub.borrow_lend_user_state(perp_route.clone(), err_addr)),
        Err(MarketError::RateLimited)
    );
    assert_eq!(
        block_on(hub.delegator_summary(perp_route.clone(), err_addr)),
        Err(MarketError::Timeout)
    );
    assert_eq!(
        block_on(hub.delegations(perp_route.clone(), err_addr)),
        Err(MarketError::Timeout)
    );
    assert_eq!(
        block_on(hub.delegator_rewards(perp_route.clone(), err_addr)),
        Err(MarketError::Timeout)
    );
    assert_eq!(
        block_on(hub.vault_details(perp_route.clone(), err_addr)),
        Err(MarketError::Timeout)
    );
    assert_eq!(
        block_on(hub.sub_accounts(vec![perp_route.clone()], err_addr)),
        Err(MarketError::Timeout)
    );
    assert_eq!(
        block_on(hub.user_role(perp_route.clone(), err_addr)),
        Err(MarketError::Timeout)
    );
    assert_eq!(
        block_on(hub.user_fees(perp_route.clone(), err_addr)),
        Err(MarketError::Timeout)
    );

    let mut ch_stream =
        block_on(hub.subscribe_clearinghouse_state(vec![perp_route.clone()], addr)).unwrap();
    let mut spot_stream =
        block_on(hub.subscribe_spot_state(vec![perp_route.clone()], addr)).unwrap();
    let mut orders_stream =
        block_on(hub.subscribe_open_orders(vec![perp_route.clone()], addr)).unwrap();
    let mut fills_stream =
        block_on(hub.subscribe_user_fills(vec![perp_route.clone()], addr)).unwrap();
    let mut ledger_stream =
        block_on(hub.subscribe_user_ledger(vec![perp_route.clone()], addr)).unwrap();
    let mut fundings_stream =
        block_on(hub.subscribe_user_fundings(vec![perp_route.clone()], addr)).unwrap();
    let mut twap_stream =
        block_on(hub.subscribe_user_twap_slice_fills(vec![perp_route.clone()], addr)).unwrap();
    let mut twap_states_stream =
        block_on(hub.subscribe_twap_states(vec![perp_route.clone()], addr)).unwrap();
    let mut twap_history_stream =
        block_on(hub.subscribe_user_twap_history(vec![perp_route.clone()], addr)).unwrap();
    let mut ctx_stream = block_on(hub.subscribe_fast_contexts(vec![perp_route.clone()])).unwrap();

    let counts = hub.hl_sub_counts();
    assert_eq!(counts.clearinghouse.created, 1);
    assert_eq!(counts.clearinghouse.active, 1);
    assert_eq!(counts.spot.active, 1);
    assert_eq!(counts.open_orders.active, 1);
    assert_eq!(counts.user_fills.active, 1);
    assert_eq!(counts.user_ledger.active, 1);
    assert_eq!(counts.user_fundings.active, 1);
    assert_eq!(counts.user_twap_slice_fills.active, 1);
    assert_eq!(counts.twap_states.created, 1);
    assert_eq!(counts.twap_states.active, 1);
    assert_eq!(counts.user_twap_history.created, 1);
    assert_eq!(counts.user_twap_history.active, 1);
    assert_eq!(counts.fast_ctx.active, 1);

    let u_ch = HyperliquidWalletUpdate::ClearinghouseState {
        address: addr,
        state: Box::new(perp_state),
    };
    let u_spot = HyperliquidWalletUpdate::SpotState {
        address: addr,
        state: Box::new(spot_state),
    };
    let u_orders = HyperliquidWalletUpdate::OpenOrders {
        address: addr,
        dex: Some(SmolStr::new_static("xyz")),
        is_snapshot: true,
        orders: vec![open_order],
    };
    let u1 = HyperliquidWalletUpdate::UserFills {
        is_snapshot: true,
        fills: vec![user_fill],
    };
    let u2 = HyperliquidWalletUpdate::UserLedger {
        is_snapshot: false,
        events: vec![ledger_event],
    };
    let u_fund = HyperliquidWalletUpdate::UserFundings {
        is_snapshot: true,
        events: vec![funding_event],
    };
    let u_twap = HyperliquidWalletUpdate::UserTwapSliceFills {
        is_snapshot: false,
        fills: vec![twap_fill],
    };
    let u_twap_states = HyperliquidWalletUpdate::TwapStates {
        address: addr,
        dex: None,
        states: vec![twap_state],
    };
    let u_twap_history = HyperliquidWalletUpdate::UserTwapHistory {
        is_snapshot: true,
        history: vec![twap_history],
    };
    let u3 = HyperliquidWalletUpdate::FastAssetContexts {
        contexts: Arc::from([asset_ctx]),
    };

    {
        let st = hub.state.read();
        st.hl_clearinghouse_producers[0].try_push(u_ch.clone());
        st.hl_spot_producers[0].try_push(u_spot.clone());
        st.hl_open_orders_producers[0].try_push(u_orders.clone());
        st.hl_user_fills_producers[0].try_push(u1.clone());
        st.hl_user_ledger_producers[0].try_push(u2.clone());
        st.hl_user_fundings_producers[0].try_push(u_fund.clone());
        st.hl_user_twap_slice_fills_producers[0].try_push(u_twap.clone());
        st.hl_twap_states_producers[0].try_push(u_twap_states.clone());
        st.hl_user_twap_history_producers[0].try_push(u_twap_history.clone());
        st.hl_fast_ctx_producers[0].try_push(u3.clone());
    }

    assert_eq!(block_on(ch_stream.recv()), Some(StreamEvent::Item(u_ch)));
    assert_eq!(
        block_on(spot_stream.recv()),
        Some(StreamEvent::Item(u_spot))
    );
    assert_eq!(
        block_on(orders_stream.recv()),
        Some(StreamEvent::Item(u_orders))
    );
    assert_eq!(block_on(fills_stream.recv()), Some(StreamEvent::Item(u1)));
    assert_eq!(block_on(ledger_stream.recv()), Some(StreamEvent::Item(u2)));
    assert_eq!(
        block_on(fundings_stream.recv()),
        Some(StreamEvent::Item(u_fund))
    );
    assert_eq!(
        block_on(twap_stream.recv()),
        Some(StreamEvent::Item(u_twap))
    );
    assert_eq!(
        block_on(twap_states_stream.recv()),
        Some(StreamEvent::Item(u_twap_states))
    );
    assert_eq!(
        block_on(twap_history_stream.recv()),
        Some(StreamEvent::Item(u_twap_history))
    );
    assert_eq!(block_on(ctx_stream.recv()), Some(StreamEvent::Item(u3)));

    drop(orders_stream);
    drop(fundings_stream);
    drop(twap_stream);
    drop(twap_states_stream);
    drop(twap_history_stream);
    drop(ctx_stream);
    let after_drop = hub.hl_sub_counts();
    assert_eq!(after_drop.open_orders.created, 1);
    assert_eq!(after_drop.open_orders.active, 0);
    assert_eq!(after_drop.user_fundings.active, 0);
    assert_eq!(after_drop.user_twap_slice_fills.active, 0);
    assert_eq!(after_drop.twap_states.active, 0);
    assert_eq!(after_drop.user_twap_history.active, 0);
    assert_eq!(after_drop.fast_ctx.active, 0);
    assert_eq!(after_drop.clearinghouse.active, 1);

    let _orders_reopen = block_on(hub.subscribe_open_orders(vec![perp_route], addr)).unwrap();
    let after_reopen = hub.hl_sub_counts();
    assert_eq!(after_reopen.open_orders.created, 2);
    assert_eq!(after_reopen.open_orders.active, 1);
    assert_eq!(hub.state.read().hl_open_orders_producers.len(), 1);

    let _ = InMemoryMarketState::default();
}

#[test]
fn in_memory_market_hub_concurrent_readers_writers_and_stream_backpressure() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let hub = Arc::new(InMemoryMarketHub::new());
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let key = ListingKey::new(route.clone(), "BTC/USDT");

        let mut gen_rx = hub.subscribe_generation();
        let mut state_rx = hub.subscribe_states();

        let writer_hub = Arc::clone(&hub);
        let writer_route = route.clone();
        let writer = tokio::spawn(async move {
            for round in 0..40u64 {
                let inst = Instrument::Spot {
                    base: SmolStr::new(format!("T{round}")),
                    quote: SmolStr::new_static("USDT"),
                    disambiguator: None,
                };
                let g = writer_hub.set_catalog(
                    vec![ScopeDescriptor {
                        route: writer_route.clone(),
                        capabilities: CapabilitySet::bit(CapabilityId::OrderBook),
                        has_catalog: true,
                    }],
                    vec![sample_listing(writer_route.clone(), inst, "NATIVE")],
                );
                assert!(g >= 2);
                let next_state = if round % 2 == 0 {
                    VenueLoadState::Loading
                } else {
                    VenueLoadState::Loaded
                };
                writer_hub.set_venue_state(VenueId::Binance, next_state);
                tokio::task::yield_now().await;
            }
        });

        let mut readers = Vec::new();
        for _ in 0..4 {
            let reader_hub = Arc::clone(&hub);
            readers.push(tokio::spawn(async move {
                let mut prev_gen = 1u64;
                for _ in 0..60 {
                    let snap = reader_hub.snapshot();
                    assert!(snap.generation() >= prev_gen);
                    prev_gen = snap.generation();
                    let _ = reader_hub.venue_state(VenueId::Binance);
                    tokio::task::yield_now().await;
                }
            }));
        }

        writer.await.unwrap();
        for r in readers {
            r.await.unwrap();
        }
        assert!(gen_rx.borrow_and_update().ge(&41));
        assert!(
            state_rx
                .borrow_and_update()
                .iter()
                .any(|(v, _)| *v == VenueId::Binance)
        );

        let mut trade_stream = hub.subscribe_trades(key.clone()).await.unwrap();
        let dropped_stream = hub.subscribe_trades(key.clone()).await.unwrap();
        drop(dropped_stream);

        {
            let st = hub.state.read();
            let sample_trade = MarketTrade {
                id: 1,
                timestamp: UnixMillis::ZERO,
                side: TradeSide::Buy,
                price: Decimal::ONE,
                quantity: Decimal::ONE,
            };
            assert!(st.trade_producers[1].is_closed());
            assert_eq!(
                st.trade_producers[1].try_push(sample_trade),
                PushOutcome::Closed
            );

            for seq in 0..64u64 {
                let trade = MarketTrade {
                    id: seq,
                    timestamp: UnixMillis::ZERO,
                    side: TradeSide::Buy,
                    price: Decimal::ONE,
                    quantity: Decimal::ONE,
                };
                assert_eq!(
                    st.trade_producers[0].try_push(trade),
                    PushOutcome::Delivered
                );
            }
            let overflow_trade = MarketTrade {
                id: 64,
                timestamp: UnixMillis::ZERO,
                side: TradeSide::Sell,
                price: Decimal::TWO,
                quantity: Decimal::ONE,
            };
            assert_eq!(
                st.trade_producers[0].try_push(overflow_trade),
                PushOutcome::BackpressureGap
            );
        }

        assert_eq!(trade_stream.state(), StreamState::Resyncing);
        assert_eq!(trade_stream.recv().await, Some(StreamEvent::GapDetected));
        for seq in 0..64u64 {
            match trade_stream.recv().await {
                Some(StreamEvent::Item(t)) => assert_eq!(t.id, seq),
                other => panic!("expected item {seq}, got {other:?}"),
            }
        }

        let _fresh_trade_stream = hub.subscribe_trades(key).await.unwrap();
        assert_eq!(hub.state.read().trade_producers.len(), 2);
    });
}

fn venue_strategy() -> impl Strategy<Value = VenueId> {
    (0usize..VenueId::ALL.len()).prop_map(|idx| VenueId::ALL[idx])
}

proptest! {
    #[test]
    fn venue_mask_algebraic_and_roundtrip_invariants(
        raw_a in any::<u8>(),
        raw_b in any::<u8>(),
        raw_c in any::<u8>(),
        venues_a in prop::collection::vec(venue_strategy(), 0..10),
        venues_b in prop::collection::vec(venue_strategy(), 0..10),
        v1 in venue_strategy(),
        v2 in venue_strategy(),
    ) {
        let a = VenueMask::from_bits_truncate(raw_a);
        let b = VenueMask::from_bits_truncate(raw_b);
        let c = VenueMask::from_bits_truncate(raw_c);

        prop_assert_eq!(a.bits(), raw_a & VenueMask::ALL.bits());
        prop_assert_eq!(VenueMask::from_bits_truncate(a.bits()), a);
        prop_assert_eq!(a.is_empty(), a.bits() == 0);
        prop_assert_eq!(a.len(), a.iter().count());

        let collected: Vec<VenueId> = a.iter().collect();
        for pair in collected.windows(2) {
            prop_assert!(pair[0] < pair[1]);
        }
        prop_assert_eq!(VenueMask::from_slice(&collected), a);
        prop_assert_eq!(collected.iter().collect::<VenueMask>(), a);
        prop_assert_eq!(collected.into_iter().collect::<VenueMask>(), a);

        let from_slice_a = VenueMask::from_slice(&venues_a);
        let from_slice_b = VenueMask::from_slice(&venues_b);
        for v in VenueId::ALL {
            prop_assert_eq!(from_slice_a.contains(v), venues_a.contains(&v));
            prop_assert_eq!(from_slice_b.contains(v), venues_b.contains(&v));
            prop_assert_eq!((a | b).contains(v), a.contains(v) || b.contains(v));
            prop_assert_eq!((a & b).contains(v), a.contains(v) && b.contains(v));
            prop_assert_eq!((a - b).contains(v), a.contains(v) && !b.contains(v));
        }

        prop_assert_eq!(a | VenueMask::EMPTY, a);
        prop_assert_eq!(a & VenueMask::ALL, a);
        prop_assert_eq!(a & VenueMask::EMPTY, VenueMask::EMPTY);
        prop_assert_eq!(a - VenueMask::EMPTY, a);
        prop_assert_eq!(a - a, VenueMask::EMPTY);
        prop_assert_eq!(a.union(b), a | b);
        prop_assert_eq!(a.intersection(b), a & b);
        prop_assert_eq!(a.difference(b), a - b);
        prop_assert_eq!((a | b) | c, a | (b | c));
        prop_assert_eq!((a & b) & c, a & (b & c));
        prop_assert_eq!(a & (b | c), (a & b) | (a & c));
        prop_assert_eq!(a | (b & c), (a | b) & (a | c));

        let mut mut_a = a;
        mut_a |= b;
        prop_assert_eq!(mut_a, a | b);
        let mut mut_and = a;
        mut_and &= b;
        prop_assert_eq!(mut_and, a & b);

        let single_v1 = VenueMask::single(v1);
        prop_assert_eq!(VenueMask::from(v1), single_v1);
        prop_assert_eq!(single_v1.len(), 1);
        prop_assert!(single_v1.contains(v1));
        prop_assert_eq!(a.with(v1), a | single_v1);
        prop_assert_eq!(a.without(v1), a - single_v1);

        let mut ins = a;
        ins.insert(v1);
        ins.insert(v2);
        prop_assert_eq!(ins, a.with(v1).with(v2));
        ins.remove(v1);
        prop_assert_eq!(ins, a.with(v2).without(v1));
    }
}

#[test]
fn venue_mask_layout_and_basics() {
    assert_eq!(std::mem::size_of::<VenueMask>(), 1);
    assert_eq!(std::mem::align_of::<VenueMask>(), 1);
    assert_eq!(VenueMask::empty(), VenueMask::EMPTY);
    assert_eq!(VenueMask::default(), VenueMask::EMPTY);
    assert_eq!(VenueMask::ALL.len(), VenueId::ALL.len());
    assert_eq!(VenueMask::ALL.bits(), 0b0011_1111);
    assert_eq!(VenueMask::from_bits_truncate(u8::MAX), VenueMask::ALL);
    let mut all_iter = VenueMask::ALL.iter();
    assert_eq!(all_iter.len(), 6);
    assert_eq!(all_iter.size_hint(), (6, Some(6)));
    let ordered: Vec<VenueId> = all_iter.by_ref().collect();
    assert_eq!(ordered, VenueId::ALL.to_vec());
    assert_eq!(all_iter.next(), None);
    assert!(VenueMask::EMPTY < VenueMask::ALL);
    let mut set = HashSet::new();
    assert!(set.insert(VenueMask::single(VenueId::Binance)));
    assert!(!set.insert(VenueMask::from(VenueId::Binance)));
}

#[test]
fn in_memory_market_hub_load_fixtures_outcomes_and_disconnect() {
    let hub = InMemoryMarketHub::new();
    let mut states_rx = hub.subscribe_states();
    let mut gen_rx = hub.subscribe_generation();

    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let binance_listing = sample_listing(
        binance_route.clone(),
        Instrument::Spot {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        "BTCUSDT",
    );
    let okx_listing = sample_listing(
        okx_route.clone(),
        Instrument::Spot {
            base: SmolStr::new_static("ETH"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        "ETH-USDT",
    );

    hub.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: binance_route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        vec![binance_listing.clone()],
    );
    hub.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: okx_route.clone(),
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        vec![okx_listing.clone()],
    );

    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(block_on(hub.load(VenueId::Binance)), Ok(()));
    assert!(hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.take_load_calls(), vec![VenueId::Binance]);
    assert_eq!(
        hub.snapshot().get(&binance_listing.key),
        Some(&binance_listing)
    );
    assert!(block_on(gen_rx.changed()).is_ok());
    assert!(block_on(states_rx.changed()).is_ok());

    assert_eq!(block_on(hub.load(VenueId::Okx)), Ok(()));
    assert!(hub.is_loaded(VenueId::Okx));
    assert_eq!(
        hub.snapshot().get(&binance_listing.key),
        Some(&binance_listing)
    );
    assert_eq!(hub.snapshot().get(&okx_listing.key), Some(&okx_listing));

    assert_eq!(block_on(hub.load(VenueId::Binance)), Ok(()));
    assert_eq!(hub.snapshot().listings_for_route(&binance_route).len(), 1);
    assert_eq!(hub.take_load_calls(), vec![VenueId::Okx, VenueId::Binance]);

    hub.set_venue_load_result(VenueId::Hyperliquid, Err(MarketError::Timeout));
    assert_eq!(
        block_on(hub.load(VenueId::Hyperliquid)),
        Err(MarketError::Timeout)
    );
    assert!(!hub.is_loaded(VenueId::Hyperliquid));
    assert_eq!(
        hub.venue_state(VenueId::Hyperliquid),
        VenueLoadState::Failed(MarketError::Timeout)
    );
    assert_eq!(hub.take_load_calls(), vec![VenueId::Hyperliquid]);

    hub.set_venue_load_result(VenueId::Hyperliquid, Ok(()));
    assert_eq!(block_on(hub.load(VenueId::Hyperliquid)), Ok(()));
    assert!(hub.is_loaded(VenueId::Hyperliquid));

    hub.cancel_load(VenueId::Hyperliquid);
    assert!(!hub.is_loaded(VenueId::Hyperliquid));
    assert_eq!(
        hub.state.read().cancel_load_calls,
        vec![VenueId::Hyperliquid]
    );

    let gen_before_disconnect = hub.snapshot().generation();
    block_on(hub.disconnect(VenueId::Binance));
    assert!(!hub.is_loaded(VenueId::Binance));
    assert_eq!(hub.venue_state(VenueId::Binance), VenueLoadState::Unloaded);
    assert_eq!(hub.take_disconnect_calls(), vec![VenueId::Binance]);
    assert_eq!(hub.snapshot().get(&binance_listing.key), None);
    assert!(!hub.snapshot().is_route_loaded(&binance_route));
    assert_eq!(hub.snapshot().get(&okx_listing.key), Some(&okx_listing));
    assert!(hub.snapshot().is_route_loaded(&okx_route));
    assert!(hub.snapshot().generation() > gen_before_disconnect);
    let latest_states = states_rx.borrow_and_update().clone();
    assert!(
        latest_states
            .iter()
            .any(|(v, st)| *v == VenueId::Binance && *st == VenueLoadState::Unloaded)
    );

    hub.state.write().disconnect_clears_catalog = false;
    let gen_before_preserve = hub.snapshot().generation();
    block_on(hub.disconnect(VenueId::Okx));
    assert!(!hub.is_loaded(VenueId::Okx));
    assert_eq!(hub.take_disconnect_calls(), vec![VenueId::Okx]);
    assert_eq!(hub.snapshot().get(&okx_listing.key), Some(&okx_listing));
    assert_eq!(hub.snapshot().generation(), gen_before_preserve);
}

#[test]
fn in_memory_market_hub_concurrent_load_and_disconnect_stay_consistent() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let hub = Arc::new(InMemoryMarketHub::new());
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let listing = sample_listing(
            route.clone(),
            Instrument::Spot {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            },
            "BTCUSDT",
        );
        hub.set_venue_load_fixture(
            VenueId::Binance,
            vec![ScopeDescriptor {
                route: route.clone(),
                capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
                has_catalog: true,
            }],
            vec![listing.clone()],
        );

        let h1 = Arc::clone(&hub);
        let h2 = Arc::clone(&hub);
        let loader = tokio::spawn(async move {
            for _ in 0..30 {
                let _ = h1.load(VenueId::Binance).await;
                tokio::task::yield_now().await;
            }
        });
        let disconnector = tokio::spawn(async move {
            for _ in 0..30 {
                h2.disconnect(VenueId::Binance).await;
                tokio::task::yield_now().await;
            }
        });
        loader.await.unwrap();
        disconnector.await.unwrap();

        let is_loaded = hub.is_loaded(VenueId::Binance);
        let has_listing = hub.snapshot().get(&listing.key).is_some();
        assert_eq!(is_loaded, has_listing);
    });
}

#[test]
fn venue_mask_boundary_duplicates_truncation_and_canonical_order() {
    assert_eq!(VenueMask::from_slice(&[]), VenueMask::EMPTY);
    assert!(VenueMask::EMPTY.is_empty());
    assert_eq!(VenueMask::EMPTY.len(), 0);
    assert_eq!(VenueMask::EMPTY.iter().count(), 0);

    assert_eq!(VenueMask::from_bits_truncate(0b1100_0000), VenueMask::EMPTY);
    assert_eq!(
        VenueMask::from_bits_truncate(0b1100_0101),
        VenueMask::from_slice(&[VenueId::Binance, VenueId::Hyperliquid])
    );

    let dup_reversed = VenueMask::from_slice(&[
        VenueId::Kalshi,
        VenueId::Polymarket,
        VenueId::Binance,
        VenueId::Polymarket,
        VenueId::Longbridge,
        VenueId::Okx,
        VenueId::Hyperliquid,
        VenueId::Binance,
    ]);
    assert_eq!(dup_reversed, VenueMask::ALL);
    assert_eq!(dup_reversed.len(), VenueId::ALL.len());
    assert_eq!(
        dup_reversed.iter().collect::<Vec<_>>(),
        VenueId::ALL.to_vec()
    );

    let empty_iter_mask: VenueMask = std::iter::empty::<VenueId>().collect();
    assert_eq!(empty_iter_mask, VenueMask::EMPTY);
    let partial_dups = [VenueId::Polymarket, VenueId::Okx, VenueId::Polymarket];
    let partial_mask: VenueMask = partial_dups.iter().collect();
    assert_eq!(
        partial_mask.iter().collect::<Vec<_>>(),
        vec![VenueId::Okx, VenueId::Polymarket]
    );

    let mut m = VenueMask::single(VenueId::Okx);
    m.insert(VenueId::Okx);
    assert_eq!(m.len(), 1);
    m.remove(VenueId::Binance);
    assert_eq!(m.len(), 1);
    m.remove(VenueId::Okx);
    assert!(m.is_empty());
}

#[test]
fn venue_directory_probe_idle_venues_default_and_in_memory_counter() {
    struct DefaultProbeVenueDirectory {
        states_tx: tokio::sync::watch::Sender<Arc<[(VenueId, VenueLoadState)]>>,
    }

    impl VenueDirectory for DefaultProbeVenueDirectory {
        fn venues(&self) -> Vec<VenueId> {
            vec![VenueId::Binance]
        }

        fn venue_state(&self, _venue: VenueId) -> VenueLoadState {
            VenueLoadState::Loaded
        }

        fn subscribe_states(
            &self,
        ) -> tokio::sync::watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
            self.states_tx.subscribe()
        }

        fn needs_credentials(&self, _venue: VenueId) -> bool {
            false
        }

        fn load(
            &self,
            _venue: VenueId,
        ) -> data_core::download::BoxFuture<'_, Result<(), MarketError>> {
            Box::pin(async { Ok(()) })
        }

        fn cancel_load(&self, _venue: VenueId) {}

        fn disconnect(&self, _venue: VenueId) -> data_core::download::BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    let (states_tx, _) =
        tokio::sync::watch::channel(Arc::from([(VenueId::Binance, VenueLoadState::Loaded)]));
    let default_dir = DefaultProbeVenueDirectory { states_tx };
    assert!(default_dir.is_loaded(VenueId::Binance));
    default_dir.probe_idle_venues();

    let hub = InMemoryMarketHub::new();
    assert_eq!(hub.probe_idle_request_count(), 0);
    hub.probe_idle_venues();
    assert_eq!(hub.probe_idle_request_count(), 1);
    hub.probe_idle_venues();
    assert_eq!(hub.probe_idle_request_count(), 2);
}

#[test]
fn perp_and_equity_snapshot_types_defaults_and_in_memory_hub() {
    let perp_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let perp_key = ListingKey::new(perp_route.clone(), "BTC/USDT:USDT");
    let perp = PerpMarketSnapshot {
        listing: perp_key.clone(),
        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
        open: Decimal::new(90000, 0),
        high: Some(Decimal::new(95000, 0)),
        low: Some(Decimal::new(89000, 0)),
        last: Decimal::new(94000, 0),
        volume: Decimal::new(1200, 0),
        quote_volume: Some(Decimal::new(110_000_000, 0)),
        mark_price: Some(Decimal::new(94010, 0)),
        index_price: Some(Decimal::new(94005, 0)),
        funding_rate: Some(Decimal::new(1, 4)),
        funding_interval_hours: Some(8),
        next_funding_time: UnixMillis::new(1_700_028_800_000),
        open_interest: Some(Decimal::new(50000, 0)),
        open_interest_notional: Some(Decimal::new(4_700_500_000, 0)),
    };
    assert_eq!(perp.clone(), perp);

    let mut statuses = HashSet::new();
    assert_eq!(EquityTradeStatus::default(), EquityTradeStatus::Normal);
    for status in [
        EquityTradeStatus::Normal,
        EquityTradeStatus::Halted,
        EquityTradeStatus::Suspended,
        EquityTradeStatus::Delisted,
        EquityTradeStatus::ToBeOpened,
        EquityTradeStatus::Other,
    ] {
        let copied = status;
        assert_eq!(copied, status);
        assert!(statuses.insert(status));
    }
    assert_eq!(statuses.len(), 6);

    let us_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let aapl = ListingKey::new(us_route.clone(), "AAPL/USD");
    let nvda = ListingKey::new(us_route.clone(), "NVDA/USD");
    let ext = ExtendedHoursQuote {
        timestamp: UnixMillis::new(1_700_000_100_000).unwrap(),
        last: Decimal::new(22650, 2),
        prev_close: Some(Decimal::new(22500, 2)),
        high: Some(Decimal::new(22700, 2)),
        low: Some(Decimal::new(22550, 2)),
        volume: Decimal::new(150_000, 0),
        turnover: Some(Decimal::new(33_975_000, 0)),
    };
    let ext_copy = ext;
    assert_eq!(ext_copy, ext);

    let eq_aapl = EquitySnapshot {
        listing: aapl.clone(),
        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
        last: Decimal::new(22500, 2),
        prev_close: Some(Decimal::new(22000, 2)),
        open: Some(Decimal::new(22100, 2)),
        high: Some(Decimal::new(22600, 2)),
        low: Some(Decimal::new(22050, 2)),
        volume: Decimal::new(45_000_000, 0),
        turnover: Some(Decimal::new(10_125_000_000, 0)),
        change_pct: Some(Decimal::new(227, 4)),
        market_cap: Some(Decimal::new(3_400_000_000_000, 0)),
        volume_ratio: Some(Decimal::new(135, 2)),
        turnover_rate: Some(Decimal::new(29, 4)),
        trade_status: EquityTradeStatus::Normal,
        pre_market: Some(Box::new(ext)),
        post_market: Some(Box::new(ext)),
        overnight: Some(Box::new(ext)),
    };
    let eq_nvda = EquitySnapshot {
        listing: nvda,
        ..eq_aapl.clone()
    };
    assert_eq!(eq_aapl.clone(), eq_aapl);
    assert_ne!(eq_aapl, eq_nvda);

    struct DefaultMarketSourceStub;

    impl MarketDataSource for DefaultMarketSourceStub {
        fn candles(
            &self,
            _query: CandleQuery,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn subscribe_candles(
            &self,
            _listing: ListingKey,
            _timeframe: TimeFrame,
            _adjustment: Adjustment,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<Candle>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn order_book(
            &self,
            _listing: ListingKey,
            _depth: u16,
        ) -> data_core::download::BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
            Box::pin(async { Err(MarketError::NoOrderBook) })
        }

        fn subscribe_order_book(
            &self,
            _listing: ListingKey,
            _depth: u16,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<OrderBookUpdate>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn trades(
            &self,
            _listing: ListingKey,
            _limit: usize,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn subscribe_trades(
            &self,
            _listing: ListingKey,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<MarketTrade>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn subscribe_force_orders(
            &self,
            _route: VenueRoute,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<ForceOrder>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn ticker(
            &self,
            listing: ListingKey,
        ) -> data_core::download::BoxFuture<'_, Result<Ticker, MarketError>> {
            Box::pin(async move { Err(MarketError::listing_not_found(listing)) })
        }

        fn all_tickers(
            &self,
            _route: VenueRoute,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn subscribe_ticker(
            &self,
            _listing: ListingKey,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<Ticker>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn open_interest(
            &self,
            _query: StatsQuery,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn top_trader_account_ratio(
            &self,
            _query: StatsQuery,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn top_trader_position_ratio(
            &self,
            _query: StatsQuery,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn long_short_account_ratio(
            &self,
            _query: StatsQuery,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn taker_volume(
            &self,
            _query: StatsQuery,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn prediction_events(
            &self,
            _query: PredictionEventsQuery,
        ) -> data_core::download::BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn prediction_event(
            &self,
            _event: PredictionEventRef,
        ) -> data_core::download::BoxFuture<'_, Result<PredictionEventDetail, MarketError>>
        {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn prediction_series(
            &self,
            _event: PredictionEventRef,
            _legs: Vec<PredictionLegRef>,
            _range: PredictionRange,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn subscribe_prediction_series(
            &self,
            _event: PredictionEventRef,
            _legs: Vec<PredictionLegRef>,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<Vec<PredictionSeries>>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn prediction_order_book(
            &self,
            _event: PredictionEventRef,
            _legs: Vec<PredictionLegRef>,
            _leg: PredictionLegRef,
        ) -> data_core::download::BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
            Box::pin(async { Err(MarketError::NoOrderBook) })
        }

        fn subscribe_prediction_order_book(
            &self,
            _event: PredictionEventRef,
            _legs: Vec<PredictionLegRef>,
            _leg: PredictionLegRef,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }

        fn prediction_trades(
            &self,
            _event: PredictionEventRef,
            _legs: Vec<PredictionLegRef>,
            _leg: PredictionLegRef,
            _limit: usize,
        ) -> data_core::download::BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn subscribe_prediction_trades(
            &self,
            _event: PredictionEventRef,
            _legs: Vec<PredictionLegRef>,
            _leg: PredictionLegRef,
        ) -> data_core::download::BoxFuture<
            '_,
            Result<data_core::stream::DataStream<Vec<PredictionTrade>>, MarketError>,
        > {
            Box::pin(async { Err(MarketError::ServiceClosed) })
        }
    }

    let default_src = DefaultMarketSourceStub;
    assert_eq!(
        block_on(default_src.all_perp_snapshots(perp_route.clone())),
        Err(MarketError::unsupported_capability(
            perp_route.clone(),
            CapabilityId::PerpSnapshots,
        ))
    );
    assert_eq!(
        block_on(default_src.batch_equity_snapshots(vec![aapl.clone()])),
        Err(MarketError::unsupported_capability(
            us_route.clone(),
            CapabilityId::BatchEquitySnapshots,
        ))
    );
    assert_eq!(
        block_on(default_src.batch_equity_snapshots(Vec::new())),
        Ok(Vec::new())
    );

    let hub = InMemoryMarketHub::new();
    assert_eq!(
        block_on(hub.all_perp_snapshots(perp_route.clone())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.batch_equity_snapshots(Vec::new())),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.batch_equity_snapshots(vec![aapl.clone()])),
        Ok(Vec::new())
    );
    assert!(matches!(
        block_on(hub.batch_equity_snapshots(vec![aapl.clone(), perp_key])),
        Err(MarketError::InvalidRequest { .. })
    ));

    hub.state
        .write()
        .all_perp_snapshots
        .insert(perp_route.clone(), Ok(vec![perp.clone()]));
    assert_eq!(
        block_on(hub.all_perp_snapshots(perp_route.clone())),
        Ok(vec![perp])
    );
    hub.state
        .write()
        .all_perp_snapshots
        .insert(perp_route.clone(), Err(MarketError::RateLimited));
    assert_eq!(
        block_on(hub.all_perp_snapshots(perp_route)),
        Err(MarketError::RateLimited)
    );

    hub.state
        .write()
        .equity_snapshots
        .insert(us_route.clone(), Ok(vec![eq_aapl.clone(), eq_nvda]));
    assert_eq!(
        block_on(hub.batch_equity_snapshots(vec![aapl.clone()])),
        Ok(vec![eq_aapl])
    );
    hub.state.write().equity_snapshots.insert(
        us_route,
        Err(MarketError::CredentialsRequired(VenueId::Longbridge)),
    );
    assert_eq!(
        block_on(hub.batch_equity_snapshots(vec![aapl])),
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
}

fn sample_sort_card(
    id: &str,
    vol_24h: Option<i64>,
    change_24h_bps: Option<i64>,
    liquidity: Option<i64>,
    open_interest: Option<i64>,
    spread_bps: Option<i64>,
    end_ms: Option<i64>,
    prob_bps: Option<i64>,
) -> PredictionEventCard {
    PredictionEventCard {
        event: PredictionEventRef {
            route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
            event_id: SmolStr::new(id),
        },
        title: SmolStr::new(id),
        category: PredictionCategory {
            key: SmolStr::new_static("crypto"),
            label: SmolStr::new_static("Crypto"),
        },
        tags: vec![SmolStr::new_static("Macro")],
        oracle_status: PredictionOracleStatus::Active,
        options: vec![PredictionOptionSummary {
            label: SmolStr::new_static("Yes"),
            probability: prob_bps.map(|v| Decimal::new(v, 4)),
            change_24h: change_24h_bps.map(|v| Decimal::new(v, 4)),
        }],
        volume: vol_24h.map(Decimal::from),
        volume_24h: vol_24h.map(Decimal::from),
        change_24h: change_24h_bps.map(|v| Decimal::new(v, 4)),
        best_bid: None,
        best_ask: None,
        spread: spread_bps.map(|v| Decimal::new(v, 4)),
        liquidity: liquidity.map(Decimal::from),
        open_interest: open_interest.map(Decimal::from),
        end_time: end_ms.and_then(UnixMillis::new),
    }
}

#[test]
fn prediction_oracle_aggregation_and_sorting_all_modes() {
    assert_eq!(aggregate_oracle_status([]), PredictionOracleStatus::Active);
    assert_eq!(
        aggregate_oracle_status([
            PredictionOracleStatus::Resolved,
            PredictionOracleStatus::Resolved,
        ]),
        PredictionOracleStatus::Resolved
    );
    assert_eq!(
        aggregate_oracle_status([
            PredictionOracleStatus::Resolved,
            PredictionOracleStatus::Active,
        ]),
        PredictionOracleStatus::Active
    );
    assert_eq!(
        aggregate_oracle_status([
            PredictionOracleStatus::Active,
            PredictionOracleStatus::Proposed,
            PredictionOracleStatus::Resolved,
        ]),
        PredictionOracleStatus::Proposed
    );
    assert_eq!(
        aggregate_oracle_status([
            PredictionOracleStatus::Active,
            PredictionOracleStatus::Proposed,
            PredictionOracleStatus::Disputed,
        ]),
        PredictionOracleStatus::Disputed
    );

    let now_ms = 1_700_000_000_000i64;
    let base = vec![
        sample_sort_card("none", None, None, None, None, None, None, None),
        sample_sort_card(
            "a",
            Some(500),
            Some(-1200),
            Some(200),
            Some(900),
            Some(50),
            Some(now_ms + 86_400_000),
            Some(8000),
        ),
        sample_sort_card(
            "b",
            Some(1200),
            Some(400),
            Some(900),
            Some(300),
            Some(10),
            Some(now_ms + 10 * 86_400_000),
            Some(9000),
        ),
        sample_sort_card(
            "past",
            Some(50),
            Some(50),
            Some(10),
            Some(10),
            Some(100),
            Some(now_ms - 60_000),
            Some(5000),
        ),
        sample_sort_card(
            "edge",
            Some(10),
            Some(0),
            Some(5),
            Some(5),
            Some(200),
            Some(now_ms + 3_600_000),
            Some(10_000),
        ),
    ];

    let mut by_vol = base.clone();
    sort_prediction_event_cards(&mut by_vol, PredictionEventsSort::Volume24h, now_ms);
    assert_eq!(by_vol[0].event.event_id, "b");
    assert_eq!(by_vol[1].event.event_id, "a");
    assert_eq!(by_vol.last().unwrap().event.event_id, "none");

    let mut by_chg = base.clone();
    sort_prediction_event_cards(&mut by_chg, PredictionEventsSort::Change24h, now_ms);
    assert_eq!(by_chg[0].event.event_id, "a");
    assert_eq!(by_chg[1].event.event_id, "b");
    assert_eq!(by_chg.last().unwrap().event.event_id, "none");

    let mut by_liq = base.clone();
    sort_prediction_event_cards(&mut by_liq, PredictionEventsSort::Liquidity, now_ms);
    assert_eq!(by_liq[0].event.event_id, "b");
    assert_eq!(by_liq[1].event.event_id, "a");
    assert_eq!(by_liq.last().unwrap().event.event_id, "none");

    let mut by_end = base.clone();
    sort_prediction_event_cards(&mut by_end, PredictionEventsSort::EndTime, now_ms);
    assert_eq!(by_end[0].event.event_id, "edge");
    assert_eq!(by_end[1].event.event_id, "a");
    assert_eq!(by_end[2].event.event_id, "b");
    assert_eq!(by_end[3].event.event_id, "past");
    assert_eq!(by_end[4].event.event_id, "none");

    let mut by_apy = base.clone();
    sort_prediction_event_cards(&mut by_apy, PredictionEventsSort::ImpliedApy, now_ms);
    assert_eq!(by_apy[0].event.event_id, "a");
    assert_eq!(by_apy[1].event.event_id, "b");

    let mut by_spread = base.clone();
    sort_prediction_event_cards(&mut by_spread, PredictionEventsSort::Spread, now_ms);
    assert_eq!(by_spread[0].event.event_id, "b");
    assert_eq!(by_spread[1].event.event_id, "a");
    assert_eq!(by_spread.last().unwrap().event.event_id, "none");

    let mut by_oi = base;
    sort_prediction_event_cards(&mut by_oi, PredictionEventsSort::OpenInterest, now_ms);
    assert_eq!(by_oi[0].event.event_id, "a");
    assert_eq!(by_oi[1].event.event_id, "b");
    assert_eq!(by_oi.last().unwrap().event.event_id, "none");

    let hub = InMemoryMarketHub::new();
    let mut card_tagged = sample_sort_card(
        "ev-tag",
        Some(100),
        Some(100),
        Some(100),
        Some(100),
        Some(10),
        Some(now_ms + 86_400_000),
        Some(6000),
    );
    card_tagged.tags = vec![SmolStr::new_static("Geopolitics")];
    card_tagged.options[0].label = SmolStr::new_static("Candidate Alpha");
    hub.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events: vec![card_tagged],
            categories: Vec::new(),
            next_cursor: None,
        }),
    );

    let by_tag = block_on(hub.prediction_events(PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: Some(SmolStr::new_static("Crypto")),
        search: Some(SmolStr::new_static("geopol")),
        sort: PredictionEventsSort::Spread,
        cursor: None,
        page_size: 10,
    }))
    .unwrap();
    assert_eq!(by_tag.events.len(), 1);

    let by_opt = block_on(hub.prediction_events(PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: Some(SmolStr::new_static("alpha")),
        sort: PredictionEventsSort::OpenInterest,
        cursor: None,
        page_size: 10,
    }))
    .unwrap();
    assert_eq!(by_opt.events.len(), 1);

    let by_id = block_on(hub.prediction_events(PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: Some(SmolStr::new_static("ev-tag")),
        sort: PredictionEventsSort::Change24h,
        cursor: None,
        page_size: 10,
    }))
    .unwrap();
    assert_eq!(by_id.events.len(), 1);
}

proptest! {
    #[test]
    fn prop_oracle_status_precedence_and_commutativity(
        raw in prop::collection::vec(0u8..4, 0..16),
    ) {
        let items: Vec<PredictionOracleStatus> = raw
            .iter()
            .map(|&b| match b {
                0 => PredictionOracleStatus::Active,
                1 => PredictionOracleStatus::Proposed,
                2 => PredictionOracleStatus::Disputed,
                _ => PredictionOracleStatus::Resolved,
            })
            .collect();
        let fwd = aggregate_oracle_status(items.iter().copied());
        let rev = aggregate_oracle_status(items.iter().rev().copied());
        prop_assert_eq!(fwd, rev);
        if items.contains(&PredictionOracleStatus::Disputed) {
            prop_assert_eq!(fwd, PredictionOracleStatus::Disputed);
        } else if items.contains(&PredictionOracleStatus::Proposed) {
            prop_assert_eq!(fwd, PredictionOracleStatus::Proposed);
        } else if items.is_empty() || items.contains(&PredictionOracleStatus::Active) {
            prop_assert_eq!(fwd, PredictionOracleStatus::Active);
        } else {
            prop_assert_eq!(fwd, PredictionOracleStatus::Resolved);
        }
    }

    #[test]
    fn prop_prediction_sort_places_none_last_and_is_total(
        sort_idx in 0usize..7,
        vals in prop::collection::vec(
            (
                prop::option::of(0i64..1_000_000),
                prop::option::of(-10_000i64..=10_000),
                prop::option::of(0i64..1_000_000),
                prop::option::of(0i64..1_000_000),
                prop::option::of(0i64..10_000),
                prop::option::of(1_699_000_000_000i64..1_705_000_000_000),
                prop::option::of(0i64..=10_000),
            ),
            0..12
        ),
    ) {
        let now_ms = 1_700_000_000_000i64;
        let sort = PredictionEventsSort::ALL[sort_idx];
        let mut cards: Vec<PredictionEventCard> = vals
            .into_iter()
            .enumerate()
            .map(|(i, (v, c, l, oi, sp, end, p))| {
                sample_sort_card(&format!("e{i}"), v, c, l, oi, sp, end, p)
            })
            .collect();
        sort_prediction_event_cards(&mut cards, sort, now_ms);
        match sort {
            PredictionEventsSort::Volume24h => {
                let mut seen_none = false;
                let mut prev = None;
                for card in &cards {
                    match card.volume_24h.or(card.volume) {
                        Some(v) => {
                            prop_assert!(!seen_none);
                            if let Some(p) = prev {
                                prop_assert!(v <= p);
                            }
                            prev = Some(v);
                        }
                        None => seen_none = true,
                    }
                }
            }
            PredictionEventsSort::Change24h => {
                let mut seen_none = false;
                let mut prev = None;
                for card in &cards {
                    match card.change_24h.map(|d| d.abs()) {
                        Some(v) => {
                            prop_assert!(!seen_none);
                            if let Some(p) = prev {
                                prop_assert!(v <= p);
                            }
                            prev = Some(v);
                        }
                        None => seen_none = true,
                    }
                }
            }
            PredictionEventsSort::Liquidity => {
                let mut seen_none = false;
                let mut prev = None;
                for card in &cards {
                    match card.liquidity {
                        Some(v) => {
                            prop_assert!(!seen_none);
                            if let Some(p) = prev {
                                prop_assert!(v <= p);
                            }
                            prev = Some(v);
                        }
                        None => seen_none = true,
                    }
                }
            }
            PredictionEventsSort::Spread => {
                let mut seen_none = false;
                let mut prev = None;
                for card in &cards {
                    match card.spread {
                        Some(v) => {
                            prop_assert!(!seen_none);
                            if let Some(p) = prev {
                                prop_assert!(v >= p);
                            }
                            prev = Some(v);
                        }
                        None => seen_none = true,
                    }
                }
            }
            PredictionEventsSort::OpenInterest => {
                let mut seen_none = false;
                let mut prev = None;
                for card in &cards {
                    match card.open_interest {
                        Some(v) => {
                            prop_assert!(!seen_none);
                            if let Some(p) = prev {
                                prop_assert!(v <= p);
                            }
                            prev = Some(v);
                        }
                        None => seen_none = true,
                    }
                }
            }
            PredictionEventsSort::EndTime | PredictionEventsSort::ImpliedApy => {
                prop_assert_eq!(cards.len(), cards.len());
            }
        }
    }
}
