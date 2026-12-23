use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{ForceOrder, PositionSide},
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        OKX_SWAP, ScopeDescriptor, VenueId, VenueMask, VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};

use super::engine::*;
use crate::config::MinNotionalFilter;

fn dec(s: &str) -> Decimal {
    parse_decimal(s).expect("valid decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

fn perp_listing(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    settle: &str,
    status: ListingStatus,
) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(settle),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status,
        description: None,
        native_symbol: format_smolstr!("{base}{quote}"),
        price_tick: dec("0.1"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY.with(CapabilityId::ForceOrder),
    }
}

fn spot_listing(route: &VenueRoute, base: &str, quote: &str) -> ListingInfo {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: format_smolstr!("{base}{quote}"),
        price_tick: dec("0.1"),
        qty_step: dec("0.001"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY.with(CapabilityId::Tickers),
    }
}

#[test]
fn venue_mask_from_selected_and_intersects() {
    assert_eq!(effective_filter_mask(&[]), VenueMask::ALL);
    let binance_only = effective_filter_mask(&[VenueId::Binance]);
    assert!(binance_only.contains(VenueId::Binance));
    assert!(!binance_only.contains(VenueId::Okx));

    let okx_only = effective_filter_mask(&[VenueId::Okx]);
    assert!(binance_only.intersection(okx_only).is_empty());

    let both = effective_filter_mask(&[VenueId::Binance, VenueId::Okx]);
    assert!(!both.intersection(binance_only).is_empty());
    assert!(!both.intersection(okx_only).is_empty());
}

#[test]
fn reconcile_catalog_dedup_excludes_terminal_spot_and_non_force_order() {
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

    let caps_fo = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);
    let caps_no_fo = CapabilitySet::EMPTY.with(CapabilityId::Tickers);

    let scopes = vec![
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: caps_fo,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: caps_no_fo,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: caps_fo,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_perp.clone(),
            capabilities: caps_no_fo,
            has_catalog: true,
        },
    ];

    let listings = vec![
        perp_listing(&binance_perp, "ETH", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&binance_perp, "BTC", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&binance_perp, "BTC", "USDC", "USDC", ListingStatus::Trading),
        perp_listing(&binance_perp, "OLD", "USDT", "USDT", ListingStatus::Expired),
        spot_listing(&binance_spot, "ADA", "USDT"),
        perp_listing(&okx_swap, "BTC", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&okx_swap, "SOL", "USDT", "USDT", ListingStatus::Trading),
        perp_listing(&okx_swap, "DEAD", "USDT", "USDT", ListingStatus::Settled),
        perp_listing(&hl_perp, "HYPE", "USDC", "USDC", ListingStatus::Trading),
    ];

    let snapshot = CatalogSnapshot::new(1, scopes, listings);
    let b_keys = collect_perpetual_listing_keys(&snapshot, &binance_perp);
    assert_eq!(b_keys.len(), 3);
    let o_keys = collect_perpetual_listing_keys(&snapshot, &okx_swap);
    assert_eq!(o_keys.len(), 2);

    let mut engine = LiquidationsEngine::new();
    let _ = engine.reconcile_catalog(&snapshot);

    assert_eq!(
        engine.available_symbols_for_mask(VenueMask::ALL),
        vec![
            SmolStr::new_static("BTC/USDC:USDC"),
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("ETH/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ]
    );
    assert_eq!(
        engine.available_symbols_for_mask(effective_filter_mask(&[VenueId::Binance])),
        vec![
            SmolStr::new_static("BTC/USDC:USDC"),
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("ETH/USDT:USDT"),
        ]
    );
    assert_eq!(
        engine.available_symbols_for_mask(effective_filter_mask(&[VenueId::Okx])),
        vec![
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("SOL/USDT:USDT"),
        ]
    );
    assert!(
        engine
            .is_symbol_available_for_mask("BTC/USDT:USDT", effective_filter_mask(&[VenueId::Okx]))
    );
    assert!(
        !engine
            .is_symbol_available_for_mask("ETH/USDT:USDT", effective_filter_mask(&[VenueId::Okx]))
    );
    assert!(!engine.is_symbol_available_for_mask("HYPE/USDC:USDC", VenueMask::ALL));
    assert!(!engine.is_symbol_available_for_mask("OLD/USDT:USDT", VenueMask::ALL));
}

#[test]
fn prune_and_apply_filters_exact_symbol_matching() {
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let caps_fo = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);

    let mut engine = LiquidationsEngine::new();
    let mut persisted = vec![
        SmolStr::new_static("ETH/USDT:USDT"),
        SmolStr::new_static("SOL/USDT:USDT"),
    ];
    assert!(!engine.prune_symbols_for_selected_venues(&[VenueId::Okx], &mut persisted));
    assert_eq!(persisted.len(), 2);

    let snapshot = CatalogSnapshot::new(
        1,
        vec![
            ScopeDescriptor {
                route: binance_perp.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_swap.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
        ],
        vec![
            perp_listing(&binance_perp, "BTC", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&binance_perp, "BTC", "USDC", "USDC", ListingStatus::Trading),
            perp_listing(&binance_perp, "ETH", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&okx_swap, "SOL", "USDT", "USDT", ListingStatus::Trading),
        ],
    );
    let _ = engine.reconcile_catalog(&snapshot);

    assert!(engine.prune_symbols_for_selected_venues(&[VenueId::Okx], &mut persisted));
    assert_eq!(persisted, vec![SmolStr::new_static("SOL/USDT:USDT")]);

    let btc_usdt = ListingKey::new(binance_perp.clone(), "BTC/USDT:USDT");
    let btc_usdc = ListingKey::new(binance_perp, "BTC/USDC:USDC");
    let mut flash = Vec::new();
    let mut audio = Vec::new();
    let _ = engine.ingest_live_batch(
        &[
            ForceOrder {
                listing: btc_usdt.clone(),
                position_side: PositionSide::Short,
                price: dec("50000"),
                quantity: dec("1"),
                timestamp: ts(1_000),
            },
            ForceOrder {
                listing: btc_usdc,
                position_side: PositionSide::Long,
                price: dec("50000"),
                quantity: dec("2"),
                timestamp: ts(2_000),
            },
        ],
        1.0,
        &mut flash,
        &mut audio,
    );
    assert_eq!(engine.unified_rows().len(), 2);

    let filter_syms = vec![SmolStr::new_static("BTC/USDT:USDT")];
    assert!(engine.apply_filters(&[], &filter_syms, MinNotionalFilter::All));
    assert!(!engine.apply_filters(
        &[],
        &[
            SmolStr::new_static("BTC/USDT:USDT"),
            SmolStr::new_static("BTC/USDT:USDT"),
        ],
        MinNotionalFilter::All,
    ));
    assert_eq!(engine.unified_rows().len(), 1);
    assert_eq!(
        engine
            .listing(engine.unified_rows()[0].listing_id)
            .map(|l| &l.key),
        Some(&btc_usdt)
    );
}

#[test]
fn multi_venue_out_of_order_burst_preserves_exact_rolling_windows() {
    use crate::config::StatsTimeWindow;

    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let caps_fo = CapabilitySet::EMPTY.with(CapabilityId::ForceOrder);

    let snapshot = CatalogSnapshot::new(
        1,
        vec![
            ScopeDescriptor {
                route: binance_perp.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_swap.clone(),
                capabilities: caps_fo,
                has_catalog: true,
            },
        ],
        vec![
            perp_listing(&binance_perp, "BTC", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&okx_swap, "BTC", "USDT", "USDT", ListingStatus::Trading),
            perp_listing(&okx_swap, "ETH", "USDT", "USDT", ListingStatus::Trading),
        ],
    );

    let mut engine = LiquidationsEngine::new();
    let _ = engine.reconcile_catalog(&snapshot);

    let bin_btc = ListingKey::new(binance_perp, "BTC/USDT:USDT");
    let okx_btc = ListingKey::new(okx_swap.clone(), "BTC/USDT:USDT");
    let okx_eth = ListingKey::new(okx_swap, "ETH/USDT:USDT");

    let base_ts = 1_700_000_000_000_i64;
    let mut all_events: Vec<(i64, VenueId, &str, PositionSide, f64)> = Vec::new();
    let mut seed_batch = Vec::with_capacity(1_200);

    for i in 0..1_200_i64 {
        let ts_ms = base_ts + i * 3_500;
        let (key, venue, sym, price, qty, notional) = match i % 3 {
            0 => (
                &bin_btc,
                VenueId::Binance,
                "BTC/USDT:USDT",
                "50000",
                "0.2",
                10_000.0,
            ),
            1 => (
                &okx_btc,
                VenueId::Okx,
                "BTC/USDT:USDT",
                "50000",
                "0.5",
                25_000.0,
            ),
            _ => (
                &okx_eth,
                VenueId::Okx,
                "ETH/USDT:USDT",
                "2500",
                "2",
                5_000.0,
            ),
        };
        let side = if i % 2 == 0 {
            PositionSide::Short
        } else {
            PositionSide::Long
        };
        seed_batch.push(ForceOrder {
            listing: key.clone(),
            position_side: side,
            price: dec(price),
            quantity: dec(qty),
            timestamp: ts(ts_ms),
        });
        all_events.push((ts_ms, venue, sym, side, notional));
    }

    let mut flash = Vec::new();
    let mut audio = Vec::new();
    engine.ingest_live_batch(&seed_batch, 1.0, &mut flash, &mut audio);

    let latest = base_ts + 1_199 * 3_500;
    let burst_specs: &[(i64, VenueId, &str, PositionSide, &str, &str, f64)] = &[
        (
            latest + 500,
            VenueId::Binance,
            "BTC/USDT:USDT",
            PositionSide::Short,
            "50000",
            "1",
            50_000.0,
        ),
        (
            latest + 120,
            VenueId::Okx,
            "BTC/USDT:USDT",
            PositionSide::Long,
            "50000",
            "0.4",
            20_000.0,
        ),
        (
            latest - 350,
            VenueId::Okx,
            "ETH/USDT:USDT",
            PositionSide::Short,
            "2500",
            "4",
            10_000.0,
        ),
        (
            latest + 500 - 300_000,
            VenueId::Binance,
            "BTC/USDT:USDT",
            PositionSide::Long,
            "50000",
            "0.3",
            15_000.0,
        ),
        (
            latest + 500 - 300_001,
            VenueId::Okx,
            "ETH/USDT:USDT",
            PositionSide::Short,
            "2500",
            "3",
            7_500.0,
        ),
        (
            latest + 500 - 900_000,
            VenueId::Binance,
            "BTC/USDT:USDT",
            PositionSide::Short,
            "50000",
            "0.6",
            30_000.0,
        ),
        (
            latest + 500 - 900_001,
            VenueId::Okx,
            "BTC/USDT:USDT",
            PositionSide::Long,
            "50000",
            "0.8",
            40_000.0,
        ),
        (
            latest + 500 - 3_600_000,
            VenueId::Okx,
            "ETH/USDT:USDT",
            PositionSide::Long,
            "2500",
            "10",
            25_000.0,
        ),
        (
            latest + 500 - 3_600_001,
            VenueId::Binance,
            "BTC/USDT:USDT",
            PositionSide::Short,
            "50000",
            "2",
            100_000.0,
        ),
        (
            latest + 900,
            VenueId::Okx,
            "BTC/USDT:USDT",
            PositionSide::Long,
            "50000",
            "0.5",
            25_000.0,
        ),
        (
            latest + 450,
            VenueId::Binance,
            "BTC/USDT:USDT",
            PositionSide::Short,
            "50000",
            "0.25",
            12_500.0,
        ),
    ];

    let mut burst_orders = Vec::with_capacity(burst_specs.len());
    for &(ts_ms, venue, sym, side, price, qty, notional) in burst_specs {
        let key = match (venue, sym) {
            (VenueId::Binance, _) => &bin_btc,
            (VenueId::Okx, "BTC/USDT:USDT") => &okx_btc,
            _ => &okx_eth,
        };
        burst_orders.push(ForceOrder {
            listing: key.clone(),
            position_side: side,
            price: dec(price),
            quantity: dec(qty),
            timestamp: ts(ts_ms),
        });
        all_events.push((ts_ms, venue, sym, side, notional));
    }

    engine.ingest_live_batch(&burst_orders, 2.0, &mut flash, &mut audio);

    let oracle = |now_ms: i64,
                  venue_filter: Option<VenueId>,
                  sym_filter: Option<&str>,
                  min_usd: f64,
                  window: StatsTimeWindow|
     -> (f64, f64) {
        let cutoff = match window {
            StatsTimeWindow::Minute5 => Some(now_ms - 300_000),
            StatsTimeWindow::Minute15 => Some(now_ms - 900_000),
            StatsTimeWindow::Hour1 => Some(now_ms - 3_600_000),
            StatsTimeWindow::All => None,
        };
        let mut s = 0.0;
        let mut l = 0.0;
        for &(ts_ms, venue, sym, side, notional) in &all_events {
            if let Some(v) = venue_filter
                && venue != v
            {
                continue;
            }
            if let Some(sf) = sym_filter
                && sym != sf
            {
                continue;
            }
            if notional < min_usd {
                continue;
            }
            if let Some(c) = cutoff
                && ts_ms < c
            {
                continue;
            }
            match side {
                PositionSide::Short => s += notional,
                PositionSide::Long => l += notional,
            }
        }
        (s, l)
    };

    let now_after_burst = latest + 900;
    for window in [
        StatsTimeWindow::Minute5,
        StatsTimeWindow::Minute15,
        StatsTimeWindow::Hour1,
        StatsTimeWindow::All,
    ] {
        let got = engine.window_summary(window);
        let (exp_s, exp_l) = oracle(now_after_burst, None, None, 0.0, window);
        assert!(
            (got.short_usd - exp_s).abs() < 1e-3 && (got.long_usd - exp_l).abs() < 1e-3,
            "unfiltered {window:?}: got=({}, {}) exp=({exp_s}, {exp_l})",
            got.short_usd,
            got.long_usd
        );
    }

    assert!(engine.apply_filters(
        &[VenueId::Okx],
        &[SmolStr::new_static("BTC/USDT:USDT")],
        MinNotionalFilter::N10K
    ));
    for window in [
        StatsTimeWindow::Minute5,
        StatsTimeWindow::Minute15,
        StatsTimeWindow::Hour1,
        StatsTimeWindow::All,
    ] {
        let got = engine.window_summary(window);
        let (exp_s, exp_l) = oracle(
            now_after_burst,
            Some(VenueId::Okx),
            Some("BTC/USDT:USDT"),
            10_000.0,
            window,
        );
        assert!(
            (got.short_usd - exp_s).abs() < 1e-3 && (got.long_usd - exp_l).abs() < 1e-3,
            "filtered {window:?}: got=({}, {}) exp=({exp_s}, {exp_l})",
            got.short_usd,
            got.long_usd
        );
    }

    let advanced_now = now_after_burst + 600_000;
    let _ = engine.advance_stats_clock(advanced_now, StatsTimeWindow::Minute15);
    for window in [
        StatsTimeWindow::Minute5,
        StatsTimeWindow::Minute15,
        StatsTimeWindow::Hour1,
        StatsTimeWindow::All,
    ] {
        let got = engine.window_summary(window);
        let (exp_s, exp_l) = oracle(
            advanced_now,
            Some(VenueId::Okx),
            Some("BTC/USDT:USDT"),
            10_000.0,
            window,
        );
        assert!(
            (got.short_usd - exp_s).abs() < 1e-3 && (got.long_usd - exp_l).abs() < 1e-3,
            "advanced {window:?}: got=({}, {}) exp=({exp_s}, {exp_l})",
            got.short_usd,
            got.long_usd
        );
    }
}
