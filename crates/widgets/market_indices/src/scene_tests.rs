use data_core::time::UnixMillis;
use kytrix_model::domains::{
    MarketIndexAssetClass, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    math::{LogicalRect, px},
    theme::Theme,
};

use crate::{
    config::{CompareAxis, HeatmapSizing, MarketIndicesConfig, MarketIndicesView},
    engine::{MarketIndicesEngine, MarketIndicesFilter, UniverseId},
    model::{
        IntradayBuffer, LocalizedMarketIndexName, MarketIndexCategory, MarketIndexDescriptor,
        MarketIndexDirection, MarketIndexQuote, MarketIndexTopic, MarketIndicesCatalog,
        SelectedMarketIndex,
    },
    scene::{
        CompareChartGeom, InspectorChartGeom, SceneScratch, TREEMAP_MIN_WEIGHT, build_range_bar,
        build_sparkline, compute_heatmap_layout_into,
    },
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

#[test]
fn sparkline_and_range_bar_produce_valid_chart_layers() {
    let theme = Theme::dark();
    let mut scratch = SceneScratch::new();
    let mut buf = IntradayBuffer::new(MarketIndexAssetClass::EquityIndex);
    buf.apply_series(
        &MarketIndexIntradaySeries {
            code: SmolStr::new_static("SPX"),
            prev_close_price: 5000.0,
            is_previous_session: false,
            points: vec![
                MarketIndexIntradayPoint {
                    timestamp_ms: ts(1_700_000_000_000),
                    price: 5005.0,
                },
                MarketIndexIntradayPoint {
                    timestamp_ms: ts(1_700_000_120_000),
                    price: 5020.0,
                },
            ],
        },
        MarketIndexAssetClass::EquityIndex,
    );
    let q = MarketIndexQuote {
        last_price: 5020.0,
        open_price: 5005.0,
        high_price: 5030.0,
        low_price: 4995.0,
        prev_close_price: 5000.0,
        change_pct: 0.4,
        is_trading: true,
        timestamp: ts(1_700_000_120_000),
    };
    let spark = build_sparkline(
        &mut scratch,
        &buf,
        Some(q),
        MarketIndexAssetClass::EquityIndex,
        80.0,
        24.0,
        &theme,
    );
    assert!(spark.layers.len() >= 3);

    let rb = build_range_bar(
        Some(q),
        MarketIndexAssetClass::EquityIndex,
        64.0,
        12.0,
        &theme,
    );
    assert_eq!(rb.layers.len(), 2);
    assert!(matches!(
        &rb.layers[0],
        ui::chart::ChartLayer::Bars(bars) if bars.len() == 3
    ));
}

#[test]
fn compare_and_inspector_geometries_cache_base_and_rebuild_only_on_change() {
    let theme = Theme::dark();
    let sel = vec![SelectedMarketIndex {
        topic: MarketIndexTopic::from_code("SPX").expect("t"),
        name: LocalizedMarketIndexName::new(
            SmolStr::new_static("S&P 500"),
            SmolStr::new_static("标普500"),
        )
        .expect("n"),
    }];
    let cat = MarketIndicesCatalog::new(
        1,
        vec![MarketIndexCategory {
            code: SmolStr::new_static("us"),
            name: LocalizedMarketIndexName::new(
                SmolStr::new_static("US"),
                SmolStr::new_static("美股"),
            )
            .expect("n"),
        }]
        .into(),
        vec![MarketIndexDescriptor {
            index: sel[0].clone(),
            category: SmolStr::new_static("us"),
            asset_class: MarketIndexAssetClass::EquityIndex,
            price_decimals: 2,
            market_id: None,
            currency: None,
            featured: true,
        }]
        .into(),
    );
    let cfg = MarketIndicesConfig::new(
        sel,
        Vec::new(),
        vec![MarketIndexTopic::from_code("SPX").expect("t")],
        MarketIndicesView::Compare,
        false,
        Vec::new(),
        None,
        HeatmapSizing::Equal,
        CompareAxis::Clock,
    )
    .expect("cfg");
    let mut engine = MarketIndicesEngine::new();
    engine.sync_universe(
        &cfg,
        Some(&cat),
        Some(10),
        None,
        ts(1_700_000_000_000),
        None,
        None,
    );
    engine.ingest_intraday_batch(&[MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: 5000.0,
        is_previous_session: false,
        points: vec![
            MarketIndexIntradayPoint {
                timestamp_ms: ts(1_700_000_000_000),
                price: 5010.0,
            },
            MarketIndexIntradayPoint {
                timestamp_ms: ts(1_700_000_120_000),
                price: 5050.0,
            },
        ],
    }]);
    engine.project_if_needed(
        &cfg,
        &MarketIndicesFilter::default(),
        i18n::locale::Locale::En,
        ts(1_700_000_120_000),
        true,
    );
    engine.resolve_compare(&cfg);

    let mut cmp = CompareChartGeom::new();
    assert!(cmp.rebuild_if_needed(
        engine.compare(),
        CompareAxis::Clock,
        UtcOffset::UTC,
        400.0,
        200.0,
        &theme,
    ));
    assert!(!cmp.rebuild_if_needed(
        engine.compare(),
        CompareAxis::Clock,
        UtcOffset::UTC,
        400.0,
        200.0,
        &theme,
    ));
    assert_eq!(cmp.build_count, 1);
    let (ov, readout) =
        cmp.build_crosshair_overlay(0.9, CompareAxis::Clock, UtcOffset::UTC, &theme);
    assert!(!ov.layers.is_empty());
    assert_eq!(readout.lines.len(), 1);
    assert_eq!(cmp.build_count, 1);

    let mut insp = InspectorChartGeom::new();
    assert!(insp.rebuild_if_needed(
        engine.intraday(UniverseId(0)),
        engine.quote(UniverseId(0)),
        MarketIndexAssetClass::EquityIndex,
        2,
        UtcOffset::UTC,
        320.0,
        180.0,
        &theme,
    ));
    assert!(!insp.rebuild_if_needed(
        engine.intraday(UniverseId(0)),
        engine.quote(UniverseId(0)),
        MarketIndexAssetClass::EquityIndex,
        2,
        UtcOffset::UTC,
        320.0,
        180.0,
        &theme,
    ));
    let i_ov = insp.build_crosshair_overlay(1, MarketIndexDirection::Up, &theme);
    assert!(!i_ov.layers.is_empty());

    let mut scratch = SceneScratch::new();
    compute_heatmap_layout_into(
        &engine,
        &[UniverseId(0)],
        LogicalRect::new(px(0.0), px(0.0), px(300.0), px(200.0)),
        true,
        &mut scratch,
    );
    assert_eq!(scratch.heatmap_tiles.len(), 1);
    assert!(scratch.treemap_weights[0] >= TREEMAP_MIN_WEIGHT);
}

#[test]
fn compare_snapped_indices_binary_search_matches_nearest_point() {
    let theme = Theme::dark();
    let sel = vec![SelectedMarketIndex {
        topic: MarketIndexTopic::from_code("SPX").expect("t"),
        name: LocalizedMarketIndexName::new(
            SmolStr::new_static("S&P 500"),
            SmolStr::new_static("标普500"),
        )
        .expect("n"),
    }];
    let cat = MarketIndicesCatalog::new(
        1,
        vec![MarketIndexCategory {
            code: SmolStr::new_static("us"),
            name: LocalizedMarketIndexName::new(
                SmolStr::new_static("US"),
                SmolStr::new_static("美股"),
            )
            .expect("n"),
        }]
        .into(),
        vec![MarketIndexDescriptor {
            index: sel[0].clone(),
            category: SmolStr::new_static("us"),
            asset_class: MarketIndexAssetClass::EquityIndex,
            price_decimals: 2,
            market_id: None,
            currency: None,
            featured: true,
        }]
        .into(),
    );
    let cfg = MarketIndicesConfig::new(
        sel,
        Vec::new(),
        vec![MarketIndexTopic::from_code("SPX").expect("t")],
        MarketIndicesView::Compare,
        false,
        Vec::new(),
        None,
        HeatmapSizing::Equal,
        CompareAxis::SessionProgress,
    )
    .expect("cfg");
    let mut engine = MarketIndicesEngine::new();
    engine.sync_universe(
        &cfg,
        Some(&cat),
        Some(10),
        None,
        ts(1_700_000_000_000),
        None,
        None,
    );
    let points: Vec<MarketIndexIntradayPoint> = (0..11i64)
        .map(|i| MarketIndexIntradayPoint {
            timestamp_ms: ts(1_700_000_000_000 + i * 120_000),
            price: 5000.0 + (i as f64) * 5.0,
        })
        .collect();
    engine.ingest_intraday_batch(&[MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: 5000.0,
        is_previous_session: false,
        points,
    }]);
    engine.project_if_needed(
        &cfg,
        &MarketIndicesFilter::default(),
        i18n::locale::Locale::En,
        ts(1_700_001_200_000),
        true,
    );
    engine.resolve_compare(&cfg);

    let mut cmp = CompareChartGeom::new();
    assert!(cmp.rebuild_if_needed(
        engine.compare(),
        CompareAxis::SessionProgress,
        UtcOffset::UTC,
        500.0,
        200.0,
        &theme,
    ));

    let mut snapped = [0usize; crate::config::MAX_COMPARE_SERIES];
    assert_eq!(cmp.snapped_indices(0.0, &mut snapped), 1);
    assert_eq!(snapped[0], 0);
    assert_eq!(cmp.snapped_indices(0.04, &mut snapped), 1);
    assert_eq!(snapped[0], 0);
    assert_eq!(cmp.snapped_indices(0.06, &mut snapped), 1);
    assert_eq!(snapped[0], 1);
    assert_eq!(cmp.snapped_indices(0.5, &mut snapped), 1);
    assert_eq!(snapped[0], 5);
    assert_eq!(cmp.snapped_indices(1.0, &mut snapped), 1);
    assert_eq!(snapped[0], 10);
}
