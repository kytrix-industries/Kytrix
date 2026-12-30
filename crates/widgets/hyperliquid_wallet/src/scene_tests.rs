use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    canvas::CanvasLayer,
    theme::{MarketColorScheme, TerminalPalette},
};

use crate::{
    analytics::{
        CoinPnlAttribution, DailyPnlBucket, DrawdownPoint, ExposureRiskSummary, ExposureTileData,
    },
    format::PRIVACY_MASK,
    scene::{
        SceneScratch, build_coin_net_pnl_chart, build_compact_overview_curve,
        build_daily_net_pnl_chart, build_drawdown_chart, build_equity_pnl_chart,
        build_exposure_chart_data, build_hover_overlay, hit_test_bar_index, hit_test_coin_bar,
        snap_hover_timestamp,
    },
};

#[test]
fn all_four_charts_and_compact_curve_produce_real_axes_and_layers() {
    let pal = TerminalPalette::resolve(MarketColorScheme::International);
    let mut scratch = SceneScratch::default();
    let series = vec![
        (1_700_000_000_000, 100_000.0),
        (1_700_086_400_000, 112_500.0),
        (1_700_172_800_000, 108_000.0),
        (1_700_259_200_000, 125_000.0),
    ];

    let eq = build_equity_pnl_chart(
        &series,
        480.0,
        200.0,
        &pal,
        false,
        false,
        UtcOffset::UTC,
        &mut scratch,
    );
    assert!(!eq.axes.y_ticks.is_empty());
    assert!(!eq.axes.x_ticks.is_empty());
    assert!(
        eq.content
            .layers
            .iter()
            .any(|l| matches!(l, CanvasLayer::Mesh(_)))
    );
    assert!(
        eq.content
            .layers
            .iter()
            .any(|l| matches!(l, CanvasLayer::Polyline(_)))
    );

    let eq_priv = build_equity_pnl_chart(
        &series,
        480.0,
        200.0,
        &pal,
        false,
        true,
        UtcOffset::UTC,
        &mut scratch,
    );
    assert!(
        eq_priv
            .axes
            .y_ticks
            .iter()
            .all(|t| t.label.as_str() == PRIVACY_MASK)
    );

    let dd_pts = vec![
        DrawdownPoint {
            timestamp_ms: 1_700_000_000_000,
            drawdown_pct: 0.0,
            drawdown_usd: 0.0,
        },
        DrawdownPoint {
            timestamp_ms: 1_700_086_400_000,
            drawdown_pct: -4.2,
            drawdown_usd: -4_200.0,
        },
        DrawdownPoint {
            timestamp_ms: 1_700_172_800_000,
            drawdown_pct: -8.5,
            drawdown_usd: -8_500.0,
        },
    ];
    let dd = build_drawdown_chart(&dd_pts, 480.0, 96.0, &pal, UtcOffset::UTC, &mut scratch);
    assert!(!dd.axes.y_ticks.is_empty());
    assert!(dd.axes.y_ticks.iter().all(|t| t.label.ends_with('%')));

    let risk = ExposureRiskSummary {
        long_notional: 80_000.0,
        short_notional: 20_000.0,
        gross_notional: 100_000.0,
        net_notional: 60_000.0,
        long_ratio: 0.8,
        margin_usage_pct: 32.0,
        ltv_pct: Some(15.0),
        eff_leverage: 2.5,
        treemap_tiles: vec![ExposureTileData {
            coin: SmolStr::new("BTC"),
            notional_usd: 80_000.0,
            signed_notional_usd: 80_000.0,
            upnl_usd: 4_000.0,
            roe_pct: 20.0,
            share_pct: 80.0,
        }],
    };
    let exp = build_exposure_chart_data(&risk, true);
    assert_eq!(exp.treemap_items.len(), 1);
    assert_eq!(exp.treemap_items[0].detail.as_str(), PRIVACY_MASK);
    assert!(exp.treemap_items[0].subtitle.contains('%'));

    let daily = vec![
        DailyPnlBucket {
            day_start_ms: 1_700_000_000_000,
            realized_trading_pnl: 1_200.0,
            funding_pnl: 50.0,
            fees: 20.0,
            net_pnl: 1_230.0,
            fill_count: 4,
        },
        DailyPnlBucket {
            day_start_ms: 1_700_086_400_000,
            realized_trading_pnl: -600.0,
            funding_pnl: -10.0,
            fees: 15.0,
            net_pnl: -625.0,
            fill_count: 2,
        },
    ];
    let d_chart = build_daily_net_pnl_chart(
        &daily,
        480.0,
        200.0,
        &pal,
        false,
        UtcOffset::UTC,
        &mut scratch,
    );
    assert!(
        d_chart
            .content
            .layers
            .iter()
            .any(|l| matches!(l, CanvasLayer::Bars(_)))
    );
    assert!(!d_chart.axes.y_ticks.is_empty());
    assert!(!d_chart.axes.x_ticks.is_empty());

    let coins = vec![
        CoinPnlAttribution {
            coin: SmolStr::new("BTC"),
            realized_trading_pnl: 5_000.0,
            funding_pnl: 200.0,
            fees: 100.0,
            net_pnl: 5_100.0,
            long_pnl: 5_000.0,
            short_pnl: 0.0,
            fill_count: 10,
        },
        CoinPnlAttribution {
            coin: SmolStr::new("ETH"),
            realized_trading_pnl: -1_500.0,
            funding_pnl: -50.0,
            fees: 50.0,
            net_pnl: -1_600.0,
            long_pnl: 0.0,
            short_pnl: -1_500.0,
            fill_count: 5,
        },
    ];
    let (c_chart, hit_boxes) =
        build_coin_net_pnl_chart(&coins, 12, 480.0, 200.0, &pal, false, &mut scratch);
    assert_eq!(hit_boxes.len(), 2);
    assert_eq!(
        hit_test_coin_bar(&hit_boxes, (hit_boxes[1].x_min + hit_boxes[1].x_max) * 0.5),
        Some(1)
    );
    assert_eq!(
        hit_test_bar_index(2, c_chart.plot, c_chart.plot.x + 10.0),
        Some(0)
    );

    let compact = build_compact_overview_curve(
        &series,
        320.0,
        110.0,
        &pal,
        false,
        UtcOffset::UTC,
        &mut scratch,
    );
    assert!(!compact.axes.y_ticks.is_empty());
}

#[test]
fn hover_timestamp_snap_and_overlay_work_in_log_n() {
    let pal = TerminalPalette::resolve(MarketColorScheme::International);
    let mut scratch = SceneScratch::default();
    let series: Vec<(i64, f64)> = (0..100)
        .map(|i| {
            (
                1_700_000_000_000 + i * 3_600_000,
                10_000.0 + i as f64 * 25.0,
            )
        })
        .collect();
    let chart = build_equity_pnl_chart(
        &series,
        500.0,
        200.0,
        &pal,
        false,
        false,
        UtcOffset::UTC,
        &mut scratch,
    );
    let mid_x = chart.plot.x + chart.plot.width * 0.5;
    let (idx, x, y) =
        snap_hover_timestamp(&series, chart.plot, chart.y_min, chart.y_max, mid_x).expect("snap");
    assert!((48..=51).contains(&idx));
    assert!(x >= chart.plot.x && x <= chart.plot.x + chart.plot.width);
    assert!(y >= chart.plot.y && y <= chart.plot.y + chart.plot.height);

    let overlay = build_hover_overlay(chart.plot, x, y, pal.accent, pal.divider);
    assert_eq!(overlay.layers.len(), 2);
    assert!(snap_hover_timestamp(&series, chart.plot, chart.y_min, chart.y_max, -10.0).is_none());
}
