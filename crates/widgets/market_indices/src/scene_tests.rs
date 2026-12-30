use data_core::time::UnixMillis;
use kytrix_model::domains::{
    FiniteF64, LocalizedLabel, MarketIndexAssetClass, MarketIndexIntradayPoint,
    MarketIndexIntradaySeries, MarketIndexQuote,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    canvas::{CanvasContent, CanvasLayer},
    controls::{
        plot::scale::{AxisScale, PlotRect},
        sparkline::build_sparkline_canvas_into,
    },
    theme::Theme,
};

use crate::{
    config::CompareAxis,
    model::{ComputedQuote, IntradayBuffer, QuotaStatus, ResolvedSession, TopicIdx, TopicRecord},
    scene::{
        ComparePlotData, CompareSeriesInput, CompareYAxisMode, InspectorPlotData,
        build_compare_base, build_compare_base_into, build_compare_hover, build_inspector_base,
        build_inspector_base_into, build_inspector_hover, resolve_topic_sparkline,
        solve_compare_y_axes,
    },
};

fn fin(v: f64) -> FiniteF64 {
    FiniteF64::new(v).expect("finite")
}

fn make_points(start_ms: i64, prices: &[f64]) -> Vec<MarketIndexIntradayPoint> {
    prices
        .iter()
        .enumerate()
        .map(|(i, &price)| MarketIndexIntradayPoint {
            timestamp_ms: UnixMillis::new(start_ms + i as i64 * 60_000).expect("ts"),
            price: fin(price),
        })
        .collect()
}

fn make_topic(
    code: &'static str,
    asset_class: MarketIndexAssetClass,
    quote: Option<MarketIndexQuote>,
    intraday: IntradayBuffer,
) -> TopicRecord {
    let computed = quote
        .as_ref()
        .and_then(|q| ComputedQuote::from_quote(q, asset_class, 1));
    TopicRecord {
        idx: TopicIdx(0),
        code: SmolStr::new_static(code),
        category_code: SmolStr::new_static("us"),
        category_idx: None,
        name: LocalizedLabel {
            en: SmolStr::new_static(code),
            zh: SmolStr::new_static(code),
        },
        asset_class,
        price_decimals: 2,
        market_id: None,
        currency: None,
        featured: true,
        selected: true,
        pinned: false,
        in_compare: false,
        quota: QuotaStatus::Active,
        quote: computed,
        raw_quote: quote,
        intraday,
        session: ResolvedSession::default(),
    }
}

#[test]
fn resolve_topic_sparkline_supports_intraday_quote_fallback_and_negative_yield() {
    let theme = Theme::dark();
    let pts = make_points(1_700_000_000_000, &[100.0, 101.0, 100.5, 102.0]);
    let mut intraday = IntradayBuffer::default();
    intraday.apply_series(&MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: fin(100.0),
        is_previous_session: false,
        points: pts,
    });
    let q = MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: fin(102.0),
        open_price: fin(100.0),
        high_price: fin(102.0),
        low_price: fin(99.5),
        prev_close_price: fin(100.0),
        change_pct: fin(2.0),
        is_trading: true,
        timestamp_ms: UnixMillis::new(1_700_000_180_000).expect("ts"),
    };
    let rec = make_topic("SPX", MarketIndexAssetClass::EquityIndex, Some(q), intraday);

    let sp = resolve_topic_sparkline(&rec, &theme.palette);
    assert!(!sp.is_empty());
    assert_eq!(sp.values().len(), 4);
    assert_eq!(sp.reference, Some(100.0));
    let mut content = CanvasContent::new();
    build_sparkline_canvas_into(140.0, 28.0, sp.data(), sp.style, &mut content);
    let poly = content
        .layers
        .iter()
        .find_map(|l| match l {
            CanvasLayer::Polyline(line) => Some(line),
            _ => None,
        })
        .expect("sparkline polyline");
    assert_eq!(poly.points.len(), 4);
    assert!((poly.points[0].x.0 - 0.0).abs() < 1e-4);
    assert!((poly.points[3].x.0 - 140.0).abs() < 1e-4);
    for pt in &poly.points {
        assert!(pt.y.0 >= 2.0 - 1e-4 && pt.y.0 <= 26.0 + 1e-4);
    }

    let neg_q = MarketIndexQuote {
        code: SmolStr::new_static("DE10Y"),
        last_price: fin(-0.150),
        open_price: fin(-0.200),
        high_price: fin(-0.100),
        low_price: fin(-0.250),
        prev_close_price: fin(-0.200),
        change_pct: fin(25.0),
        is_trading: true,
        timestamp_ms: UnixMillis::new(1_700_000_180_000).expect("ts"),
    };
    let fallback_rec = make_topic(
        "DE10Y",
        MarketIndexAssetClass::BondYield,
        Some(neg_q),
        IntradayBuffer::default(),
    );
    let fb = resolve_topic_sparkline(&fallback_rec, &theme.palette);
    assert!(!fb.is_empty());
    assert_eq!(fb.values(), &[-0.200, -0.150]);
    assert_eq!(fb.reference, Some(-0.200));
    build_sparkline_canvas_into(60.0, 22.0, fb.data(), fb.style, &mut content);
    let fb_poly = content
        .layers
        .iter()
        .find_map(|l| match l {
            CanvasLayer::Polyline(line) => Some(line),
            _ => None,
        })
        .expect("fallback polyline");
    assert_eq!(fb_poly.points.len(), 2);

    let empty_rec = make_topic(
        "EMPTY",
        MarketIndexAssetClass::EquityIndex,
        None,
        IntradayBuffer::default(),
    );
    assert!(resolve_topic_sparkline(&empty_rec, &theme.palette).is_empty());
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
            let y_pct = plot.value_to_y(0.0, left_pct.min, left_pct.max, AxisScale::Linear);
            let y_bps = plot.value_to_y(0.0, right_bps.min, right_bps.max, AxisScale::Linear);
            assert!((y_pct - y_bps).abs() <= 0.01);
        }
        other => panic!("expected dual y mode, got {other:?}"),
    }

    let mut base = CanvasContent::new();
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

    let mut hover = CanvasContent::new();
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
    let mut base = CanvasContent::new();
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

    let mut hover = CanvasContent::new();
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
    let mut cmp_chart = CanvasContent::new();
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
    let mut insp_chart = CanvasContent::new();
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
