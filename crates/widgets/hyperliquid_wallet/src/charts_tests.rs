use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use market_model::{
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidPerpetualPosition, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidPortfolioPeriod, HyperliquidPortfolioPoint,
        HyperliquidPortfolioSeries, HyperliquidSpotBalance, HyperliquidSpotState,
        HyperliquidUserFill,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
    venue::{HYPERLIQUID_CORE_PERP, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::ChartLayer,
    finance::{plot_frame::PlotRect, treemap::TreemapColor},
    reactive::ReactiveRuntime,
    theme::Theme,
};
use widget::services::LanguageState;

use super::{
    analytics::{
        CoinPnlAttribution, DailyPnlBar, ExposureBreakdown, PerpPositionValuation,
        SpotBalanceValuation, build_execution_timeline, compute_portfolio_analytics,
    },
    charts::{
        EquityChartMode, SceneScratch, TimelineHoverParams, build_coin_pnl_base,
        build_coin_pnl_hover, build_daily_pnl_base, build_daily_pnl_hover, build_drawdown_base,
        build_drawdown_hover, build_drawdown_hover_at_index, build_equity_pnl_base,
        build_equity_pnl_hover, build_exposure_treemap_items, build_sparkline, build_timeline_base,
        build_timeline_hover, timeline_hit_bucket,
    },
    config::{PortfolioRange, PortfolioScope, TimelineMetric, TimelineWindow},
    format::PRIVACY_MASK,
};

fn en_lang() -> LanguageState {
    let mut rt = ReactiveRuntime::new();
    LanguageState::new(&mut rt, Translate::new(embedded(), Locale::En))
}

fn sample_portfolio() -> HyperliquidPortfolio {
    HyperliquidPortfolio {
        periods: vec![HyperliquidPortfolioSeries {
            period: HyperliquidPortfolioPeriod::Week,
            account_value_history: vec![
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
                    value: Decimal::from(10_000),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_700_086_400_000).expect("ts"),
                    value: Decimal::from(12_500),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_700_172_800_000).expect("ts"),
                    value: Decimal::from(11_000),
                },
            ],
            pnl_history: vec![
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
                    value: Decimal::from(0),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_700_086_400_000).expect("ts"),
                    value: Decimal::from(2_500),
                },
                HyperliquidPortfolioPoint {
                    timestamp: UnixMillis::new(1_700_172_800_000).expect("ts"),
                    value: Decimal::from(1_000),
                },
            ],
            volume: Decimal::from(150_000),
        }],
    }
}

#[test]
fn sparkline_builds_mesh_and_polyline() {
    let theme = Theme::dark();
    let mut scratch = SceneScratch::default();
    let content = build_sparkline(
        &[100.0, 110.0, 105.0, 120.0],
        96.0,
        28.0,
        true,
        &theme,
        &mut scratch,
    );
    assert!(
        content
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::Mesh(_)))
    );
    assert!(
        content
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::Polyline(_)))
    );
}

#[test]
fn equity_and_drawdown_share_pixel_aligned_x_and_mask_privacy() {
    let theme = Theme::dark();
    let lang = en_lang();
    let mut scratch = SceneScratch::default();
    let pa = compute_portfolio_analytics(
        &sample_portfolio(),
        PortfolioRange::Week,
        PortfolioScope::Total,
    );

    let eq_base = build_equity_pnl_base(
        &pa,
        EquityChartMode::Equity,
        400.0,
        220.0,
        UtcOffset::UTC,
        true,
        &theme,
        &lang,
        &mut scratch,
    );
    let dd_base = build_drawdown_base(
        &pa,
        400.0,
        110.0,
        UtcOffset::UTC,
        &theme,
        &lang,
        &mut scratch,
    );

    assert!(eq_base.y_ticks.iter().all(|t| t.label == PRIVACY_MASK));
    assert!(
        eq_base
            .rest_hud
            .as_slice()
            .iter()
            .any(|t| t.value == PRIVACY_MASK)
    );
    assert_eq!(eq_base.plot.x, dd_base.plot.x);
    assert_eq!(eq_base.plot.width, dd_base.plot.width);

    let probe_x = 200.0;
    let eq_hover = build_equity_pnl_hover(
        &pa,
        EquityChartMode::Equity,
        &eq_base,
        probe_x,
        100.0,
        UtcOffset::UTC,
        true,
        &theme,
        &lang,
    )
    .expect("eq hover");
    let dd_hover =
        build_drawdown_hover(&pa, &dd_base, probe_x, 50.0, UtcOffset::UTC, &theme, &lang)
            .expect("dd hover");

    assert_eq!(eq_hover.hovered_index, dd_hover.hovered_index);
    assert!((eq_hover.snapped_x - dd_hover.snapped_x).abs() < 1e-4);
    assert_eq!(eq_hover.y_pill.1, PRIVACY_MASK);
}

#[test]
fn daily_coin_timeline_and_treemap_charts_build_and_mask() {
    let theme = Theme::dark();
    let lang = en_lang();
    let mut scratch = SceneScratch::default();

    let daily = vec![
        DailyPnlBar {
            day_start_ms: 1_700_000_000_000,
            realized_pnl: Decimal::from(500),
            fill_count: 3,
            volume_usd: Decimal::from(20_000),
        },
        DailyPnlBar {
            day_start_ms: 1_700_086_400_000,
            realized_pnl: Decimal::from(-200),
            fill_count: 2,
            volume_usd: Decimal::from(10_000),
        },
    ];
    let daily_base = build_daily_pnl_base(
        &daily,
        360.0,
        180.0,
        UtcOffset::UTC,
        true,
        &theme,
        &lang,
        &mut scratch,
    );
    assert!(daily_base.y_ticks.iter().all(|t| t.label == PRIVACY_MASK));
    let daily_hover = build_daily_pnl_hover(
        &daily,
        &daily_base,
        100.0,
        80.0,
        UtcOffset::UTC,
        true,
        &theme,
        &lang,
    )
    .expect("daily hover");
    assert_eq!(daily_hover.y_pill.1, PRIVACY_MASK);

    let coins = vec![
        CoinPnlAttribution {
            coin: SmolStr::new_static("BTC/USDC:USDC"),
            realized_pnl: Decimal::from(1_200),
            funding_pnl: Decimal::from(-50),
            net_pnl: Decimal::from(1_150),
            fill_count: 5,
        },
        CoinPnlAttribution {
            coin: SmolStr::new_static("ETH/USDC:USDC"),
            realized_pnl: Decimal::from(-300),
            funding_pnl: Decimal::from(20),
            net_pnl: Decimal::from(-280),
            fill_count: 2,
        },
    ];
    let coin_base = build_coin_pnl_base(&coins, 360.0, 180.0, &theme, &mut scratch);
    assert_eq!(coin_base.slots.len(), 2);
    let (hit_idx, _, hit_title, hit_lines) = build_coin_pnl_hover(
        &coins,
        &coin_base,
        coin_base.slots[0].y_center,
        true,
        &theme,
        &lang,
    )
    .expect("coin hover");
    assert_eq!(hit_idx, 0);
    assert_eq!(hit_title, "BTC/USDC:USDC");
    assert!(hit_lines.iter().all(|l| l.value == PRIVACY_MASK));

    let now = 1_750_000_000_000i64;
    let fill = HyperliquidUserFill {
        address: EvmAddress::from_bytes([1; 20]),
        listing: ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        tid: 1,
        oid: 1,
        hash: Some(EvmTxHash::from_bytes([1; 32])),
        timestamp: UnixMillis::new(now - 10_000).expect("ts"),
        side: TradeSide::Buy,
        quantity: Decimal::from(2),
        price: Decimal::from(50_000),
        start_position: Decimal::from(-1),
        closed_pnl: Decimal::from(250),
        fee: Decimal::from(5),
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: false,
        direction: Some(HyperliquidFillDirection::ShortToLong),
    };
    let tl = build_execution_timeline(&[fill], TimelineWindow::H6, now, 12);
    let tl_base = build_timeline_base(
        &tl,
        TimelineMetric::Notional,
        400.0,
        160.0,
        UtcOffset::UTC,
        true,
        &theme,
        &mut scratch,
    );
    assert_eq!(tl_base.buckets.len(), 12);
    let last_x = tl_base.buckets[11].center_x;
    let (hit_bucket, start_ms, end_ms) = timeline_hit_bucket(&tl_base, last_x).expect("hit");
    assert_eq!(hit_bucket, 11);
    assert!(end_ms >= start_ms);

    let tl_hover = build_timeline_hover(TimelineHoverParams {
        timeline: &tl,
        metric: TimelineMetric::Notional,
        base: &tl_base,
        local_x: last_x,
        local_y: 80.0,
        time_zone: UtcOffset::UTC,
        privacy_mode: true,
        theme: &theme,
        lang: &lang,
    })
    .expect("tl hover");
    assert_eq!(tl_hover.y_pill.1, PRIVACY_MASK);

    let perp = HyperliquidPerpetualState {
        positions: vec![HyperliquidPerpetualPosition {
            listing: ListingKey::new(
                VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                "BTC/USDC:USDC",
            ),
            dex: None,
            size: Decimal::ONE,
            side: PositionSide::Long,
            entry_price: Some(Decimal::from(50_000)),
            mark_price: Some(Decimal::from(52_000)),
            liquidation_price: None,
            position_value: Some(Decimal::from(52_000)),
            unrealized_pnl: Decimal::from(2_000),
            margin: Some(Decimal::from(5_000)),
            funding_since_open: Decimal::ZERO,
            leverage: None,
            return_on_equity: None,
            max_leverage: None,
        }],
        ..Default::default()
    };
    let spot = HyperliquidSpotState {
        balances: vec![HyperliquidSpotBalance {
            asset: SmolStr::new_static("USDC"),
            total: Decimal::from(1_000),
            hold: Decimal::ZERO,
            entry_ntl: None,
        }],
    };
    let exp = ExposureBreakdown {
        perp_rows: vec![PerpPositionValuation {
            index: 0,
            live_mark: Some(Decimal::from(52_000)),
            live_notional: Decimal::from(52_000),
            live_upnl: Decimal::from(2_000),
            live_roe_pct: Some(40.0),
            liq_distance_pct: None,
        }],
        spot_rows: vec![SpotBalanceValuation {
            index: 0,
            available: Decimal::from(1_000),
            live_price: Some(Decimal::ONE),
            value: Some(Decimal::from(1_000)),
            share_pct: Some(100.0),
            avg_entry: None,
            spot_upnl: None,
            spot_roe_pct: None,
            is_dust: false,
        }],
        ..Default::default()
    };
    let tree = build_exposure_treemap_items(&perp, &spot, &exp, true);
    assert_eq!(tree.len(), 2);
    assert_eq!(tree[0].title, "BTC/USDC:USDC");
    assert_eq!(tree[0].subtitle, "+40.00%");
    assert_eq!(tree[0].color, TreemapColor::up(1.0));
    assert!(tree[0].detail.is_empty() && !tree[0].highlighted && !tree[0].dimmed);
    assert_eq!(tree[1].color, TreemapColor::Neutral);
}

#[test]
fn hover_builders_handle_negative_and_nan_plot_rects() {
    let theme = Theme::dark();
    let lang = en_lang();
    let mut scratch = SceneScratch::default();
    let pf = sample_portfolio();
    let analytics = compute_portfolio_analytics(&pf, PortfolioRange::Week, PortfolioScope::Total);
    let mut eq_base = build_equity_pnl_base(
        &analytics,
        EquityChartMode::Equity,
        400.0,
        160.0,
        UtcOffset::UTC,
        false,
        &theme,
        &lang,
        &mut scratch,
    );
    let mut dd_base = build_drawdown_base(
        &analytics,
        400.0,
        160.0,
        UtcOffset::UTC,
        &theme,
        &lang,
        &mut scratch,
    );
    let daily_bars = vec![
        DailyPnlBar {
            day_start_ms: 1_700_000_000_000,
            realized_pnl: Decimal::from(120),
            fill_count: 3,
            volume_usd: Decimal::from(5_000),
        },
        DailyPnlBar {
            day_start_ms: 1_700_086_400_000,
            realized_pnl: Decimal::from(-40),
            fill_count: 1,
            volume_usd: Decimal::from(2_000),
        },
    ];
    let mut daily_base = build_daily_pnl_base(
        &daily_bars,
        400.0,
        160.0,
        UtcOffset::UTC,
        false,
        &theme,
        &lang,
        &mut scratch,
    );
    let now = 1_700_200_000_000_i64;
    let fill = HyperliquidUserFill {
        address: EvmAddress::from_bytes([1; 20]),
        listing: ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        tid: 1,
        oid: 1,
        hash: Some(EvmTxHash::from_bytes([1; 32])),
        timestamp: UnixMillis::new(now - 10_000).expect("ts"),
        side: TradeSide::Buy,
        quantity: Decimal::from(2),
        price: Decimal::from(50_000),
        start_position: Decimal::from(-1),
        closed_pnl: Decimal::from(250),
        fee: Decimal::from(5),
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: false,
        direction: Some(HyperliquidFillDirection::ShortToLong),
    };
    let tl = build_execution_timeline(&[fill], TimelineWindow::H6, now, 12);
    let mut tl_base = build_timeline_base(
        &tl,
        TimelineMetric::Notional,
        400.0,
        160.0,
        UtcOffset::UTC,
        false,
        &theme,
        &mut scratch,
    );

    for bad_plot in [
        PlotRect::new(8.0, 20.0, 200.0, -50.0),
        PlotRect::new(8.0, f32::NAN, 200.0, f32::NAN),
    ] {
        eq_base.plot = bad_plot;
        let eq_h = build_equity_pnl_hover(
            &analytics,
            EquityChartMode::Equity,
            &eq_base,
            100.0,
            50.0,
            UtcOffset::UTC,
            false,
            &theme,
            &lang,
        )
        .expect("eq hover");
        assert!(eq_h.crosshair_y.is_finite());

        dd_base.plot = bad_plot;
        let dd_h = build_drawdown_hover_at_index(
            &analytics,
            &dd_base,
            0,
            50.0,
            UtcOffset::UTC,
            &theme,
            &lang,
        )
        .expect("dd hover");
        assert!(dd_h.crosshair_y.is_finite());

        daily_base.plot = bad_plot;
        let daily_h = build_daily_pnl_hover(
            &daily_bars,
            &daily_base,
            100.0,
            50.0,
            UtcOffset::UTC,
            false,
            &theme,
            &lang,
        )
        .expect("daily hover");
        assert!(daily_h.crosshair_y.is_finite());

        tl_base.plot = bad_plot;
        let tl_h = build_timeline_hover(TimelineHoverParams {
            timeline: &tl,
            metric: TimelineMetric::Notional,
            base: &tl_base,
            local_x: 100.0,
            local_y: 50.0,
            time_zone: UtcOffset::UTC,
            privacy_mode: false,
            theme: &theme,
            lang: &lang,
        })
        .expect("tl hover");
        assert!(tl_h.crosshair_y.is_finite());
    }
}
