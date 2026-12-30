use std::{sync::Arc, time::Duration};

use data_core::decimal::{Decimal, parse_decimal};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::calendar::MarketSessionKind;
use market_model::{
    error::MarketError,
    instrument::ListingStatus,
    ports::CatalogReader,
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, OKX_SPOT, OKX_SWAP, VenueId, VenueRoute,
    },
};
use proptest::prelude::*;
use ui::{
    controls::{icon::IconName, treemap::TreemapColorValue},
    math::{LogicalSize, px},
};
use widget::{
    contract::Widget,
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory},
    persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
    services::LanguageState,
};
use widget_market_heatmap::{
    config::{
        AreaScaleMode, EquityColorMetric, EquityLayoutMode, EquitySizeMetric, MarketHeatmapConfig,
        MarketHeatmapTab, PerpColorMetric, PerpSizeMetric, PerpsTabConfig, RefreshCadence,
        SpotTabConfig, TileLimit, UsStocksTabConfig,
    },
    model::{
        DEFAULT_ATTEMPT_TIMEOUT, EQUITY_CHANGE_CLAMP_PCT, EQUITY_RVOL_CLAMP, EquityBuildOptions,
        HeatmapColorScale, HeatmapTiming, MAX_TICKERS_PER_ROUTE, MarketBreadth, MarketHeatmapError,
        PERP_FUNDING_CLAMP_APR_PCT, PerpBuildOptions, RoutePerpAnswer, RouteTickerAnswer,
        SpotBuildOptions, TilePayload, build_equity_scene, combine_perp_snapshots,
        combine_spot_snapshots, format_compact_notional, format_countdown, format_funding_apr,
        format_funding_detail, format_integer_grouped, format_price_usd, format_rvol,
        format_signed_pct, format_usd_compact, funding_apr_from_rate, is_canonical_perp_route,
        is_major_base, is_stablecoin_base, is_us_equity_loaded, matches_search_query,
        parse_venue_perp_snapshot, parse_venue_spot_snapshot, perp_readable_venues, perp_routes_of,
        spot_readable_venues, spot_routes_of, venue_brand_icon,
    },
    us_universe::{UsGroupId, UsUniverseKind, us_equity_route},
    widget::MarketHeatmapWidget,
};

use crate::common::{
    FakeHeatmapRig, HIP3_SCOPE, make_equity_snap, make_ext_quote, make_perp_snap, make_ticker,
    make_ticker_dec, perp_entry, spot_entry, us_equity_entry,
};

const STABLECOIN_BASES: [&str; 19] = [
    "USDT", "USDC", "FDUSD", "USD", "USD1", "USDS", "USDE", "DAI", "TUSD", "PYUSD", "RLUSD",
    "USDP", "BUSD", "USDG", "BFUSD", "XUSD", "U", "EUR", "EURI",
];

#[test]
fn config_roundtrip_normalize_timing_and_descriptor_metadata() {
    assert_eq!(
        MarketHeatmapConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    assert_eq!(
        MarketHeatmapWidget::DESCRIPTOR.id.as_str(),
        "kytrix.market_heatmap"
    );
    assert_eq!(
        MarketHeatmapWidget::DESCRIPTOR.display_name_key,
        "widget.names.market_heatmap"
    );
    assert_eq!(
        MarketHeatmapWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.market_heatmap")
    );
    assert_eq!(
        MarketHeatmapWidget::DESCRIPTOR.category,
        WidgetCategory::Market
    );
    assert_eq!(MarketHeatmapWidget::DESCRIPTOR.icon, IconName::Grid);
    assert_eq!(
        MarketHeatmapWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::PublishOnly(InstrumentCapabilitySpec::new(CapabilityId::Tickers))
    );
    assert_eq!(
        MarketHeatmapWidget::DESCRIPTOR.min_size,
        LogicalSize::new(px(320.0), px(200.0))
    );
    assert_eq!(DEFAULT_ATTEMPT_TIMEOUT, Duration::from_secs(15));
    assert_eq!(MAX_TICKERS_PER_ROUTE, 10_000);

    let default_cfg: MarketHeatmapConfig = serde_json::from_str("{}").expect("empty json");
    assert_eq!(default_cfg.active_tab, MarketHeatmapTab::Spot);
    assert_eq!(default_cfg.area_scale, AreaScaleMode::Linear);
    assert_eq!(default_cfg.tile_limit, TileLimit::Top50);
    assert_eq!(default_cfg.refresh_cadence, RefreshCadence::OneMin);
    assert!(default_cfg.spot.exclude_stablecoins);
    assert!(!default_cfg.spot.exclude_majors);
    assert!(default_cfg.perps.exclude_stablecoins);
    assert!(!default_cfg.perps.exclude_majors);
    assert_eq!(default_cfg.us_stocks.universe, UsUniverseKind::Sp500);
    assert_eq!(default_cfg.us_stocks.layout_mode, EquityLayoutMode::Sector);

    let mut custom = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Perps,
        area_scale: AreaScaleMode::Balanced,
        tile_limit: TileLimit::Top100,
        refresh_cadence: RefreshCadence::FiveMin,
        spot: SpotTabConfig {
            venues: vec![VenueId::Okx, VenueId::Binance, VenueId::Okx],
            exclude_stablecoins: false,
            exclude_majors: true,
        },
        perps: PerpsTabConfig {
            venues: vec![VenueId::Hyperliquid, VenueId::Binance, VenueId::Hyperliquid],
            size_metric: PerpSizeMetric::OpenInterest,
            color_metric: PerpColorMetric::FundingApr,
            exclude_stablecoins: false,
            exclude_majors: true,
        },
        us_stocks: UsStocksTabConfig {
            universe: UsUniverseKind::TopEtfs,
            size_metric: EquitySizeMetric::MarketCap,
            color_metric: EquityColorMetric::ExtendedHours,
            layout_mode: EquityLayoutMode::Flat,
        },
    };
    custom.normalize();
    assert_eq!(custom.spot.venues, vec![VenueId::Binance, VenueId::Okx]);
    assert_eq!(
        custom.perps.venues,
        vec![VenueId::Binance, VenueId::Hyperliquid]
    );

    let encoded = VersionedWidgetConfig::encode(&custom).expect("encode");
    assert_eq!(encoded.decode::<MarketHeatmapConfig>(), Some(custom));

    assert_eq!(
        HeatmapTiming::default().effective_refresh_interval(RefreshCadence::OneMin),
        Duration::from_secs(60)
    );
    assert_eq!(
        HeatmapTiming::default().effective_refresh_interval(RefreshCadence::FiveMin),
        Duration::from_secs(300)
    );
    assert_eq!(
        HeatmapTiming::default().effective_refresh_interval(RefreshCadence::TenMin),
        Duration::from_secs(600)
    );
    assert_eq!(
        HeatmapTiming {
            refresh_interval_override: Some(Duration::ZERO),
            attempt_timeout: Duration::from_secs(1),
        }
        .effective_refresh_interval(RefreshCadence::TenMin),
        Duration::from_millis(1)
    );

    for tab in MarketHeatmapTab::ALL {
        assert_eq!(MarketHeatmapTab::from_index(tab.index()), tab);
    }
    for mode in AreaScaleMode::ALL {
        assert_eq!(AreaScaleMode::from_index(mode.index()), mode);
    }
    for lim in TileLimit::ALL {
        assert_eq!(TileLimit::from_index(lim.index()), lim);
    }
    for cad in RefreshCadence::ALL {
        assert_eq!(RefreshCadence::from_index(cad.index()), cad);
    }
    for m in PerpSizeMetric::ALL {
        assert_eq!(PerpSizeMetric::from_index(m.index()), m);
    }
    for m in PerpColorMetric::ALL {
        assert_eq!(PerpColorMetric::from_index(m.index()), m);
    }
    for m in EquitySizeMetric::ALL {
        assert_eq!(EquitySizeMetric::from_index(m.index()), m);
    }
    for m in EquityColorMetric::ALL {
        assert_eq!(EquityColorMetric::from_index(m.index()), m);
    }
    for m in EquityLayoutMode::ALL {
        assert_eq!(EquityLayoutMode::from_index(m.index()), m);
    }
}

#[test]
fn spot_multi_venue_usdt_usdc_aggregation_dedup_weighted_change_filters_and_primary_key() {
    let rig = FakeHeatmapRig::new();
    let mut b_listings = Vec::new();
    let mut b_tickers = Vec::new();

    for code in STABLECOIN_BASES {
        assert!(is_stablecoin_base(code), "{code} must be a stablecoin");
        let e = spot_entry(&rig.binance_spot, code, "USDT", &format!("{code}USDT"));
        b_tickers.push(make_ticker(e.key.clone(), "1", "1", "999999999"));
        b_listings.push(e);
    }
    assert!(!is_stablecoin_base("BTC"));
    assert!(is_major_base("BTC"));
    assert!(is_major_base("ETH"));
    assert!(!is_major_base("SOL"));

    let btc_b_usdt = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let btc_b_usdc = spot_entry(&rig.binance_spot, "BTC", "USDC", "BTCUSDC");
    let btc_b_fdusd = spot_entry(&rig.binance_spot, "BTC", "FDUSD", "BTCFDUSD");
    let eth_b_btc = spot_entry(&rig.binance_spot, "ETH", "BTC", "ETHBTC");
    let mut delisted = spot_entry(&rig.binance_spot, "DEAD", "USDT", "DEADUSDT");
    delisted.status = ListingStatus::Settled;

    let sol_b_usdt = spot_entry(&rig.binance_spot, "SOL", "USDT", "SOLUSDT");
    let sol_b_usdc = spot_entry(&rig.binance_spot, "SOL", "USDC", "SOLUSDC");
    let eth_b_usdt = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let flat_b_usdt = spot_entry(&rig.binance_spot, "FLAT", "USDT", "FLATUSDT");

    b_tickers.extend([
        make_ticker_dec(
            btc_b_usdt.key.clone(),
            Some(1),
            Decimal::from(100),
            Decimal::from(90),
            Some(Decimal::from(999)),
        ),
        make_ticker_dec(
            btc_b_usdt.key.clone(),
            Some(2),
            Decimal::from(100),
            Decimal::from(110),
            Some(Decimal::from(300)),
        ),
        make_ticker_dec(
            btc_b_usdc.key.clone(),
            Some(1),
            Decimal::from(100),
            Decimal::from(102),
            Some(Decimal::from(100)),
        ),
        make_ticker(btc_b_fdusd.key.clone(), "100", "200", "999999"),
        make_ticker(eth_b_btc.key.clone(), "1", "2", "999999"),
        make_ticker(delisted.key.clone(), "100", "150", "999999"),
        make_ticker(sol_b_usdt.key.clone(), "100", "95", "100"),
        make_ticker(sol_b_usdc.key.clone(), "100", "95", "400"),
        make_ticker(eth_b_usdt.key.clone(), "100", "94", "600"),
        make_ticker(flat_b_usdt.key.clone(), "100", "100", "50"),
        make_ticker_dec(
            flat_b_usdt.key.clone(),
            Some(0),
            Decimal::from(100),
            Decimal::from(150),
            Some(Decimal::from(-10)),
        ),
    ]);
    b_listings.extend([
        btc_b_usdt,
        btc_b_usdc,
        btc_b_fdusd,
        eth_b_btc,
        delisted,
        sol_b_usdt,
        sol_b_usdc.clone(),
        eth_b_usdt,
        flat_b_usdt,
    ]);

    let btc_o_usdt = spot_entry(&rig.okx_spot, "BTC", "USDT", "BTC-USDT");
    let sol_o_usdt = spot_entry(&rig.okx_spot, "SOL", "USDT", "SOL-USDT");
    let btc_h_usdc = spot_entry(&rig.hl_spot, "BTC", "USDC", "BTCUSDC");

    let snap_b = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer {
                listings: b_listings,
                tickers: b_tickers,
            }],
        )
        .expect("parse binance spot"),
    );
    let snap_o = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![RouteTickerAnswer {
                listings: vec![btc_o_usdt.clone(), sol_o_usdt.clone()],
                tickers: vec![
                    make_ticker(btc_o_usdt.key.clone(), "100", "106", "500"),
                    make_ticker(sol_o_usdt.key, "100", "95", "200"),
                ],
            }],
        )
        .expect("parse okx spot"),
    );
    let snap_h = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Hyperliquid,
            vec![RouteTickerAnswer {
                listings: vec![btc_h_usdc.clone()],
                tickers: vec![make_ticker(btc_h_usdc.key, "100", "100", "100")],
            }],
        )
        .expect("parse hl spot"),
    );

    let venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
    let snaps = [
        Arc::clone(&snap_b),
        Arc::clone(&snap_o),
        Arc::clone(&snap_h),
    ];

    let scene = combine_spot_snapshots(
        &venues,
        &snaps,
        SpotBuildOptions {
            tile_limit: TileLimit::Top50.count(),
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("combine spot");

    let syms: Vec<&str> = scene.tiles.iter().map(|t| t.symbol.as_str()).collect();
    assert_eq!(syms, vec!["BTC", "SOL", "ETH", "FLAT"]);
    assert_eq!(
        scene.breadth,
        MarketBreadth {
            up: 1,
            flat: 1,
            down: 2
        }
    );
    assert_eq!(scene.breadth.total(), 4);
    assert!((scene.breadth.up_ratio() - (1.0 / 3.0)).abs() < 1e-5);
    assert_eq!(scene.color_scale, HeatmapColorScale::MarketDelta);

    let btc = &scene.tiles[0];
    assert_eq!(btc.primary_listing, btc_o_usdt.key);
    let TilePayload::Spot(btc_data) = &btc.payload else {
        panic!("expected spot payload");
    };
    assert_eq!(btc_data.total_notional, Decimal::from(1000));
    let expected_btc_pct = (300.0 * 10.0 + 100.0 * 2.0 + 500.0 * 6.0 + 100.0 * 0.0) / 1000.0;
    assert!((btc_data.change_24h_pct.expect("pct") - expected_btc_pct).abs() < 1e-9);
    assert_eq!(btc_data.venues.len(), 3);
    assert_eq!(btc_data.venues[0].venue, VenueId::Okx);
    assert_eq!(btc_data.venues[0].subtotal, Decimal::from(500));
    assert_eq!(btc_data.venues[1].venue, VenueId::Binance);
    assert_eq!(btc_data.venues[1].usdt_notional, Some(Decimal::from(300)));
    assert_eq!(btc_data.venues[1].usdc_notional, Some(Decimal::from(100)));
    assert_eq!(btc_data.venues[2].venue, VenueId::Hyperliquid);
    assert_eq!(btc_data.venues[2].subtotal, Decimal::from(100));

    let sol = &scene.tiles[1];
    assert_eq!(sol.primary_listing, sol_b_usdc.key);

    let no_majors = combine_spot_snapshots(
        &venues,
        &snaps,
        SpotBuildOptions {
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: true,
        },
    )
    .expect("exclude majors");
    let no_major_syms: Vec<&str> = no_majors.tiles.iter().map(|t| t.symbol.as_str()).collect();
    assert_eq!(no_major_syms, vec!["SOL", "FLAT"]);

    let with_stables = combine_spot_snapshots(
        &venues,
        &snaps,
        SpotBuildOptions {
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: false,
            exclude_majors: false,
        },
    )
    .expect("include stablecoins");
    assert!(with_stables.tiles.iter().any(|t| t.symbol == "USDC"));
    assert!(with_stables.tiles.iter().any(|t| t.symbol == "DAI"));

    let empty_base = spot_entry(&rig.binance_spot, "", "USDT", "BADUSDT");
    let err = parse_venue_spot_snapshot(
        VenueId::Binance,
        vec![RouteTickerAnswer {
            listings: vec![empty_base],
            tickers: Vec::new(),
        }],
    )
    .expect_err("empty base must fail");
    assert!(matches!(err, MarketHeatmapError::AssetNotNamed { .. }));

    let ov_a = spot_entry(&rig.binance_spot, "OVER", "USDT", "OVERUSDT");
    let ov_b = spot_entry(&rig.okx_spot, "OVER", "USDT", "OVER-USDT");
    let s1 = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer {
                listings: vec![ov_a.clone()],
                tickers: vec![make_ticker_dec(
                    ov_a.key,
                    Some(1),
                    Decimal::ONE,
                    Decimal::ONE,
                    Some(Decimal::MAX),
                )],
            }],
        )
        .expect("s1"),
    );
    let s2 = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![RouteTickerAnswer {
                listings: vec![ov_b.clone()],
                tickers: vec![make_ticker_dec(
                    ov_b.key,
                    Some(1),
                    Decimal::ONE,
                    Decimal::ONE,
                    Some(Decimal::ONE),
                )],
            }],
        )
        .expect("s2"),
    );
    let ov_err = combine_spot_snapshots(
        &[VenueId::Binance, VenueId::Okx],
        &[s1, s2],
        SpotBuildOptions {
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect_err("overflow must error");
    assert!(matches!(
        ov_err,
        MarketHeatmapError::NotionalOverflow { .. }
    ));
}

#[test]
fn spot_area_scale_modes_and_tile_limit_caps() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let mut listings = Vec::with_capacity(120);
    let mut tickers = Vec::with_capacity(120);
    for i in 0..120usize {
        let base = format!("TK{i:03}");
        let info = spot_entry(&route, &base, "USDT", &format!("{base}USDT"));
        let vol = Decimal::from((120 - i) as u64 * 100);
        tickers.push(make_ticker_dec(
            info.key.clone(),
            Some(1),
            Decimal::from(100),
            Decimal::from(102),
            Some(vol),
        ));
        listings.push(info);
    }
    let snap = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![RouteTickerAnswer { listings, tickers }],
        )
        .expect("parse"),
    );

    for lim in [TileLimit::Top30, TileLimit::Top50, TileLimit::Top100] {
        let scene = combine_spot_snapshots(
            &[VenueId::Binance],
            &[Arc::clone(&snap)],
            SpotBuildOptions {
                tile_limit: lim.count(),
                area_scale: AreaScaleMode::Linear,
                exclude_stablecoins: true,
                exclude_majors: false,
            },
        )
        .expect("combine");
        assert_eq!(scene.tiles.len(), lim.count());
        assert_eq!(scene.tiles[0].symbol, "TK000");
        assert_eq!(
            scene.tiles[lim.count() - 1].symbol.as_str(),
            format!("TK{:03}", lim.count() - 1)
        );
    }

    let linear = combine_spot_snapshots(
        &[VenueId::Binance],
        &[Arc::clone(&snap)],
        SpotBuildOptions {
            tile_limit: 30,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("linear");
    let balanced = combine_spot_snapshots(
        &[VenueId::Binance],
        &[Arc::clone(&snap)],
        SpotBuildOptions {
            tile_limit: 30,
            area_scale: AreaScaleMode::Balanced,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("balanced");
    let equal = combine_spot_snapshots(
        &[VenueId::Binance],
        &[Arc::clone(&snap)],
        SpotBuildOptions {
            tile_limit: 30,
            area_scale: AreaScaleMode::Equal,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("equal");

    let ratio_lin = linear.tiles[29].weight / linear.tiles[0].weight;
    let ratio_bal = balanced.tiles[29].weight / balanced.tiles[0].weight;
    assert!((ratio_bal - ratio_lin.sqrt()).abs() < 1e-6);
    assert!(balanced.tiles[29].weight > linear.tiles[29].weight);
    for tile in equal.tiles.iter() {
        assert!((tile.weight - 1.0).abs() < 1e-9);
    }

    assert_eq!(AreaScaleMode::Linear.transform_weight(f64::NAN), 0.0);
    assert_eq!(AreaScaleMode::Balanced.transform_weight(f64::INFINITY), 0.0);
    assert_eq!(AreaScaleMode::Equal.transform_weight(-1.0), 0.0);
    assert_eq!(AreaScaleMode::Equal.transform_weight(0.0), 0.0);
}

#[test]
fn perps_canonical_routes_reject_hip3_metrics_funding_apr_and_guards() {
    assert!(is_canonical_perp_route(&VenueRoute::new_static(
        VenueId::Binance,
        BINANCE_USD_M_PERP,
    )));
    assert!(is_canonical_perp_route(&VenueRoute::new_static(
        VenueId::Okx,
        OKX_SWAP,
    )));
    assert!(is_canonical_perp_route(&VenueRoute::new_static(
        VenueId::Hyperliquid,
        HYPERLIQUID_CORE_PERP,
    )));
    assert!(!is_canonical_perp_route(&VenueRoute::new_static(
        VenueId::Hyperliquid,
        HIP3_SCOPE,
    )));
    assert!(!is_canonical_perp_route(&VenueRoute::new(
        VenueId::Hyperliquid,
        "perp-dex/hlp",
    )));
    assert!(!is_canonical_perp_route(&VenueRoute::new_static(
        VenueId::Binance,
        BINANCE_SPOT,
    )));

    let rig = FakeHeatmapRig::new();
    let b_spot = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let b_perp = perp_entry(&rig.binance_perp, "BTC", "USDT", "USDT", "BTCUSDT");
    let o_perp = perp_entry(&rig.okx_swap, "BTC", "USDT", "USDT", "BTC-USDT-SWAP");
    let h_perp = perp_entry(&rig.hl_perp, "BTC", "USD", "USDC", "BTC-PERP");
    let hip3 = perp_entry(&rig.hl_hip3, "HIP3ONLY", "USD", "USDC", "HIP3ONLY-PERP");

    rig.load_binance(vec![b_spot], vec![b_perp.clone()]);
    rig.load_okx(Vec::new(), vec![o_perp.clone()]);
    rig.load_hyperliquid_with_hip3(Vec::new(), vec![h_perp.clone()], vec![hip3]);

    let cat = rig.snapshot();
    assert_eq!(spot_readable_venues(&cat), vec![VenueId::Binance]);
    assert_eq!(
        spot_routes_of(&cat, VenueId::Binance),
        vec![rig.binance_spot.clone()]
    );
    assert_eq!(
        perp_readable_venues(&cat),
        vec![VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid]
    );
    let hl_routes = perp_routes_of(&cat, VenueId::Hyperliquid);
    assert_eq!(hl_routes, vec![rig.hl_perp.clone()]);
    assert!(!hl_routes.contains(&rig.hl_hip3));
    assert!(!is_us_equity_loaded(&cat));

    let r_1bp = parse_decimal("0.0001").expect("1bp");
    let apr_8h = funding_apr_from_rate(r_1bp, Some(8)).expect("8h");
    let apr_4h = funding_apr_from_rate(r_1bp, Some(4)).expect("4h");
    let apr_1h = funding_apr_from_rate(r_1bp, Some(1)).expect("1h");
    let apr_0h = funding_apr_from_rate(r_1bp, Some(0)).expect("0h fallback");
    let apr_none = funding_apr_from_rate(r_1bp, None).expect("none fallback");

    assert!((apr_8h - 10.95).abs() < 1e-6);
    assert!((apr_4h - 21.90).abs() < 1e-6);
    assert!((apr_1h - 87.60).abs() < 1e-6);
    assert!((apr_0h - apr_8h).abs() < 1e-9);
    assert!((apr_none - apr_8h).abs() < 1e-9);

    assert_eq!(
        TreemapColorValue::diverging(f64::NAN, PERP_FUNDING_CLAMP_APR_PCT),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::diverging(f64::INFINITY, PERP_FUNDING_CLAMP_APR_PCT),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::diverging(10.0, 0.0),
        TreemapColorValue::Neutral
    );
    assert_eq!(format_funding_apr(Some(f64::NAN)), "--");
    assert_eq!(format_funding_apr(Some(f64::INFINITY)), "--");

    let b_eth = perp_entry(&rig.binance_perp, "ETH", "USDT", "USDT", "ETHUSDT");
    let o_eth = perp_entry(&rig.okx_swap, "ETH", "USDT", "USDT", "ETH-USDT-SWAP");
    let h_eth = perp_entry(&rig.hl_perp, "ETH", "USD", "USDC", "ETH-PERP");

    let mut b_eth_fallback_oi = make_perp_snap(
        b_eth.key.clone(),
        "100",
        "102",
        Some("2000"),
        None,
        Some("0.0001"),
        Some(4),
    );
    b_eth_fallback_oi.open_interest = Some(Decimal::from(50));
    b_eth_fallback_oi.mark_price = Some(Decimal::from(100));

    let snap_b = Arc::new(
        parse_venue_perp_snapshot(
            VenueId::Binance,
            vec![RoutePerpAnswer {
                listings: vec![b_perp.clone(), b_eth],
                snapshots: vec![
                    make_perp_snap(
                        b_perp.key.clone(),
                        "100",
                        "105",
                        Some("5000"),
                        Some("1000"),
                        Some("0.0001"),
                        Some(8),
                    ),
                    b_eth_fallback_oi,
                ],
            }],
        )
        .expect("b perp"),
    );
    let snap_o = Arc::new(
        parse_venue_perp_snapshot(
            VenueId::Okx,
            vec![RoutePerpAnswer {
                listings: vec![o_perp.clone(), o_eth.clone()],
                snapshots: vec![
                    make_perp_snap(
                        o_perp.key.clone(),
                        "100",
                        "103",
                        Some("2000"),
                        Some("3000"),
                        Some("0.0002"),
                        Some(8),
                    ),
                    make_perp_snap(
                        o_eth.key,
                        "100",
                        "96",
                        Some("1000"),
                        Some("4000"),
                        Some("-0.0001"),
                        Some(8),
                    ),
                ],
            }],
        )
        .expect("o perp"),
    );
    let snap_h = Arc::new(
        parse_venue_perp_snapshot(
            VenueId::Hyperliquid,
            vec![RoutePerpAnswer {
                listings: vec![h_perp.clone(), h_eth.clone()],
                snapshots: vec![
                    make_perp_snap(
                        h_perp.key,
                        "100",
                        "104",
                        Some("1000"),
                        Some("1000"),
                        Some("0.00005"),
                        Some(1),
                    ),
                    make_perp_snap(
                        h_eth.key,
                        "100",
                        "98",
                        Some("500"),
                        Some("500"),
                        Some("0.00002"),
                        Some(1),
                    ),
                ],
            }],
        )
        .expect("h perp"),
    );

    let venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
    let snaps = [snap_b, snap_o, snap_h];

    let vol_scene = combine_perp_snapshots(
        &venues,
        &snaps,
        PerpBuildOptions {
            size_metric: PerpSizeMetric::Volume24h,
            color_metric: PerpColorMetric::Change24h,
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("vol scene");
    assert_eq!(vol_scene.tiles[0].symbol, "BTC");
    assert_eq!(vol_scene.tiles[1].symbol, "ETH");
    assert_eq!(vol_scene.tiles[0].primary_listing, b_perp.key);
    assert_eq!(vol_scene.color_scale, HeatmapColorScale::MarketDelta);
    assert_eq!(vol_scene.legend_max_label, "+10%");

    let oi_funding_scene = combine_perp_snapshots(
        &venues,
        &snaps,
        PerpBuildOptions {
            size_metric: PerpSizeMetric::OpenInterest,
            color_metric: PerpColorMetric::FundingApr,
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("oi funding scene");
    assert_eq!(oi_funding_scene.tiles[0].symbol, "ETH");
    assert_eq!(oi_funding_scene.tiles[1].symbol, "BTC");
    assert_eq!(oi_funding_scene.tiles[1].primary_listing, o_perp.key);
    assert_eq!(oi_funding_scene.color_scale, HeatmapColorScale::FundingApr);
    assert_eq!(oi_funding_scene.legend_min_label, "-50%");
    assert_eq!(oi_funding_scene.legend_max_label, "+50%");

    let TilePayload::Perp(btc_perp_data) = &oi_funding_scene.tiles[1].payload else {
        panic!("expected perp payload");
    };
    assert_eq!(btc_perp_data.total_volume_24h, Decimal::from(8000));
    assert_eq!(btc_perp_data.total_oi_notional, Decimal::from(5000));
    let expected_btc_apr = (1000.0 * 10.95 + 3000.0 * 21.90 + 1000.0 * 43.80) / 5000.0;
    assert!((btc_perp_data.funding_apr_pct.expect("apr") - expected_btc_apr).abs() < 1e-6);
    assert_eq!(btc_perp_data.venues[0].venue, VenueId::Okx);
    assert_eq!(btc_perp_data.venues[1].venue, VenueId::Binance);
    assert_eq!(btc_perp_data.venues[2].venue, VenueId::Hyperliquid);
    assert!(btc_perp_data.venues[0].vol_oi_label.is_some());
    assert!(btc_perp_data.venues[0].funding_label.is_some());

    let TilePayload::Perp(eth_perp_data) = &oi_funding_scene.tiles[0].payload else {
        panic!("expected eth perp payload");
    };
    assert_eq!(eth_perp_data.total_oi_notional, Decimal::from(9500));
}

#[test]
fn us_stocks_universes_sizing_session_extended_rvol_sectors_drilldown_and_search() {
    let rig = FakeHeatmapRig::new();
    rig.load_longbridge(vec![us_equity_entry("AAPL")]);
    assert!(is_us_equity_loaded(&rig.snapshot()));
    assert_eq!(us_equity_route(), rig.longbridge_us);

    let mut aapl = make_equity_snap(
        "AAPL",
        "206",
        "200",
        "5000000000",
        Some("3000000000000"),
        Some("1.50"),
    );
    aapl.pre_market = Some(Box::new(make_ext_quote(100, "202", Some("200"))));
    aapl.post_market = Some(Box::new(make_ext_quote(300, "210", Some("200"))));
    aapl.overnight = Some(Box::new(make_ext_quote(200, "204", Some("200"))));

    let msft = make_equity_snap(
        "MSFT",
        "400",
        "410",
        "8000000000",
        Some("2800000000000"),
        Some("2.40"),
    );
    let brk = make_equity_snap(
        "BRK.B",
        "420",
        "400",
        "2000000000",
        Some("900000000000"),
        Some("0.80"),
    );
    let xom = make_equity_snap(
        "XOM",
        "110",
        "100",
        "3000000000",
        Some("500000000000"),
        Some("3.50"),
    );
    let spy = make_equity_snap(
        "SPY",
        "590",
        "585",
        "25000000000",
        Some("550000000000"),
        Some("1.10"),
    );
    let gld = make_equity_snap(
        "GLD",
        "250",
        "245",
        "4000000000",
        Some("70000000000"),
        Some("1.90"),
    );

    let all_snaps = [aapl.clone(), msft, brk, xom, spy, gld];

    let sp_mcap_sector = build_equity_scene(
        &all_snaps,
        EquityBuildOptions {
            universe: UsUniverseKind::Sp500,
            size_metric: EquitySizeMetric::MarketCap,
            color_metric: EquityColorMetric::Change1d,
            layout_mode: EquityLayoutMode::Sector,
            active_sector: None,
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            session: MarketSessionKind::Open,
        },
    );
    assert_eq!(sp_mcap_sector.tiles.len(), 4);
    assert!(!sp_mcap_sector.tiles.iter().any(|t| t.symbol == "SPY"));
    assert_eq!(sp_mcap_sector.groups.len(), 3);
    assert_eq!(sp_mcap_sector.groups[0].group_id, UsGroupId::Technology);
    assert_eq!(sp_mcap_sector.groups[1].group_id, UsGroupId::Financials);
    assert_eq!(sp_mcap_sector.groups[2].group_id, UsGroupId::Energy);
    assert_eq!(sp_mcap_sector.groups[0].items_range, 0..2);
    assert_eq!(sp_mcap_sector.tiles[0].symbol, "AAPL");
    assert_eq!(sp_mcap_sector.tiles[1].symbol, "MSFT");

    let tech_w_aapl = sp_mcap_sector.tiles[0].weight;
    let tech_w_msft = sp_mcap_sector.tiles[1].weight;
    let expected_tech_avg =
        (tech_w_aapl * 3.0 + tech_w_msft * (-10.0 / 410.0 * 100.0)) / (tech_w_aapl + tech_w_msft);
    assert_eq!(
        sp_mcap_sector.groups[0].meta_label,
        format_signed_pct(Some(expected_tech_avg))
    );

    let sp_turn_flat = build_equity_scene(
        &all_snaps,
        EquityBuildOptions {
            universe: UsUniverseKind::Sp500,
            size_metric: EquitySizeMetric::Turnover,
            color_metric: EquityColorMetric::RelativeVolume,
            layout_mode: EquityLayoutMode::Flat,
            active_sector: None,
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            session: MarketSessionKind::Open,
        },
    );
    assert!(sp_turn_flat.groups.is_empty());
    assert_eq!(sp_turn_flat.tiles[0].symbol, "MSFT");
    assert_eq!(sp_turn_flat.tiles[1].symbol, "AAPL");
    assert_eq!(sp_turn_flat.color_scale, HeatmapColorScale::RelativeVolume);
    assert_eq!(sp_turn_flat.legend_min_label, "0x");
    assert_eq!(sp_turn_flat.legend_max_label, "3x+");
    assert_eq!(
        sp_turn_flat.tiles[0].color,
        TreemapColorValue::sequential(2.40, EQUITY_RVOL_CLAMP)
    );

    let drilled = build_equity_scene(
        &all_snaps,
        EquityBuildOptions {
            universe: UsUniverseKind::Sp500,
            size_metric: EquitySizeMetric::MarketCap,
            color_metric: EquityColorMetric::Change1d,
            layout_mode: EquityLayoutMode::Sector,
            active_sector: Some(UsGroupId::Technology),
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            session: MarketSessionKind::Open,
        },
    );
    assert!(drilled.groups.is_empty());
    assert_eq!(drilled.tiles.len(), 2);
    assert!(
        drilled
            .tiles
            .iter()
            .all(|t| t.group == Some(UsGroupId::Technology))
    );

    for (session, expected_ext) in [
        (MarketSessionKind::Pre, 1.0),
        (MarketSessionKind::Post, 5.0),
        (MarketSessionKind::Overnight, 2.0),
        (MarketSessionKind::Open, 5.0),
        (MarketSessionKind::Closed, 5.0),
    ] {
        let ext_scene = build_equity_scene(
            std::slice::from_ref(&aapl),
            EquityBuildOptions {
                universe: UsUniverseKind::Sp500,
                size_metric: EquitySizeMetric::Turnover,
                color_metric: EquityColorMetric::ExtendedHours,
                layout_mode: EquityLayoutMode::Flat,
                active_sector: None,
                tile_limit: 50,
                area_scale: AreaScaleMode::Linear,
                session,
            },
        );
        let TilePayload::Equity(eq) = &ext_scene.tiles[0].payload else {
            panic!("expected equity payload");
        };
        assert!(
            (eq.extended_pct.expect("ext pct") - expected_ext).abs() < 1e-6,
            "session {session:?} expected {expected_ext}, got {:?}",
            eq.extended_pct
        );
        assert_eq!(
            ext_scene.tiles[0].color,
            TreemapColorValue::diverging(expected_ext, EQUITY_CHANGE_CLAMP_PCT)
        );
    }

    let ndx = build_equity_scene(
        &all_snaps,
        EquityBuildOptions {
            universe: UsUniverseKind::Nasdaq100,
            size_metric: EquitySizeMetric::MarketCap,
            color_metric: EquityColorMetric::Change1d,
            layout_mode: EquityLayoutMode::Flat,
            active_sector: None,
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            session: MarketSessionKind::Open,
        },
    );
    assert_eq!(ndx.tiles.len(), 2);
    assert!(
        !ndx.tiles
            .iter()
            .any(|t| t.symbol == "BRK.B" || t.symbol == "XOM")
    );

    let etfs = build_equity_scene(
        &all_snaps,
        EquityBuildOptions {
            universe: UsUniverseKind::TopEtfs,
            size_metric: EquitySizeMetric::Turnover,
            color_metric: EquityColorMetric::Change1d,
            layout_mode: EquityLayoutMode::Sector,
            active_sector: None,
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            session: MarketSessionKind::Open,
        },
    );
    assert_eq!(etfs.tiles.len(), 2);
    assert_eq!(etfs.groups.len(), 2);
    assert_eq!(etfs.groups[0].group_id, UsGroupId::BroadMarket);
    assert_eq!(etfs.groups[1].group_id, UsGroupId::Commodities);

    let no_mcap_snap = make_equity_snap("AAPL", "200", "195", "7000000000", None, None);
    let mcap_fallback = build_equity_scene(
        &[no_mcap_snap],
        EquityBuildOptions {
            universe: UsUniverseKind::Sp500,
            size_metric: EquitySizeMetric::MarketCap,
            color_metric: EquityColorMetric::Change1d,
            layout_mode: EquityLayoutMode::Flat,
            active_sector: None,
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            session: MarketSessionKind::Open,
        },
    );
    assert_eq!(mcap_fallback.tiles.len(), 1);
    assert_eq!(mcap_fallback.tiles[0].detail, "$7B");

    assert!(matches_search_query(&sp_mcap_sector.tiles[0], "aapl"));
    assert!(matches_search_query(&sp_mcap_sector.tiles[0], "apple"));
    assert!(!matches_search_query(&sp_mcap_sector.tiles[0], "microsoft"));
    assert!(!matches_search_query(&sp_mcap_sector.tiles[0], ""));
    let brk_tile = sp_mcap_sector
        .tiles
        .iter()
        .find(|t| t.symbol == "BRK.B")
        .expect("brk tile");
    assert!(matches_search_query(brk_tile, "berkshire"));
    assert!(matches_search_query(brk_tile, "brk.b"));
}

#[test]
fn formatters_brand_icons_and_localized_errors() {
    assert_eq!(format_integer_grouped(Decimal::ZERO), "0");
    assert_eq!(
        format_integer_grouped(Decimal::from(1_234_567)),
        "1,234,567"
    );
    assert_eq!(format_integer_grouped(Decimal::from(-9_876)), "-9,876");
    assert_eq!(
        format_compact_notional(Decimal::from(1_500_000_000u64)),
        "1.5B"
    );
    assert_eq!(format_usd_compact(Decimal::from(2_500_000u64)), "$2.5M");
    assert_eq!(
        format_price_usd(parse_decimal("64250.5").expect("p")),
        "$64250.50"
    );
    assert_eq!(
        format_price_usd(parse_decimal("0.1234").expect("p")),
        "$0.1234"
    );
    assert_eq!(
        format_price_usd(parse_decimal("0.000456").expect("p")),
        "$0.000456"
    );
    assert_eq!(format_signed_pct(Some(0.001)), "0.00%");
    assert_eq!(format_signed_pct(Some(3.456)), "+3.46%");
    assert_eq!(format_signed_pct(Some(-1.2)), "-1.20%");
    assert_eq!(format_signed_pct(Some(f64::NAN)), "--");
    assert_eq!(format_funding_apr(Some(0.01)), "0.0% APR");
    assert_eq!(format_funding_apr(Some(12.34)), "+12.3% APR");
    assert_eq!(format_funding_apr(Some(-8.76)), "-8.8% APR");
    assert_eq!(
        format_funding_detail(
            Some(parse_decimal("0.0001").expect("r")),
            Some(8),
            Some(10.95)
        ),
        "+0.0100%/8h (+10.9%)"
    );
    assert_eq!(format_rvol(Some(2.345)), "2.35x");
    assert_eq!(format_rvol(Some(-0.5)), "--");
    assert_eq!(format_rvol(Some(f64::NAN)), "--");
    assert_eq!(format_countdown(0), "0s");
    assert_eq!(format_countdown(45_000), "45s");
    assert_eq!(format_countdown(125_000), "3m");
    assert_eq!(format_countdown(3_660_000), "1h01m");

    assert_eq!(venue_brand_icon(VenueId::Binance), IconName::BrandBinance);
    assert_eq!(venue_brand_icon(VenueId::Okx), IconName::BrandOkx);
    assert_eq!(
        venue_brand_icon(VenueId::Hyperliquid),
        IconName::BrandHyperliquid
    );
    assert_eq!(
        venue_brand_icon(VenueId::Longbridge),
        IconName::BrandLongbridge
    );

    let mut reactive = ui::reactive::ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut reactive,
        Translate::new(i18n_locales::catalog::embedded(), Locale::En),
    );
    let not_loaded = MarketHeatmapError::Market(MarketError::VenueNotLoaded(VenueId::Binance));
    assert!(not_loaded.is_catalog_not_loaded());
    assert_eq!(not_loaded.code(), "market_heatmap.market");
    assert!(!not_loaded.localize(&lang).is_empty());

    let timeout = MarketHeatmapError::Timeout { seconds: 15 };
    assert!(!timeout.is_catalog_not_loaded());
    assert_eq!(timeout.code(), "market_heatmap.timeout");
    assert!(timeout.localize(&lang).contains("15"));

    let too_many = MarketHeatmapError::TooManyTickers {
        route: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        count: 10_001,
        limit: 10_000,
    };
    assert_eq!(too_many.code(), "market_heatmap.too_many_tickers");
    assert!(too_many.localize(&lang).contains("10001"));
}

#[derive(Clone, Debug)]
struct SynthSpotRow {
    venue_idx: usize,
    base_idx: usize,
    quote_kind: u8,
    active: bool,
    open: u64,
    last: u64,
    quote_vol: Option<i64>,
}

fn synth_spot_strategy() -> impl Strategy<Value = SynthSpotRow> {
    (
        0usize..3,
        0usize..45,
        0u8..4,
        any::<bool>(),
        prop_oneof![Just(0u64), 1u64..50_000],
        1u64..60_000,
        prop_oneof![
            Just(None),
            Just(Some(0i64)),
            Just(Some(-50i64)),
            (1i64..10_000_000).prop_map(Some),
        ],
    )
        .prop_map(
            |(venue_idx, base_idx, quote_kind, active, open, last, quote_vol)| SynthSpotRow {
                venue_idx,
                base_idx,
                quote_kind,
                active,
                open,
                last,
                quote_vol,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn prop_spot_parse_and_combine_invariants(
        rows in prop::collection::vec(synth_spot_strategy(), 1..90),
        sel_mask in 1u8..8,
        scale_idx in 0usize..3,
        exclude_stablecoins in any::<bool>(),
        exclude_majors in any::<bool>(),
    ) {
        let venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
        let routes = [
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        ];
        let mut answers: [Vec<RouteTickerAnswer>; 3] = [
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
            vec![RouteTickerAnswer { listings: Vec::new(), tickers: Vec::new() }],
        ];
        for (idx, row) in rows.into_iter().enumerate() {
            let base = match row.base_idx {
                40 => "USDT".to_owned(),
                41 => "BTC".to_owned(),
                42 => "ETH".to_owned(),
                _ => format!("A{:02}", row.base_idx),
            };
            let quote = match row.quote_kind {
                0 => "USDT",
                1 => "USDC",
                2 => "FDUSD",
                _ => "BTC",
            };
            let mut info = spot_entry(&routes[row.venue_idx], &base, quote, &format!("{base}{quote}_{idx}"));
            if !row.active {
                info.status = ListingStatus::Settled;
            }
            let t = make_ticker_dec(
                info.key.clone(),
                Some(idx as i64),
                Decimal::from(row.open),
                Decimal::from(row.last),
                row.quote_vol.map(Decimal::from),
            );
            answers[row.venue_idx][0].listings.push(info);
            answers[row.venue_idx][0].tickers.push(t);
        }

        let mut selected = Vec::new();
        let mut snaps = Vec::new();
        for i in 0..3 {
            if (sel_mask & (1 << i)) != 0 {
                selected.push(venues[i]);
                snaps.push(Arc::new(
                    parse_venue_spot_snapshot(venues[i], answers[i].clone()).expect("parse"),
                ));
            }
        }

        let scene = combine_spot_snapshots(
            &selected,
            &snaps,
            SpotBuildOptions {
                tile_limit: 30,
                area_scale: AreaScaleMode::from_index(scale_idx),
                exclude_stablecoins,
                exclude_majors,
            },
        )
        .expect("combine");
        prop_assert!(scene.tiles.len() <= 30);
        prop_assert_eq!(scene.breadth.total(), scene.tiles.len());
        for tile in scene.tiles.iter() {
            prop_assert!(tile.weight.is_finite() && tile.weight > 0.0 && tile.weight <= 1.0);
            if exclude_stablecoins {
                prop_assert!(!is_stablecoin_base(&tile.symbol));
            }
            if exclude_majors {
                prop_assert!(!is_major_base(&tile.symbol));
            }
        }
    }

    #[test]
    fn prop_perp_funding_and_combine_invariants(
        rates_bps in prop::collection::vec(-500i64..500, 1..40),
        intervals in prop::collection::vec(0u8..25, 1..40),
        size_idx in 0usize..2,
        color_idx in 0usize..2,
    ) {
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
        let n = rates_bps.len().min(intervals.len());
        let mut listings = Vec::with_capacity(n);
        let mut snapshots = Vec::with_capacity(n);
        for i in 0..n {
            let base = format!("P{i:02}");
            let info = perp_entry(&route, &base, "USDT", "USDT", &format!("{base}USDT"));
            let rate = Decimal::new(rates_bps[i], 5);
            let mut snap = make_perp_snap(
                info.key.clone(),
                "100",
                "103",
                Some("10000"),
                Some("5000"),
                None,
                Some(intervals[i]),
            );
            snap.funding_rate = Some(rate);
            listings.push(info);
            snapshots.push(snap);
        }
        let parsed = Arc::new(
            parse_venue_perp_snapshot(
                VenueId::Binance,
                vec![RoutePerpAnswer { listings, snapshots }],
            )
            .expect("parse perp"),
        );
        let scene = combine_perp_snapshots(
            &[VenueId::Binance],
            &[parsed],
            PerpBuildOptions {
                size_metric: PerpSizeMetric::from_index(size_idx),
                color_metric: PerpColorMetric::from_index(color_idx),
                tile_limit: 50,
                area_scale: AreaScaleMode::Balanced,
                exclude_stablecoins: true,
                exclude_majors: false,
            },
        )
        .expect("combine perp");
        prop_assert_eq!(scene.tiles.len(), n);
        for tile in scene.tiles.iter() {
            prop_assert!(tile.weight.is_finite() && tile.weight > 0.0 && tile.weight <= 1.0);
            prop_assert!(!tile.subtitle.is_empty());
            prop_assert!(!tile.detail.is_empty());
        }
    }

    #[test]
    fn prop_formatters_never_panic(
        val in 0u64..1_000_000_000_000u64,
        ms in -10_000i64..10_000_000i64,
        rate_bps in -10_000i64..10_000i64,
        interval in 0u8..25,
    ) {
        let dec = Decimal::from(val);
        prop_assert!(!format_integer_grouped(dec).is_empty());
        prop_assert!(!format_compact_notional(dec).is_empty());
        prop_assert!(!format_usd_compact(dec).is_empty());
        prop_assert!(!format_countdown(ms).is_empty());
        let apr = funding_apr_from_rate(Decimal::new(rate_bps, 5), Some(interval));
        prop_assert!(!format_funding_apr(apr).is_empty());
    }
}
