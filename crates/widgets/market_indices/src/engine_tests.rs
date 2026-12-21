use std::sync::Arc;

use ahash::AHashSet;
use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::domains::{
    MarketIndexAssetClass, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
};
use smol_str::SmolStr;

use crate::{
    config::{
        CompareAxis, HeatmapSizing, MarketIndicesConfig, MarketIndicesSort,
        MarketIndicesSortColumn, MarketIndicesView, SortDirection,
    },
    engine::{
        MarketIndicesEngine, MarketIndicesFilter, ProjectedRow, QuotaStatus, SORT_THROTTLE_MS,
        SelectorScope, UniverseId, filter_catalog_indices_into,
    },
    model::{
        LocalizedMarketIndexName, MarketIndexCategory, MarketIndexDescriptor, MarketIndexQuote,
        MarketIndexTopic, MarketIndicesCatalog, SelectedMarketIndex,
    },
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_selected(code: &str) -> SelectedMarketIndex {
    SelectedMarketIndex {
        topic: MarketIndexTopic::from_code(code).expect("topic"),
        name: LocalizedMarketIndexName::new(SmolStr::new(code), SmolStr::new(code)).expect("name"),
    }
}

fn make_catalog(entries: &[(&str, &str, MarketIndexAssetClass, bool)]) -> MarketIndicesCatalog {
    let mut categories = Vec::new();
    let mut seen_cats = AHashSet::new();
    let mut indices = Vec::new();
    for &(code, cat, ac, featured) in entries {
        if seen_cats.insert(cat) {
            categories.push(MarketIndexCategory {
                code: SmolStr::new(cat),
                name: LocalizedMarketIndexName::new(SmolStr::new(cat), SmolStr::new(cat))
                    .expect("cat name"),
            });
        }
        indices.push(MarketIndexDescriptor {
            index: make_selected(code),
            category: SmolStr::new(cat),
            asset_class: ac,
            price_decimals: if ac == MarketIndexAssetClass::BondYield {
                3
            } else {
                2
            },
            market_id: Some(SmolStr::new_static("XNYS")),
            currency: Some(SmolStr::new_static("USD")),
            featured,
        });
    }
    MarketIndicesCatalog {
        revision: 1,
        categories: categories.into(),
        indices: indices.into(),
    }
}

#[test]
fn pinned_first_quota_partition_and_trim_preserve_pinned() {
    let selection: Vec<SelectedMarketIndex> = ["A", "B", "C", "D"]
        .into_iter()
        .map(make_selected)
        .collect();
    let pinned = vec![selection[2].topic.clone(), selection[3].topic.clone()];
    let cfg = MarketIndicesConfig::new(
        selection.clone(),
        pinned,
        Vec::new(),
        MarketIndicesView::Grid,
        false,
        Vec::new(),
        None,
        HeatmapSizing::Equal,
        CompareAxis::Clock,
    )
    .expect("cfg");
    let catalog = make_catalog(&[
        ("A", "us", MarketIndexAssetClass::EquityIndex, false),
        ("B", "us", MarketIndexAssetClass::EquityIndex, false),
        ("C", "us", MarketIndexAssetClass::EquityIndex, true),
        ("D", "us", MarketIndexAssetClass::EquityIndex, true),
    ]);

    let mut engine = MarketIndicesEngine::new();
    engine.sync_universe(&cfg, Some(&catalog), Some(2), None, ts(1_000), None, None);

    assert_eq!(
        engine.quota_status(UniverseId(0)),
        QuotaStatus::QuotaOverflow
    );
    assert_eq!(
        engine.quota_status(UniverseId(1)),
        QuotaStatus::QuotaOverflow
    );
    assert_eq!(engine.quota_status(UniverseId(2)), QuotaStatus::Active);
    assert_eq!(engine.quota_status(UniverseId(3)), QuotaStatus::Active);
    assert_eq!(engine.overflow_count(), 2);
    assert_eq!(engine.active_topics().len(), 2);

    let trimmed = engine.trim_selection_to_quota(&selection, 2);
    assert_eq!(trimmed.len(), 2);
    assert_eq!(trimmed[0].topic.code(), "C");
    assert_eq!(trimmed[1].topic.code(), "D");
}

#[test]
fn sort_throttle_defers_resorting_until_500ms_and_compare_normalizes_bond_yield() {
    let selection = vec![make_selected("SPX"), make_selected("US10Y")];
    let cfg = MarketIndicesConfig::new(
        selection,
        Vec::new(),
        vec![
            MarketIndexTopic::from_code("SPX").expect("t"),
            MarketIndexTopic::from_code("US10Y").expect("t"),
        ],
        MarketIndicesView::Table,
        false,
        Vec::new(),
        Some(MarketIndicesSort {
            column: MarketIndicesSortColumn::ChangePercent,
            direction: SortDirection::Desc,
        }),
        HeatmapSizing::Equal,
        CompareAxis::Clock,
    )
    .expect("cfg");
    let catalog = make_catalog(&[
        ("SPX", "us", MarketIndexAssetClass::EquityIndex, true),
        ("US10Y", "rates", MarketIndexAssetClass::BondYield, true),
    ]);

    let mut engine = MarketIndicesEngine::new();
    engine.sync_universe(&cfg, Some(&catalog), Some(10), None, ts(1_000), None, None);
    let filter = MarketIndicesFilter::default();

    engine.ingest_quotes(
        &[
            (
                MarketIndexTopic::from_code("SPX").expect("t"),
                MarketIndexQuote {
                    last_price: 5100.0,
                    open_price: 5000.0,
                    high_price: 5100.0,
                    low_price: 5000.0,
                    prev_close_price: 5000.0,
                    change_pct: 2.0,
                    is_trading: true,
                    timestamp: ts(1_000),
                },
            ),
            (
                MarketIndexTopic::from_code("US10Y").expect("t"),
                MarketIndexQuote {
                    last_price: 4.10,
                    open_price: 4.00,
                    high_price: 4.10,
                    low_price: 4.00,
                    prev_close_price: 4.00,
                    change_pct: 2.5,
                    is_trading: true,
                    timestamp: ts(1_000),
                },
            ),
        ],
        None,
        ts(1_000),
    );
    assert!(engine.project_if_needed(&cfg, &filter, Locale::En, ts(1_000), false));
    assert_eq!(engine.projected()[0], ProjectedRow::Item(UniverseId(1)));

    engine.ingest_quotes(
        &[(
            MarketIndexTopic::from_code("SPX").expect("t"),
            MarketIndexQuote {
                last_price: 5250.0,
                open_price: 5000.0,
                high_price: 5250.0,
                low_price: 5000.0,
                prev_close_price: 5000.0,
                change_pct: 5.0,
                is_trading: true,
                timestamp: ts(1_200),
            },
        )],
        None,
        ts(1_200),
    );
    engine.project_if_needed(&cfg, &filter, Locale::En, ts(1_200), false);
    assert!(engine.is_sort_pending_throttle());
    assert_eq!(engine.projected()[0], ProjectedRow::Item(UniverseId(1)));

    assert!(engine.project_if_needed(
        &cfg,
        &filter,
        Locale::En,
        ts(1_000 + SORT_THROTTLE_MS),
        false
    ));
    assert!(!engine.is_sort_pending_throttle());
    assert_eq!(engine.projected()[0], ProjectedRow::Item(UniverseId(0)));

    engine.ingest_intraday_batch(&[MarketIndexIntradaySeries {
        code: SmolStr::new_static("US10Y"),
        prev_close_price: 4.00,
        is_previous_session: false,
        points: vec![MarketIndexIntradayPoint {
            timestamp_ms: ts(1_200),
            price: 4.10,
        }],
    }]);
    engine.project_if_needed(&cfg, &filter, Locale::En, ts(2_000), true);
    assert!(engine.compare().has_bond_yield);
    assert!((engine.compare().series[1].last_norm_value - 10.0).abs() < 1e-6);
}

#[test]
fn global_catalog_search_and_virtual_scopes_work_across_categories() {
    let catalog = make_catalog(&[
        ("SPX", "us", MarketIndexAssetClass::EquityIndex, true),
        ("HSI", "asia", MarketIndexAssetClass::EquityIndex, false),
        ("US10Y", "rates", MarketIndexAssetClass::BondYield, true),
    ]);
    let mut selected = AHashSet::new();
    selected.insert(MarketIndexTopic::from_code("HSI").expect("t"));
    let mut out = Vec::new();

    filter_catalog_indices_into(&catalog, SelectorScope::All, "10Y", &selected, &mut out);
    assert_eq!(out, vec![2]);

    filter_catalog_indices_into(&catalog, SelectorScope::Featured, "", &selected, &mut out);
    assert_eq!(out, vec![0, 2]);

    filter_catalog_indices_into(&catalog, SelectorScope::Selected, "", &selected, &mut out);
    assert_eq!(out, vec![1]);

    filter_catalog_indices_into(
        &catalog,
        SelectorScope::Category("asia"),
        "",
        &selected,
        &mut out,
    );
    assert_eq!(out, vec![1]);

    let _ = Arc::strong_count(&catalog.indices);
}
