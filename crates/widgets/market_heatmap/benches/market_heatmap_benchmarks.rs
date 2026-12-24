use std::{hint::black_box, sync::Arc};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use data_core::{decimal::Decimal, time::UnixMillis};
use kytrix_model::calendar::MarketSessionKind;
use market_model::{
    instrument::{Instrument, ListingInfo, ListingStatus, QuantityKind},
    market::{EquitySnapshot, EquityTradeStatus, PerpMarketSnapshot, Ticker},
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, OKX_SPOT, OKX_SWAP, VenueId, VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    finance::treemap::{
        TREEMAP_GUTTER, TreemapFittedGroup, TreemapFittedTile, TreemapGroup, TreemapItem,
        TreemapLayoutRect, fit_grouped_treemap, fit_treemap_top_k,
    },
    math::{LogicalRect, px},
};
use widget_market_heatmap::{
    config::{
        AreaScaleMode, EquityColorMetric, EquityLayoutMode, EquitySizeMetric, PerpColorMetric,
        PerpSizeMetric,
    },
    model::{
        EquityBuildOptions, PerpBuildOptions, RoutePerpAnswer, RouteTickerAnswer, SpotBuildOptions,
        VenuePerpSnapshot, VenueSpotSnapshot, build_equity_scene, combine_perp_snapshots,
        combine_spot_snapshots, format_integer_grouped, parse_venue_perp_snapshot,
        parse_venue_spot_snapshot,
    },
    us_universe::{SP500_CONSTITUENTS, UsUniverseKind, us_equity_route},
};

fn build_route_answer(
    venue: VenueId,
    scope: &'static str,
    base_count: usize,
    include_usdc: bool,
    base_offset: usize,
    weight_scale: i64,
) -> RouteTickerAnswer {
    let route = VenueRoute::new_static(venue, scope);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Tickers)
        .with(CapabilityId::AllTickers);
    let quotes: &[&str] = if include_usdc {
        &["USDT", "USDC"]
    } else {
        &["USDT"]
    };
    let total = base_count * quotes.len();
    let mut listings = Vec::with_capacity(total);
    let mut tickers = Vec::with_capacity(total);
    let ts = UnixMillis::new(1_700_000_000_000).expect("ts");

    for i in 0..base_count {
        let sym_id = base_offset + i;
        let base = format_smolstr!("SYM{sym_id:04}");
        let rank = (i + 1) as i64;
        for (q_idx, &quote_str) in quotes.iter().enumerate() {
            let quote = SmolStr::new_static(quote_str);
            let instrument = Instrument::Spot {
                base: base.clone(),
                quote,
                disambiguator: None,
            };
            let key = instrument.listing_key(route.clone());
            let native_symbol = format_smolstr!("{base}{quote_str}");
            listings.push(ListingInfo {
                key: key.clone(),
                instrument,
                status: ListingStatus::Trading,
                description: None,
                native_symbol,
                price_tick: Decimal::new(1, 2),
                qty_step: Decimal::new(1, 3),
                contract_size: None,
                quantity_kind: QuantityKind::BaseUnits,
                capabilities: caps,
            });
            let open = Decimal::new(10_000 + ((i % 250) as i64) * 17, 2);
            let delta = ((i % 19) as i64) - 9;
            let last = open + Decimal::new(delta * 13, 2);
            let quote_vol = (1_000_000_000i64 * weight_scale) / (rank + (q_idx as i64) + 1);
            tickers.push(Ticker {
                listing: key,
                timestamp: ts,
                monotonic_id: Some((i * 2 + q_idx + 1) as i64),
                open,
                high: Some(last + Decimal::new(120, 2)),
                low: Some(open - Decimal::new(90, 2)),
                last,
                volume: Decimal::new(50_000 + (i as i64) * 31, 2),
                quote_volume: Some(Decimal::new(quote_vol.max(1_000), 2)),
                mark_price: None,
                index_price: None,
            });
        }
    }

    RouteTickerAnswer { listings, tickers }
}

fn build_perp_route_answer(
    venue: VenueId,
    scope: &'static str,
    base_count: usize,
    scale: u64,
    interval_hours: u8,
) -> RoutePerpAnswer {
    let route = VenueRoute::new_static(venue, scope);
    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Tickers)
        .with(CapabilityId::PerpSnapshots);
    let ts = UnixMillis::new(1_700_000_000_000).expect("ts");
    let mut listings = Vec::with_capacity(base_count);
    let mut snapshots = Vec::with_capacity(base_count);
    for i in 0..base_count {
        let base = format_smolstr!("PRP{i:04}");
        let instrument = Instrument::Perpetual {
            base: base.clone(),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        };
        let key = instrument.listing_key(route.clone());
        let open = Decimal::from(100 + (i % 60) as u64);
        let last = if i % 2 == 0 {
            open + Decimal::from(4)
        } else {
            open - Decimal::from(3)
        };
        let qvol = Decimal::from(((base_count - i) as u64) * scale * 2);
        let oi = Decimal::from(((base_count - i) as u64) * scale);
        listings.push(ListingInfo {
            key: key.clone(),
            instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("{base}USDT"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 3),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });
        snapshots.push(PerpMarketSnapshot {
            listing: key,
            timestamp: ts,
            open,
            high: None,
            low: None,
            last,
            volume: Decimal::from(1_000),
            quote_volume: Some(qvol),
            mark_price: Some(last),
            index_price: Some(last),
            funding_rate: Some(Decimal::new(((i as i64) % 15) - 5, 5)),
            funding_interval_hours: Some(interval_hours),
            next_funding_time: None,
            open_interest: None,
            open_interest_notional: Some(oi),
        });
    }
    RoutePerpAnswer {
        listings,
        snapshots,
    }
}

fn build_sp500_snapshots() -> Vec<EquitySnapshot> {
    let route = us_equity_route();
    let ts = UnixMillis::new(1_735_689_600_000).expect("ts");
    SP500_CONSTITUENTS
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let instrument = Instrument::Spot {
                base: SmolStr::new_static(c.symbol),
                quote: SmolStr::new_static("USD"),
                disambiguator: None,
            };
            let prev = Decimal::from(100 + (i % 200) as u64);
            let delta = ((i as i64) % 11) - 5;
            let last = (prev + Decimal::from(delta)).max(Decimal::ONE);
            let rank = (SP500_CONSTITUENTS.len() - i) as u64;
            EquitySnapshot {
                listing: instrument.listing_key(route.clone()),
                timestamp: ts,
                last,
                prev_close: Some(prev),
                open: Some(prev),
                high: None,
                low: None,
                volume: Decimal::from(rank * 50_000),
                turnover: Some(Decimal::from(rank * 15_000_000)),
                change_pct: None,
                market_cap: Some(Decimal::from(rank * 6_000_000_000)),
                volume_ratio: Some(Decimal::new(80 + ((i % 200) as i64), 2)),
                turnover_rate: None,
                trade_status: EquityTradeStatus::Normal,
                pre_market: None,
                post_market: None,
                overnight: None,
            }
        })
        .collect()
}

fn bench_market_heatmap(c: &mut Criterion) {
    let mut g = c.benchmark_group("market_heatmap");

    let answers_2000 = vec![build_route_answer(
        VenueId::Binance,
        BINANCE_SPOT,
        1_000,
        true,
        0,
        10,
    )];
    g.bench_function("parse_spot_2000_tickers", |b| {
        b.iter_batched(
            || answers_2000.clone(),
            |answers| {
                let snap =
                    parse_venue_spot_snapshot(VenueId::Binance, black_box(answers)).expect("snap");
                black_box(snap.entries.len())
            },
            BatchSize::SmallInput,
        );
    });

    let snapshots_3venues: Vec<Arc<VenueSpotSnapshot>> = vec![
        Arc::new(
            parse_venue_spot_snapshot(
                VenueId::Binance,
                vec![build_route_answer(
                    VenueId::Binance,
                    BINANCE_SPOT,
                    1_500,
                    true,
                    0,
                    12,
                )],
            )
            .expect("binance"),
        ),
        Arc::new(
            parse_venue_spot_snapshot(
                VenueId::Okx,
                vec![build_route_answer(
                    VenueId::Okx,
                    OKX_SPOT,
                    1_500,
                    true,
                    250,
                    8,
                )],
            )
            .expect("okx"),
        ),
        Arc::new(
            parse_venue_spot_snapshot(
                VenueId::Hyperliquid,
                vec![build_route_answer(
                    VenueId::Hyperliquid,
                    HYPERLIQUID_CORE_SPOT,
                    1_500,
                    false,
                    500,
                    5,
                )],
            )
            .expect("hyperliquid"),
        ),
    ];
    let selected_venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
    let opts = SpotBuildOptions {
        tile_limit: 50,
        area_scale: AreaScaleMode::Linear,
        exclude_stablecoins: true,
        exclude_majors: false,
    };
    g.bench_function("combine_spot_3venues_1500_bases", |b| {
        b.iter(|| {
            let scene = combine_spot_snapshots(
                black_box(&selected_venues),
                black_box(&snapshots_3venues),
                opts,
            )
            .expect("combine");
            black_box(scene.tiles.len())
        });
    });

    let perp_answers_600 = vec![build_perp_route_answer(
        VenueId::Binance,
        BINANCE_USD_M_PERP,
        600,
        1_000,
        8,
    )];
    g.bench_function("parse_perp_600_snapshots", |b| {
        b.iter_batched(
            || perp_answers_600.clone(),
            |answers| {
                let snap =
                    parse_venue_perp_snapshot(VenueId::Binance, black_box(answers)).expect("perp");
                black_box(snap.entries.len())
            },
            BatchSize::SmallInput,
        );
    });

    let perp_snaps_3venues: Vec<Arc<VenuePerpSnapshot>> = vec![
        Arc::new(
            parse_venue_perp_snapshot(
                VenueId::Binance,
                vec![build_perp_route_answer(
                    VenueId::Binance,
                    BINANCE_USD_M_PERP,
                    600,
                    1_000,
                    8,
                )],
            )
            .expect("perp b"),
        ),
        Arc::new(
            parse_venue_perp_snapshot(
                VenueId::Okx,
                vec![build_perp_route_answer(VenueId::Okx, OKX_SWAP, 600, 700, 8)],
            )
            .expect("perp o"),
        ),
        Arc::new(
            parse_venue_perp_snapshot(
                VenueId::Hyperliquid,
                vec![build_perp_route_answer(
                    VenueId::Hyperliquid,
                    HYPERLIQUID_CORE_PERP,
                    600,
                    500,
                    1,
                )],
            )
            .expect("perp h"),
        ),
    ];
    let perp_opts = PerpBuildOptions {
        size_metric: PerpSizeMetric::OpenInterest,
        color_metric: PerpColorMetric::FundingApr,
        tile_limit: 50,
        area_scale: AreaScaleMode::Balanced,
        exclude_stablecoins: true,
        exclude_majors: false,
    };
    g.bench_function("combine_perp_3venues_600_bases", |b| {
        b.iter(|| {
            let scene = combine_perp_snapshots(
                black_box(&selected_venues),
                black_box(&perp_snaps_3venues),
                perp_opts,
            )
            .expect("combine perps");
            black_box(scene.tiles.len())
        });
    });

    let sp500_snaps = build_sp500_snapshots();
    let eq_opts = EquityBuildOptions {
        universe: UsUniverseKind::Sp500,
        size_metric: EquitySizeMetric::MarketCap,
        color_metric: EquityColorMetric::Change1d,
        layout_mode: EquityLayoutMode::Sector,
        active_sector: None,
        tile_limit: 100,
        area_scale: AreaScaleMode::Balanced,
        session: MarketSessionKind::Open,
    };
    g.bench_function("build_us_sp500_sectors_top100", |b| {
        b.iter(|| {
            let scene = build_equity_scene(black_box(&sp500_snaps), eq_opts);
            black_box((scene.tiles.len(), scene.groups.len()))
        });
    });

    let sp500_scene = build_equity_scene(&sp500_snaps, eq_opts);
    let sp500_items: Vec<TreemapItem> = sp500_scene
        .tiles
        .iter()
        .map(|tile| TreemapItem {
            id: tile.id.clone(),
            title: tile.title.clone(),
            subtitle: tile.subtitle.clone(),
            detail: tile.detail.clone(),
            weight: tile.weight,
            color: tile.color,
            highlighted: false,
            dimmed: false,
        })
        .collect();
    let sp500_groups: Vec<TreemapGroup> = sp500_scene
        .groups
        .iter()
        .map(|gm| TreemapGroup {
            id: SmolStr::new_static(gm.group_id.id()),
            title: SmolStr::new_static(gm.group_id.id()),
            meta: gm.meta_label.clone(),
            color: gm.color,
            weight: gm.weight,
            items_range: gm.items_range.clone(),
        })
        .collect();
    let grouped_bounds = LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(720.0));
    let mut fitted_groups: Vec<TreemapFittedGroup> = Vec::with_capacity(16);
    let mut fitted_eq_tiles: Vec<TreemapFittedTile> = Vec::with_capacity(100);
    g.bench_function("fit_grouped_us_sp500_top100", |b| {
        b.iter(|| {
            fit_grouped_treemap(
                black_box(&sp500_items),
                black_box(&sp500_groups),
                black_box(grouped_bounds),
                100,
                &mut fitted_groups,
                &mut fitted_eq_tiles,
            );
            black_box((fitted_groups.len(), fitted_eq_tiles.len()))
        });
    });

    let combined_scene =
        combine_spot_snapshots(&selected_venues, &snapshots_3venues, opts).expect("combine");
    let treemap_items: Vec<TreemapItem> = combined_scene
        .tiles
        .iter()
        .map(|tile| TreemapItem {
            id: tile.id.clone(),
            title: tile.title.clone(),
            subtitle: tile.subtitle.clone(),
            detail: tile.detail.clone(),
            weight: tile.weight,
            color: tile.color,
            highlighted: false,
            dimmed: false,
        })
        .collect();
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(800.0), px(520.0));
    let mut scratch: Vec<TreemapLayoutRect> = Vec::with_capacity(50);
    let mut fitted: Vec<TreemapFittedTile> = Vec::with_capacity(50);
    fit_treemap_top_k(
        &treemap_items,
        bounds,
        TREEMAP_GUTTER,
        50,
        &mut scratch,
        &mut fitted,
    );
    g.bench_function("squarified_top50_fit", |b| {
        b.iter(|| {
            fit_treemap_top_k(
                black_box(&treemap_items),
                black_box(bounds),
                TREEMAP_GUTTER,
                50,
                &mut scratch,
                &mut fitted,
            );
            black_box(fitted.len())
        });
    });

    let sample_decimals: Vec<Decimal> = (0..10_000i64)
        .map(|i| Decimal::new(1_234_567_890 + i * 97_531, 2))
        .collect();
    g.bench_function("format_integer_grouped_10k", |b| {
        b.iter(|| {
            let mut acc = 0usize;
            for &val in &sample_decimals {
                acc += format_integer_grouped(black_box(val)).len();
            }
            black_box(acc)
        });
    });

    g.finish();
}

criterion_group!(benches, bench_market_heatmap);
criterion_main!(benches);
