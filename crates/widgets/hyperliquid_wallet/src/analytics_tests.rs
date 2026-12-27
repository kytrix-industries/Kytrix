use ahash::AHashMap;
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use market_model::{
    hyperliquid::{
        HyperliquidDexClearinghouseState, HyperliquidFillDirection, HyperliquidFundingEvent,
        HyperliquidMarginSummary, HyperliquidPerpetualPosition, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidPortfolioPeriod, HyperliquidPortfolioPoint,
        HyperliquidPortfolioSeries, HyperliquidSpotBalance, HyperliquidSpotState,
        HyperliquidUserFill, HyperliquidVaultEquity,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
    venue::{HYPERLIQUID_CORE_PERP, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::SmolStr;

use super::{
    analytics::{
        PriceOracle, build_execution_timeline, compute_coin_pnl_attribution,
        compute_exposure_breakdown, compute_portfolio_analytics, compute_trader_alpha,
    },
    config::{PortfolioRange, PortfolioScope, TimelineWindow},
};

struct StubOracle {
    listings: AHashMap<ListingKey, Decimal>,
    spots: AHashMap<SmolStr, Decimal>,
}

impl StubOracle {
    fn new() -> Self {
        Self {
            listings: AHashMap::new(),
            spots: AHashMap::new(),
        }
    }
}

impl PriceOracle for StubOracle {
    fn listing_price(&self, listing: &ListingKey) -> Option<Decimal> {
        self.listings.get(listing).copied()
    }

    fn spot_price(&self, asset: &str) -> Option<Decimal> {
        if self.is_stable(asset) {
            Some(Decimal::ONE)
        } else {
            self.spots.get(asset).copied()
        }
    }

    fn is_stable(&self, asset: &str) -> bool {
        matches!(asset, "USDC" | "USDT")
    }
}

fn core_perp_listing(sym: &str) -> ListingKey {
    ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        sym,
    )
}

fn make_fill(
    coin: &str,
    ts_ms: i64,
    side: TradeSide,
    qty: i64,
    price: i64,
    closed_pnl: i64,
    fee: i64,
    dir: Option<HyperliquidFillDirection>,
) -> HyperliquidUserFill {
    HyperliquidUserFill {
        address: EvmAddress::from_bytes([1; 20]),
        listing: core_perp_listing(coin),
        tid: ts_ms as u64,
        oid: 1,
        hash: Some(EvmTxHash::from_bytes([1; 32])),
        timestamp: UnixMillis::new(ts_ms.max(0)).expect("ts"),
        side,
        quantity: Decimal::from(qty),
        price: Decimal::from(price),
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::from(closed_pnl),
        fee: Decimal::from(fee),
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: false,
        direction: dir,
    }
}

#[test]
fn multi_dex_live_valuation_and_spot_entry_ntl_follow_spec() {
    let btc = core_perp_listing("BTC/USDC:USDC");
    let xyz_sol = ListingKey::new(
        VenueRoute::new(VenueId::Hyperliquid, "xyz"),
        "SOL/USDC:USDC",
    );

    let perp = HyperliquidPerpetualState {
        margin_summary: HyperliquidMarginSummary {
            account_value: Decimal::from(10_000),
            total_ntl_pos: Decimal::from(20_000),
            total_raw_usd: Decimal::from(5_000),
            total_margin_used: Decimal::from(2_000),
        },
        cross_margin_summary: HyperliquidMarginSummary::default(),
        cross_maintenance_margin_used: Decimal::from(500),
        withdrawable: Decimal::from(7_000),
        positions: vec![
            HyperliquidPerpetualPosition {
                listing: btc.clone(),
                dex: None,
                size: Decimal::from(1),
                side: PositionSide::Long,
                entry_price: Some(Decimal::from(50_000)),
                mark_price: Some(Decimal::from(51_000)),
                liquidation_price: Some(Decimal::from(40_000)),
                position_value: Some(Decimal::from(51_000)),
                unrealized_pnl: Decimal::from(1_000),
                margin: Some(Decimal::from(5_000)),
                funding_since_open: Decimal::ZERO,
                leverage: None,
                return_on_equity: None,
                max_leverage: Some(40),
            },
            HyperliquidPerpetualPosition {
                listing: xyz_sol.clone(),
                dex: Some(SmolStr::new_static("xyz")),
                size: Decimal::from(100),
                side: PositionSide::Short,
                entry_price: Some(Decimal::from(150)),
                mark_price: Some(Decimal::from(140)),
                liquidation_price: Some(Decimal::from(180)),
                position_value: Some(Decimal::from(14_000)),
                unrealized_pnl: Decimal::from(1_000),
                margin: Some(Decimal::from(2_000)),
                funding_since_open: Decimal::ZERO,
                leverage: None,
                return_on_equity: None,
                max_leverage: Some(20),
            },
        ],
        dex_states: vec![HyperliquidDexClearinghouseState {
            dex: SmolStr::new_static("xyz"),
            margin_summary: HyperliquidMarginSummary {
                account_value: Decimal::from(4_000),
                total_ntl_pos: Decimal::from(14_000),
                total_raw_usd: Decimal::from(3_000),
                total_margin_used: Decimal::from(1_000),
            },
            cross_margin_summary: HyperliquidMarginSummary::default(),
            cross_maintenance_margin_used: Decimal::from(200),
            withdrawable: Decimal::from(1_500),
            positions: Vec::new(),
        }],
    };

    let spot = HyperliquidSpotState {
        balances: vec![
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("USDC"),
                total: Decimal::from(3_000),
                hold: Decimal::from(500),
                entry_ntl: Some(Decimal::from(3_000)),
            },
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("HYPE"),
                total: Decimal::from(100),
                hold: Decimal::ZERO,
                entry_ntl: Some(Decimal::from(1_500)),
            },
        ],
    };

    let vaults = vec![HyperliquidVaultEquity {
        vault_address: EvmAddress::from_bytes([9; 20]),
        equity: Decimal::from(2_500),
        locked_until: None,
    }];

    let mut oracle = StubOracle::new();
    oracle.listings.insert(btc, Decimal::from(52_000));
    oracle.listings.insert(xyz_sol, Decimal::from(145));
    oracle
        .spots
        .insert(SmolStr::new_static("HYPE"), Decimal::from(20));

    let exp = compute_exposure_breakdown(&perp, &spot, &vaults, &oracle);
    assert_eq!(exp.snap_perp_equity, Decimal::from(14_000));
    assert_eq!(exp.snap_upnl, Decimal::from(2_000));
    assert_eq!(exp.perp_upnl, Decimal::from(2_500));
    assert_eq!(exp.live_perp_equity, Decimal::from(14_500));
    assert_eq!(exp.live_spot_value, Decimal::from(5_000));
    assert_eq!(exp.total_vault_equity, Decimal::from(2_500));
    assert_eq!(exp.total_equity, Decimal::from(22_000));
    assert_eq!(exp.withdrawable, Decimal::from(8_500));
    assert_eq!(exp.long_notional, Decimal::from(52_000));
    assert_eq!(exp.short_notional, Decimal::from(14_500));
    assert_eq!(exp.gross_notional, Decimal::from(66_500));
    assert_eq!(exp.net_exposure, Decimal::from(37_500));

    assert_eq!(exp.spot_rows[0].available, Decimal::from(2_500));
    assert!(exp.spot_rows[0].avg_entry.is_none());
    assert!(exp.spot_rows[0].spot_upnl.is_none());
    assert_eq!(exp.spot_rows[1].avg_entry, Some(Decimal::from(15)));
    assert_eq!(exp.spot_rows[1].spot_upnl, Some(Decimal::from(500)));
}

#[test]
fn portfolio_drawdown_and_alpha_metrics_exact() {
    let portfolio = HyperliquidPortfolio {
        periods: vec![HyperliquidPortfolioSeries {
            period: HyperliquidPortfolioPeriod::Week,
            account_value_history: vec![
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_000).expect("ts"),
                    value: Decimal::from(1_000),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(2_000).expect("ts"),
                    value: Decimal::from(1_250),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(3_000).expect("ts"),
                    value: Decimal::from(1_000),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(4_000).expect("ts"),
                    value: Decimal::from(1_200),
                },
            ],
            pnl_history: vec![
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_000).expect("ts"),
                    value: Decimal::from(50),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(4_000).expect("ts"),
                    value: Decimal::from(250),
                },
            ],
            volume: Decimal::from(90_000),
        }],
    };
    let pa = compute_portfolio_analytics(&portfolio, PortfolioRange::Week, PortfolioScope::Total);
    assert_eq!(pa.period_pnl, Decimal::from(200));
    assert!((pa.period_roi_pct.expect("roi") - 20.0).abs() < 1e-9);
    assert!((pa.max_drawdown_pct - 20.0).abs() < 1e-9);
    assert_eq!(pa.drawdown_points.len(), 4);
    assert!((pa.drawdown_points[2].drawdown_pct - (-20.0)).abs() < 1e-9);

    let fills = vec![
        make_fill(
            "BTC/USDC:USDC",
            86_400_000,
            TradeSide::Sell,
            1,
            50_000,
            300,
            10,
            Some(HyperliquidFillDirection::CloseLong),
        ),
        make_fill(
            "ETH/USDC:USDC",
            86_400_000,
            TradeSide::Buy,
            2,
            3_000,
            -100,
            5,
            Some(HyperliquidFillDirection::CloseShort),
        ),
    ];
    let fundings = vec![HyperliquidFundingEvent {
        address: EvmAddress::from_bytes([1; 20]),
        listing: core_perp_listing("BTC/USDC:USDC"),
        timestamp: UnixMillis::new(86_400_000).expect("ts"),
        hash: Some(EvmTxHash::from_bytes([0x0f; 32])),
        usdc: Decimal::from(25),
        position_size: Decimal::ONE,
        funding_rate: Decimal::ZERO,
    }];
    let alpha = compute_trader_alpha(&fills, &fundings, None, None);
    assert_eq!(alpha.win_count, 1);
    assert_eq!(alpha.loss_count, 1);
    assert!((alpha.win_rate_pct - 50.0).abs() < 1e-9);
    assert!((alpha.profit_factor.expect("pf") - 3.0).abs() < 1e-9);
    assert_eq!(alpha.total_realized_pnl, Decimal::from(200));
    assert_eq!(alpha.total_funding_pnl, Decimal::from(25));
    assert_eq!(alpha.total_fees, Decimal::from(15));
    assert_eq!(alpha.net_pnl, Decimal::from(210));
    assert_eq!(alpha.long_pnl, Decimal::from(300));
    assert_eq!(alpha.short_pnl, Decimal::from(-100));

    let coins = compute_coin_pnl_attribution(&fills, &fundings, None, None);
    let coin_sum: Decimal = coins.iter().map(|c| c.net_pnl).sum();
    assert_eq!(coin_sum, alpha.total_realized_pnl + alpha.total_funding_pnl);
}

#[test]
fn execution_timeline_buckets_track_liquidations_and_flips() {
    let now = 1_750_000_000_000i64;
    let mut flip_fill = make_fill(
        "BTC/USDC:USDC",
        now - 1_000,
        TradeSide::Sell,
        2,
        50_000,
        0,
        10,
        Some(HyperliquidFillDirection::LongToShort),
    );
    flip_fill.start_position = Decimal::from(1);
    let mut liq_fill = make_fill(
        "ETH/USDC:USDC",
        now - 10_000,
        TradeSide::Buy,
        1,
        3_000,
        -500,
        5,
        Some(HyperliquidFillDirection::LiquidatedCrossShort),
    );
    liq_fill.liquidation = true;

    let tl = build_execution_timeline(&[flip_fill, liq_fill], TimelineWindow::H6, now, 12);
    assert_eq!(tl.buckets.len(), 12);
    let last = tl.buckets.last().expect("last bucket");
    assert_eq!(last.total_count, 2);
    assert!(last.has_flip);
    assert!(last.has_liquidation);
    assert_eq!(last.total_notional, Decimal::from(103_000));
}

proptest! {
    #[test]
    fn prop_coin_pnl_conservation_and_drawdown_bounds(
        pnls in prop::collection::vec(-10_000i64..10_000i64, 0..40),
        fund_vals in prop::collection::vec(-1_000i64..1_000i64, 0..20),
        eq_vals in prop::collection::vec(1i64..1_000_000i64, 1..40),
    ) {
        let coins = ["BTC/USDC:USDC", "ETH/USDC:USDC", "SOL/USDC:USDC"];
        let fills: Vec<HyperliquidUserFill> = pnls
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                make_fill(
                    coins[i % coins.len()],
                    1_700_000_000_000 + (i as i64) * 60_000,
                    TradeSide::Buy,
                    1,
                    100,
                    p,
                    1,
                    None,
                )
            })
            .collect();
        let fundings: Vec<HyperliquidFundingEvent> = fund_vals
            .iter()
            .enumerate()
            .map(|(i, &u)| HyperliquidFundingEvent {
                address: EvmAddress::from_bytes([1; 20]),
                listing: core_perp_listing(coins[i % coins.len()]),
                timestamp: UnixMillis::new(1_700_000_000_000 + (i as i64) * 60_000).expect("ts"),
                hash: Some(EvmTxHash::from_bytes([0x0f; 32])),
                usdc: Decimal::from(u),
                position_size: Decimal::ONE,
                funding_rate: Decimal::ZERO,
            })
            .collect();

        let alpha = compute_trader_alpha(&fills, &fundings, None, None);
        let coin_attr = compute_coin_pnl_attribution(&fills, &fundings, None, None);
        let sum_coins: Decimal = coin_attr.iter().map(|c| c.net_pnl).sum();
        prop_assert_eq!(sum_coins, alpha.total_realized_pnl + alpha.total_funding_pnl);

        let av_hist: Vec<HyperliquidPortfolioPoint> = eq_vals
            .iter()
            .enumerate()
            .map(|(i, &v)| HyperliquidPortfolioPoint {
                timestamp: UnixMillis::new(1_000 + i as i64 * 1_000).expect("ts"),
                value: Decimal::from(v),
            })
            .collect();
        let portfolio = HyperliquidPortfolio {
            periods: vec![HyperliquidPortfolioSeries {
                period: HyperliquidPortfolioPeriod::AllTime,
                account_value_history: av_hist,
                pnl_history: Vec::new(),
                volume: Decimal::ZERO,
            }],
        };
        let pa = compute_portfolio_analytics(&portfolio, PortfolioRange::All, PortfolioScope::Total);
        prop_assert!(pa.max_drawdown_pct >= 0.0 && pa.max_drawdown_pct <= 100.0);
        for d in &pa.drawdown_points {
            prop_assert!(d.drawdown_pct <= 0.0 && d.drawdown_pct >= -100.0);
        }
    }
}
