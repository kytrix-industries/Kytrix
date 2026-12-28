use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    hyperliquid::{
        HyperliquidBorrowLendAmount, HyperliquidBorrowLendHealth, HyperliquidBorrowLendTokenState,
        HyperliquidBorrowLendUserState, HyperliquidDelegatorSummary,
        HyperliquidDexClearinghouseState, HyperliquidFillDirection, HyperliquidFundingEvent,
        HyperliquidLedgerEvent, HyperliquidMarginSummary, HyperliquidPerpetualPosition,
        HyperliquidPerpetualState, HyperliquidSpotBalance, HyperliquidSpotState,
        HyperliquidUserAbstraction, HyperliquidUserFill, HyperliquidVaultEquity,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
    venue::{HYPERLIQUID_CORE_PERP, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    analytics::{
        LiquidationSeverity, compute_exposure_risk, compute_portfolio_analytics,
        compute_underwater_drawdown, compute_wallet_metrics, liq_distance_pct, liq_severity,
        live_hourly_carry_usd,
    },
    config::{AnalyticsRange, AnalyticsScopeMode},
    model::{WalletAccountState, canonical_listing_key},
};

fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[19] = n;
    EvmAddress::from_bytes(b)
}

fn perp_listing(symbol: &str) -> ListingKey {
    ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        symbol,
    )
}

fn hip3_listing(dex: &str, symbol: &str) -> ListingKey {
    ListingKey::new(
        VenueRoute::new(VenueId::Hyperliquid, format!("perp-dex:{dex}")),
        symbol,
    )
}

fn dec(v: i64, scale: u32) -> Decimal {
    Decimal::new(v, scale)
}

#[test]
fn unified_and_pm_nav_never_double_counts_perp_account_value() {
    let mut state = WalletAccountState::new(addr(1));
    state.abstraction = HyperliquidUserAbstraction::UnifiedAccount;
    state.spot_state = Some(HyperliquidSpotState {
        balances: vec![
            HyperliquidSpotBalance {
                asset: SmolStr::new("USDC"),
                token_index: Some(0),
                total: dec(100_000, 0),
                hold: dec(0, 0),
                entry_ntl: None,
            },
            HyperliquidSpotBalance {
                asset: SmolStr::new("HYPE"),
                token_index: Some(150),
                total: dec(100, 0),
                hold: dec(0, 0),
                entry_ntl: Some(dec(2_000, 0)),
            },
        ],
        portfolio_margin_enabled: true,
        portfolio_margin_ratio: Some(dec(25, 2)),
        available_after_maintenance: Vec::new(),
    });
    state.perp_state = Some(HyperliquidPerpetualState {
        collateral_token_index: 0,
        collateral_token: SmolStr::new("USDC"),
        margin_summary: HyperliquidMarginSummary {
            account_value: dec(105_000, 0),
            total_ntl_pos: dec(50_000, 0),
            total_raw_usd: dec(55_000, 0),
            total_margin_used: dec(10_000, 0),
        },
        positions: vec![HyperliquidPerpetualPosition {
            listing: perp_listing("BTC/USDC:USDC"),
            dex: None,
            size: dec(1, 0),
            side: PositionSide::Long,
            entry_price: Some(dec(50_000, 0)),
            mark_price: Some(dec(55_000, 0)),
            liquidation_price: Some(dec(45_000, 0)),
            position_value: Some(dec(55_000, 0)),
            unrealized_pnl: dec(5_000, 0),
            margin: Some(dec(10_000, 0)),
            funding_all_time: None,
            funding_since_open: dec(0, 0),
            funding_since_change: None,
            leverage: None,
            return_on_equity: None,
            max_leverage: None,
        }],
        dex_states: vec![HyperliquidDexClearinghouseState {
            dex: SmolStr::new("flx"),
            collateral_token_index: 360,
            collateral_token: SmolStr::new("USDH"),
            margin_summary: HyperliquidMarginSummary {
                account_value: dec(10_000, 0),
                total_ntl_pos: dec(0, 0),
                total_raw_usd: dec(10_000, 0),
                total_margin_used: dec(0, 0),
            },
            ..HyperliquidDexClearinghouseState::default()
        }],
        ..HyperliquidPerpetualState::default()
    });
    state.borrow_lend = Some(HyperliquidBorrowLendUserState {
        tokens: vec![HyperliquidBorrowLendTokenState {
            token_index: 0,
            asset: SmolStr::new("USDC"),
            borrow: HyperliquidBorrowLendAmount {
                basis: dec(20_000, 0),
                value: dec(20_000, 0),
            },
            supply: HyperliquidBorrowLendAmount {
                basis: dec(100_000, 0),
                value: dec(100_000, 0),
            },
        }],
        health: HyperliquidBorrowLendHealth::Healthy,
        health_factor: Some(dec(400, 2)),
    });
    state.vault_equities = vec![HyperliquidVaultEquity {
        vault_address: addr(99),
        equity: dec(8_000, 0),
        locked_until: None,
    }];
    state.delegator_summary = Some(HyperliquidDelegatorSummary {
        delegated: dec(200, 0),
        undelegated: dec(0, 0),
        total_pending_withdrawal: dec(0, 0),
        pending_withdrawals_count: 0,
    });

    let price_fn = |k: &str| match k {
        "token:HYPE" | "HYPE" => Some(25.0),
        "token:USDH" | "USDH" => Some(0.99),
        _ => None,
    };
    let btc_key = canonical_listing_key(&perp_listing("BTC/USDC:USDC"));
    let funding_fn = |k: &str| (k == btc_key.as_str()).then_some(0.0001);

    let m = compute_wallet_metrics(&state, &price_fn, &funding_fn);
    assert!(m.is_unified_or_pm);
    assert!((m.spot_equity - 102_500.0).abs() < 1e-6);
    assert!((m.spot_upnl - 500.0).abs() < 1e-6);
    assert!((m.perp_upnl - 5_000.0).abs() < 1e-6);
    assert!((m.total_upnl - 5_500.0).abs() < 1e-6);
    assert!((m.staked_equity - 5_000.0).abs() < 1e-6);
    assert!((m.vault_equity - 8_000.0).abs() < 1e-6);
    let expected_nav = 102_500.0 + 5_000.0 - 20_000.0 + 9_900.0 + 8_000.0 + 5_000.0;
    assert!((m.total_equity - expected_nav).abs() < 1e-6);
    assert!((m.ltv_pct.unwrap() - 20.0).abs() < 1e-6);
    assert!((m.hourly_carry_usd - (-5.5)).abs() < 1e-6);
    assert!((m.carry_24h_usd - (-132.0)).abs() < 1e-6);
}

#[test]
fn hip3_non_usdc_collateral_uses_live_price_book() {
    let mut state = WalletAccountState::new(addr(2));
    state.perp_state = Some(HyperliquidPerpetualState {
        collateral_token_index: 0,
        collateral_token: SmolStr::new("USDC"),
        margin_summary: HyperliquidMarginSummary {
            account_value: dec(1_000, 0),
            ..HyperliquidMarginSummary::default()
        },
        dex_states: vec![HyperliquidDexClearinghouseState {
            dex: SmolStr::new("hyna"),
            collateral_token_index: 150,
            collateral_token: SmolStr::new("HYPE"),
            margin_summary: HyperliquidMarginSummary {
                account_value: dec(100, 0),
                ..HyperliquidMarginSummary::default()
            },
            positions: vec![HyperliquidPerpetualPosition {
                listing: hip3_listing("hyna", "ETH/HYPE:HYPE"),
                dex: Some(SmolStr::new("hyna")),
                size: dec(2, 0),
                side: PositionSide::Short,
                entry_price: Some(dec(100, 0)),
                mark_price: Some(dec(90, 0)),
                liquidation_price: Some(dec(94, 0)),
                position_value: Some(dec(180, 0)),
                unrealized_pnl: dec(20, 0),
                margin: Some(dec(30, 0)),
                funding_all_time: None,
                funding_since_open: dec(0, 0),
                funding_since_change: None,
                leverage: None,
                return_on_equity: None,
                max_leverage: None,
            }],
            ..HyperliquidDexClearinghouseState::default()
        }],
        ..HyperliquidPerpetualState::default()
    });
    let price_fn = |k: &str| (k == "token:HYPE" || k == "HYPE").then_some(30.0);
    let funding_fn = |_: &str| Some(0.0002);
    let m = compute_wallet_metrics(&state, &price_fn, &funding_fn);
    assert!((m.perp_equity - (1_000.0 + 3_000.0)).abs() < 1e-6);
    assert!((m.perp_upnl - 600.0).abs() < 1e-6);
    assert!((m.short_exposure - (180.0 * 30.0)).abs() < 1e-6);
    assert!((m.hourly_carry_usd - live_hourly_carry_usd(-5_400.0, 0.0002)).abs() < 1e-6);
    assert!(m.min_liq_distance_pct.unwrap() < 5.0);
    assert_eq!(
        liq_severity(m.min_liq_distance_pct),
        Some(LiquidationSeverity::Danger)
    );
}

#[test]
fn closing_leg_flip_attribution_and_liq_distance_bands() {
    let now = 1_700_000_000_000;
    let fills = vec![
        HyperliquidUserFill {
            address: addr(1),
            listing: perp_listing("BTC/USDC:USDC"),
            tid: 1,
            oid: 1,
            hash: None,
            timestamp: UnixMillis::new(now - 1_000).unwrap(),
            side: TradeSide::Sell,
            quantity: dec(2, 0),
            price: dec(50_000, 0),
            start_position: dec(1, 0),
            closed_pnl: dec(1_500, 0),
            fee: dec(25, 0),
            fee_token: SmolStr::new("USDC"),
            builder_fee: None,
            twap_id: None,
            crossed: true,
            liquidation: None,
            direction: Some(HyperliquidFillDirection::LongToShort),
        },
        HyperliquidUserFill {
            address: addr(1),
            listing: perp_listing("ETH/USDC:USDC"),
            tid: 2,
            oid: 2,
            hash: None,
            timestamp: UnixMillis::new(now - 500).unwrap(),
            side: TradeSide::Buy,
            quantity: dec(10, 0),
            price: dec(3_000, 0),
            start_position: dec(-5, 0),
            closed_pnl: dec(-400, 0),
            fee: dec(10, 0),
            fee_token: SmolStr::new("USDC"),
            builder_fee: None,
            twap_id: None,
            crossed: true,
            liquidation: None,
            direction: Some(HyperliquidFillDirection::ShortToLong),
        },
    ];
    let ledger = vec![HyperliquidLedgerEvent {
        address: addr(1),
        hash: None,
        kind: SmolStr::new("deposit"),
        asset: Some(SmolStr::new("USDC")),
        amount: Some(dec(10_000, 0)),
        value: Some(dec(10_000, 0)),
        transfer_direction: None,
        timestamp: UnixMillis::new(now - 2_000).unwrap(),
        detail: None,
    }];
    let out = compute_portfolio_analytics(
        &fills,
        &[],
        &ledger,
        None,
        AnalyticsRange::Month,
        AnalyticsScopeMode::TotalAccount,
        now,
        &|_| None,
        true,
        false,
    );
    assert!((out.scorecard.long_pnl - 1_500.0).abs() < 1e-6);
    assert!((out.scorecard.short_pnl - (-400.0)).abs() < 1e-6);
    assert!((out.scorecard.net_pnl - (1_100.0 - 35.0)).abs() < 1e-6);
    assert!(out.scorecard.has_cashflow_distortion);
    assert!(out.scorecard.fills_truncated);
    assert!(!out.scorecard.orders_truncated);

    assert_eq!(
        liq_distance_pct(PositionSide::Long, 100.0, Some(96.0)),
        Some(4.0)
    );
    assert_eq!(liq_severity(Some(4.0)), Some(LiquidationSeverity::Danger));
    assert_eq!(liq_severity(Some(10.0)), Some(LiquidationSeverity::Warning));
    assert_eq!(liq_severity(Some(20.0)), Some(LiquidationSeverity::Safe));
    assert_eq!(liq_distance_pct(PositionSide::Long, 100.0, None), None);
    assert_eq!(liq_distance_pct(PositionSide::Long, 0.0, Some(90.0)), None);
    assert_eq!(
        liq_distance_pct(PositionSide::Short, 100.0, Some(112.0)),
        Some(12.0)
    );

    let (dd, max_pct, max_usd) = compute_underwater_drawdown(&[
        (1, 100_000.0),
        (2, 120_000.0),
        (3, 90_000.0),
        (4, 110_000.0),
    ]);
    assert_eq!(dd.len(), 4);
    assert!((max_pct - 25.0).abs() < 1e-6);
    assert!((max_usd - 30_000.0).abs() < 1e-6);

    let state = WalletAccountState::new(addr(1));
    let risk = compute_exposure_risk([&state], &|_| None);
    assert_eq!(risk.long_ratio, 0.5);
}

proptest! {
    #[test]
    fn net_pnl_conserves_across_coins_and_days(
        fill_specs in prop::collection::vec(
            (0usize..5, -10_000i64..10_000, 0i64..500, 0i64..10),
            0..40
        ),
        funding_specs in prop::collection::vec(
            (0usize..5, -2_000i64..2_000, 0i64..10),
            0..25
        )
    ) {
        let coins = ["BTC/USDC:USDC", "ETH/USDC:USDC", "SOL/USDC:USDC", "HYPE/USDC:USDC", "ARB/USDC:USDC"];
        let base_ts = 1_700_000_000_000i64;
        let fills: Vec<HyperliquidUserFill> = fill_specs
            .iter()
            .enumerate()
            .map(|(idx, &(ci, pnl, fee, day))| HyperliquidUserFill {
                address: addr(1),
                listing: perp_listing(coins[ci]),
                tid: idx as u64 + 1,
                oid: idx as u64 + 1,
                hash: None,
                timestamp: UnixMillis::new(base_ts - day * 86_400_000).unwrap(),
                side: TradeSide::Sell,
                quantity: dec(1, 0),
                price: dec(100, 0),
                start_position: dec(1, 0),
                closed_pnl: dec(pnl, 2),
                fee: dec(fee, 2),
                fee_token: SmolStr::new("USDC"),
                builder_fee: None,
                twap_id: None,
                crossed: true,
                liquidation: None,
                direction: Some(HyperliquidFillDirection::CloseLong),
            })
            .collect();
        let fundings: Vec<HyperliquidFundingEvent> = funding_specs
            .iter()
            .map(|&(ci, usdc, day)| HyperliquidFundingEvent {
                address: addr(1),
                listing: perp_listing(coins[ci]),
                timestamp: UnixMillis::new(base_ts - day * 86_400_000).unwrap(),
                hash: None,
                usdc: dec(usdc, 2),
                position_size: dec(1, 0),
                funding_rate: dec(1, 4),
            })
            .collect();

        let out = compute_portfolio_analytics(
            &fills,
            &fundings,
            &[],
            None,
            AnalyticsRange::AllTime,
            AnalyticsScopeMode::TotalAccount,
            base_ts + 1_000,
            &|_| None,
            false,
            false,
        );
        let sum_coins: f64 = out.coin_attribution.iter().map(|c| c.net_pnl).sum();
        let sum_days: f64 = out.daily_pnl.iter().map(|d| d.net_pnl).sum();
        let expected = out.scorecard.realized_trading_pnl + out.scorecard.funding_pnl - out.scorecard.fees;
        prop_assert!((sum_coins - out.scorecard.net_pnl).abs() <= 1e-6);
        prop_assert!((sum_days - out.scorecard.net_pnl).abs() <= 1e-6);
        prop_assert!((expected - out.scorecard.net_pnl).abs() <= 1e-6);
    }
}
