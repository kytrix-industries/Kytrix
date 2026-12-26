use ahash::AHashMap;
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    LocalizedLabel, MarketIndexAssetClass, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
    MarketIndexQuote,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::{ChartContent, ChartLayer},
    finance::plot_frame::PlotRect,
    math::{LogicalPoint, LogicalSize, px},
    theme::{MarketColorScheme, Theme},
};

use crate::{
    config::CompareAxis,
    model::{ComputedQuote, IntradayBuffer, QuotaStatus, ResolvedSession, TopicIdx, TopicRecord},
    scene::{
        ComparePlotData, CompareSeriesInput, CompareYAxisMode, InspectorPlotData, SparklineCache,
        SparklineSlot, UnitSparkSnapshot, batch_from_unit_snapshots, build_compare_base,
        build_compare_base_into, build_compare_hover, build_inspector_base,
        build_inspector_base_into, build_inspector_hover, solve_compare_y_axes,
    },
};

fn make_points(start_ms: i64, prices: &[f64]) -> Vec<MarketIndexIntradayPoint> {
    prices
        .iter()
        .enumerate()
        .map(|(i, &price)| MarketIndexIntradayPoint {
            timestamp_ms: UnixMillis::new(start_ms + i as i64 * 60_000).expect("ts"),
            price,
        })
        .collect()
}

#[test]
fn sparkline_cache_reuses_geometry_on_scroll_delta_y() {
    let theme = Theme::dark();
    let pts = make_points(1_700_000_000_000, &[100.0, 101.0, 100.5, 102.0]);
    let mut intraday = IntradayBuffer::default();
    intraday.apply_series(&MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: 100.0,
        is_previous_session: false,
        points: pts,
    });
    let q = MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: 102.0,
        open_price: 100.0,
        high_price: 102.0,
        low_price: 99.5,
        prev_close_price: 100.0,
        change_pct: 2.0,
        is_trading: true,
        timestamp_ms: UnixMillis::new(1_700_000_180_000).expect("ts"),
    };
    let topics = vec![TopicRecord {
        idx: TopicIdx(0),
        code: SmolStr::new_static("SPX"),
        category_code: SmolStr::new_static("us"),
        category_idx: None,
        name: LocalizedLabel {
            en: SmolStr::new_static("S&P 500"),
            zh: SmolStr::new_static("标普500"),
        },
        asset_class: MarketIndexAssetClass::EquityIndex,
        price_decimals: 2,
        market_id: None,
        currency: None,
        featured: true,
        selected: true,
        pinned: false,
        in_compare: false,
        quota: QuotaStatus::Active,
        quote: ComputedQuote::from_quote(&q, MarketIndexAssetClass::EquityIndex, 1),
        raw_quote: Some(q),
        intraday,
        session: ResolvedSession::default(),
    }];

    let mut cache = SparklineCache::new();
    let mut content = ChartContent::new();
    let slot_a = [SparklineSlot {
        topic: TopicIdx(0),
        chart_origin: LogicalPoint::new(px(10.0), px(20.0)),
        chart_size: LogicalSize::new(px(120.0), px(32.0)),
        range_origin: Some(LogicalPoint::new(px(10.0), px(54.0))),
        range_size: Some(LogicalSize::new(px(120.0), px(6.0))),
    }];
    cache.build_viewport_batch_into(
        &topics,
        &slot_a,
        &theme.palette,
        MarketColorScheme::International,
        &mut content,
    );
    assert_eq!(cache.resamples_total(), 1);
    assert_eq!(cache.cache_hits_total(), 0);
    assert!(!content.layers.is_empty());

    let slot_b = [SparklineSlot {
        topic: TopicIdx(0),
        chart_origin: LogicalPoint::new(px(10.0), px(64.0)),
        chart_size: LogicalSize::new(px(120.0), px(32.0)),
        range_origin: Some(LogicalPoint::new(px(10.0), px(98.0))),
        range_size: Some(LogicalSize::new(px(120.0), px(6.0))),
    }];
    cache.build_viewport_batch_into(
        &topics,
        &slot_b,
        &theme.palette,
        MarketColorScheme::International,
        &mut content,
    );
    assert_eq!(cache.resamples_total(), 1);
    assert_eq!(cache.cache_hits_total(), 1);

    let slot_wide_resize = [SparklineSlot {
        topic: TopicIdx(0),
        chart_origin: LogicalPoint::new(px(12.0), px(70.0)),
        chart_size: LogicalSize::new(px(220.0), px(40.0)),
        range_origin: None,
        range_size: None,
    }];
    cache.build_viewport_batch_into(
        &topics,
        &slot_wide_resize,
        &theme.palette,
        MarketColorScheme::International,
        &mut content,
    );
    assert_eq!(cache.resamples_total(), 1);
    assert_eq!(cache.cache_hits_total(), 2);

    let mut snaps: AHashMap<TopicIdx, UnitSparkSnapshot> = AHashMap::new();
    cache.sync_unit_snapshots(&[TopicIdx(0)], &mut snaps);
    let snap = snaps.get(&TopicIdx(0)).expect("unit snapshot");
    assert_eq!(snap.unit_pts.len(), 4);
    assert!(snap.positive);
    let ptr_before = snap.unit_pts.as_ptr();
    cache.sync_unit_snapshots(&[TopicIdx(0)], &mut snaps);
    assert_eq!(
        snaps
            .get(&TopicIdx(0))
            .expect("unchanged")
            .unit_pts
            .as_ptr(),
        ptr_before
    );
    let snap = snaps.get(&TopicIdx(0)).expect("unit snapshot");

    let mut relayout_chart = ChartContent::new();
    let relayout_slots = [(
        LogicalPoint::new(px(20.0), px(30.0)),
        LogicalSize::new(px(180.0), px(28.0)),
        snap,
    )];
    batch_from_unit_snapshots(&relayout_slots, &theme.palette, &mut relayout_chart);
    let polyline = relayout_chart
        .layers
        .iter()
        .find_map(|layer| match layer {
            ChartLayer::Polyline(line) => Some(line),
            _ => None,
        })
        .expect("polyline layer");
    assert_eq!(polyline.points.len(), 4);
    assert!((polyline.points[0].x.0 - 20.0).abs() < 1e-4);
    assert!((polyline.points[3].x.0 - 200.0).abs() < 1e-4);
    for pt in &polyline.points {
        assert!(pt.y.0 >= 32.0 - 1e-4 && pt.y.0 <= 56.0 + 1e-4);
    }

    let slot_compact = [SparklineSlot {
        topic: TopicIdx(0),
        chart_origin: LogicalPoint::new(px(10.0), px(64.0)),
        chart_size: LogicalSize::new(px(80.0), px(28.0)),
        range_origin: None,
        range_size: None,
    }];
    cache.build_viewport_batch_into(
        &topics,
        &slot_compact,
        &theme.palette,
        MarketColorScheme::International,
        &mut content,
    );
    assert_eq!(cache.resamples_total(), 2);
}

#[test]
fn dual_y_compare_solver_aligns_zero_line_for_asymmetric_inputs() {
    let theme = Theme::dark();
    let spx_pts = make_points(1_700_000_000_000, &[100.0, 104.0, 99.0]);
    let us10y_pts = make_points(1_700_000_000_000, &[4.00, 3.92, 4.02]);

    let inputs = [
        CompareSeriesInput {
            topic: TopicIdx(0),
            code: "SPX",
            asset_class: MarketIndexAssetClass::EquityIndex,
            color: theme.palette.chart_series[0],
            points: &spx_pts,
            prev_close_price: 100.0,
            session_window_ms: None,
        },
        CompareSeriesInput {
            topic: TopicIdx(1),
            code: "US10Y",
            asset_class: MarketIndexAssetClass::BondYield,
            color: theme.palette.chart_series[1],
            points: &us10y_pts,
            prev_close_price: 4.00,
            session_window_ms: None,
        },
    ];

    let mode = solve_compare_y_axes(&inputs);
    let plot = PlotRect::new(40.0, 10.0, 400.0, 180.0);
    match mode {
        CompareYAxisMode::DualPercentAndBps {
            left_pct,
            right_bps,
            ..
        } => {
            let y_pct = plot.value_to_y(0.0, left_pct.min, left_pct.max);
            let y_bps = plot.value_to_y(0.0, right_bps.min, right_bps.max);
            assert!((y_pct - y_bps).abs() <= 0.01);
        }
        other => panic!("expected dual y mode, got {other:?}"),
    }

    let mut base = ChartContent::new();
    let data = build_compare_base(
        &inputs,
        CompareAxis::Clock,
        UtcOffset::UTC,
        plot,
        &theme.palette,
        &mut base,
    );
    assert_eq!(data.series.len(), 2);
    assert!(!data.left_y_labels.is_empty());
    assert!(!data.right_y_labels.is_empty());

    let mut hover = ChartContent::new();
    let snap = build_compare_hover(&data, 200.0, UtcOffset::UTC, &theme.palette, &mut hover)
        .expect("hover snap");
    assert_eq!(snap.items.len(), 2);
    assert!(
        build_compare_hover(&data, 999.0, UtcOffset::UTC, &theme.palette, &mut hover).is_none()
    );
}

#[test]
fn inspector_chart_clamps_right_edge_x_labels_and_builds_hover() {
    let theme = Theme::dark();
    let pts = make_points(1_700_000_000_000, &[5000.0, 5020.0, 5010.0, 5040.0]);
    let plot = PlotRect::new(36.0, 8.0, 260.0, 120.0);
    let mut base = ChartContent::new();
    let data = build_inspector_base(
        &pts,
        5000.0,
        2,
        MarketIndexAssetClass::EquityIndex,
        true,
        false,
        UtcOffset::UTC,
        plot,
        &theme.palette,
        &mut base,
    );
    assert_eq!(data.x_labels.len(), 3);
    let last_x = data.x_labels[2].0;
    assert!(last_x <= plot.x + plot.width - 40.0 + 1e-4);

    let mut hover = ChartContent::new();
    let pt = build_inspector_hover(&data, 150.0, true, &theme.palette, &mut hover).expect("hover");
    assert!(pt.price >= 5000.0);
    let pt2 =
        build_inspector_hover(&data, 200.0, false, &theme.palette, &mut hover).expect("hover2");
    assert!(pt2.x >= pt.x);
}

#[test]
fn compare_and_inspector_into_reuse_buffers_and_support_negative_yield() {
    let theme = Theme::dark();
    let plot = PlotRect::new(40.0, 10.0, 320.0, 140.0);
    let neg_pts = make_points(1_700_000_000_000, &[-0.200, -0.180, -0.150]);
    let inputs = [CompareSeriesInput {
        topic: TopicIdx(0),
        code: "DE10Y",
        asset_class: MarketIndexAssetClass::BondYield,
        color: theme.palette.chart_series[0],
        points: &neg_pts,
        prev_close_price: -0.200,
        session_window_ms: None,
    }];

    let mut cmp_data = ComparePlotData::default();
    let mut cmp_chart = ChartContent::new();
    build_compare_base_into(
        &inputs,
        CompareAxis::Clock,
        UtcOffset::UTC,
        plot,
        &theme.palette,
        &mut cmp_data,
        &mut cmp_chart,
    );
    assert_eq!(cmp_data.series.len(), 1);
    assert_eq!(cmp_data.series[0].screen_pts.len(), 3);
    assert!((cmp_data.series[0].values[2] - 5.0).abs() < 1e-6);

    build_compare_base_into(
        &inputs,
        CompareAxis::Clock,
        UtcOffset::UTC,
        plot,
        &theme.palette,
        &mut cmp_data,
        &mut cmp_chart,
    );
    assert_eq!(cmp_data.series[0].screen_pts.len(), 3);

    let mut insp_data = InspectorPlotData::default();
    let mut insp_chart = ChartContent::new();
    build_inspector_base_into(
        &neg_pts,
        -0.200,
        3,
        MarketIndexAssetClass::BondYield,
        true,
        false,
        UtcOffset::UTC,
        plot,
        &theme.palette,
        &mut insp_data,
        &mut insp_chart,
    );
    assert_eq!(insp_data.screen_pts.len(), 3);
    build_inspector_base_into(
        &neg_pts,
        -0.200,
        3,
        MarketIndexAssetClass::BondYield,
        true,
        false,
        UtcOffset::UTC,
        plot,
        &theme.palette,
        &mut insp_data,
        &mut insp_chart,
    );
    assert_eq!(insp_data.screen_pts.len(), 3);
}
