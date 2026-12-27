use data_core::time::UnixMillis;
use kytrix_model::{
    calendar::{CalendarSourceTier, MarketCalendarState, test_default_calendar},
    domains::{
        AsciiCode8, AsciiCode16, FiniteF64, LocalizedLabel, MarketIndexAssetClass,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexQuote, MarketIndicesCatalog,
    },
};
use smol_str::SmolStr;

use crate::{
    config::{
        MarketIndicesConfig, MarketIndicesView, SelectedIndexEntry, SortColumn, SortDirection,
    },
    engine::{
        CompareToggleResult, DirectionFilter, MarketIndicesEngine, ProjectedRow, SelectorDraft,
        SelectorRail, StatusFilter,
    },
    flash::TickFlashTracker,
    model::QuotaStatus,
};

fn sample_catalog() -> MarketIndicesCatalog {
    MarketIndicesCatalog {
        revision: 1,
        categories: vec![
            MarketIndexCategory {
                code: SmolStr::new_static("us"),
                name: LocalizedLabel {
                    en: SmolStr::new_static("US Equities"),
                    zh: SmolStr::new_static("美股指数"),
                },
            },
            MarketIndexCategory {
                code: SmolStr::new_static("eu"),
                name: LocalizedLabel {
                    en: SmolStr::new_static("Europe"),
                    zh: SmolStr::new_static("欧洲指数"),
                },
            },
        ],
        indices: vec![
            MarketIndexDefinition {
                code: SmolStr::new_static("SPX"),
                category: SmolStr::new_static("us"),
                name: LocalizedLabel {
                    en: SmolStr::new_static("S&P 500"),
                    zh: SmolStr::new_static("标普500"),
                },
                asset_class: MarketIndexAssetClass::EquityIndex,
                price_decimals: 2,
                market_id: Some(AsciiCode16::new_static("XNYS")),
                currency: Some(AsciiCode8::new_static("USD")),
                featured: true,
            },
            MarketIndexDefinition {
                code: SmolStr::new_static("NDX"),
                category: SmolStr::new_static("us"),
                name: LocalizedLabel {
                    en: SmolStr::new_static("Nasdaq 100"),
                    zh: SmolStr::new_static("纳斯达克100"),
                },
                asset_class: MarketIndexAssetClass::EquityIndex,
                price_decimals: 2,
                market_id: Some(AsciiCode16::new_static("XNAS")),
                currency: Some(AsciiCode8::new_static("USD")),
                featured: true,
            },
            MarketIndexDefinition {
                code: SmolStr::new_static("DJI"),
                category: SmolStr::new_static("us"),
                name: LocalizedLabel {
                    en: SmolStr::new_static("Dow Jones"),
                    zh: SmolStr::new_static("道琼斯"),
                },
                asset_class: MarketIndexAssetClass::EquityIndex,
                price_decimals: 2,
                market_id: Some(AsciiCode16::new_static("XNYS")),
                currency: Some(AsciiCode8::new_static("USD")),
                featured: false,
            },
            MarketIndexDefinition {
                code: SmolStr::new_static("UKX"),
                category: SmolStr::new_static("eu"),
                name: LocalizedLabel {
                    en: SmolStr::new_static("FTSE 100"),
                    zh: SmolStr::new_static("富时100"),
                },
                asset_class: MarketIndexAssetClass::EquityIndex,
                price_decimals: 2,
                market_id: Some(AsciiCode16::new_static("XLON")),
                currency: Some(AsciiCode8::new_static("GBP")),
                featured: true,
            },
        ],
    }
}

fn sel(code: &str) -> SelectedIndexEntry {
    SelectedIndexEntry {
        code: SmolStr::new(code),
        name: LocalizedLabel {
            en: SmolStr::new(code),
            zh: SmolStr::new(code),
        },
    }
}

fn quote(code: &str, last: f64, pct: f64, ts_ms: i64) -> MarketIndexQuote {
    MarketIndexQuote {
        code: SmolStr::new(code),
        last_price: FiniteF64::new(last).expect("finite"),
        open_price: FiniteF64::new(last).expect("finite"),
        high_price: FiniteF64::new(last + 5.0).expect("finite"),
        low_price: FiniteF64::new(last - 5.0).expect("finite"),
        prev_close_price: FiniteF64::new(last / (1.0 + pct / 100.0)).expect("finite"),
        change_pct: FiniteF64::new(pct).expect("finite"),
        is_trading: true,
        timestamp_ms: UnixMillis::new(ts_ms).expect("ts"),
    }
}

#[test]
fn quota_partition_prioritizes_pinned_and_excludes_overflow_from_breadth() {
    let cfg = MarketIndicesConfig {
        selection: vec![sel("SPX"), sel("NDX"), sel("DJI"), sel("UKX")],
        pinned: vec![SmolStr::new_static("UKX")],
        ..Default::default()
    };
    let mut engine = MarketIndicesEngine::new(cfg, 2);
    let _ = engine.set_catalog(sample_catalog());
    assert_eq!(
        engine.active_codes(),
        &[SmolStr::new_static("UKX"), SmolStr::new_static("SPX")]
    );
    assert_eq!(
        engine.topic_by_code("DJI").expect("dji").quota,
        QuotaStatus::Overflow
    );

    let mut flash = TickFlashTracker::new();
    engine.ingest_quote(quote("UKX", 8100.0, 1.5, 1_000), 1.0, false, &mut flash);
    engine.ingest_quote(quote("SPX", 5500.0, -0.8, 1_000), 1.0, false, &mut flash);
    engine.ingest_quote(quote("DJI", 40000.0, 3.0, 1_000), 1.0, false, &mut flash);
    engine.project(false, 1_000, true);

    let b = engine.breadth();
    assert_eq!(b.up, 1);
    assert_eq!(b.down, 1);
    assert_eq!(b.flat, 0);
    assert_eq!(b.active_count, 2);
    assert_eq!(b.overflow_count, 2);
    assert!((b.up_ratio - 0.5).abs() < 1e-6);
    assert_eq!(
        b.top_gainer.expect("gainer").0,
        engine.topic_idx_by_code("UKX").expect("ukx")
    );
}

#[test]
fn grouped_bands_and_within_band_reorder_respect_category_and_pin_boundaries() {
    let cfg = MarketIndicesConfig {
        selection: vec![sel("SPX"), sel("UKX"), sel("NDX"), sel("DJI")],
        pinned: vec![SmolStr::new_static("SPX"), SmolStr::new_static("DJI")],
        ..Default::default()
    };
    let mut engine = MarketIndicesEngine::new(cfg, 10);
    let _ = engine.set_catalog(sample_catalog());
    engine.project(false, 1_000, true);

    let bands = &engine.projection().bands;
    assert_eq!(bands.len(), 3);
    assert!(bands[0].pinned);
    assert_eq!(bands[0].end - bands[0].start, 2);
    assert!(!bands[1].pinned);
    assert_eq!(bands[1].end - bands[1].start, 1);
    assert!(!bands[2].pinned);

    assert!(engine.can_drag_reorder(0));
    assert!(!engine.can_drag_reorder(1));
    assert!(engine.reorder_within_band(0, 0, 99));
    engine.project(false, 1_000, true);
    let first_two: Vec<_> = engine.projection().visible_items[0..2]
        .iter()
        .map(|&idx| engine.topic(idx).expect("t").code.clone())
        .collect();
    assert_eq!(
        first_two,
        vec![SmolStr::new_static("DJI"), SmolStr::new_static("SPX")]
    );
    assert_eq!(
        engine.config.pinned,
        vec![SmolStr::new_static("DJI"), SmolStr::new_static("SPX")]
    );
}

#[test]
fn live_sort_throttles_and_freezes_on_hover() {
    let cfg = MarketIndicesConfig {
        selection: vec![sel("SPX"), sel("NDX")],
        ..Default::default()
    };
    let mut engine = MarketIndicesEngine::new(cfg, 10);
    let _ = engine.set_catalog(sample_catalog());
    let mut flash = TickFlashTracker::new();
    engine.ingest_quote(quote("SPX", 5000.0, 1.0, 1_000), 1.0, false, &mut flash);
    engine.ingest_quote(quote("NDX", 18000.0, 2.0, 1_000), 1.0, false, &mut flash);
    engine.cycle_sort(SortColumn::ChangePct);
    engine.project(false, 1_000, true);

    assert_eq!(
        engine
            .topic(engine.projection().visible_items[0])
            .expect("t")
            .code,
        "NDX"
    );

    engine.ingest_quote(quote("SPX", 5100.0, 5.0, 1_200), 1.2, false, &mut flash);
    engine.set_hover_frozen(true);
    engine.project(false, 2_000, false);
    assert_eq!(
        engine
            .topic(engine.projection().visible_items[0])
            .expect("t")
            .code,
        "NDX"
    );

    engine.set_hover_frozen(false);
    engine.project(false, 2_000, false);
    assert_eq!(
        engine
            .topic(engine.projection().visible_items[0])
            .expect("t")
            .code,
        "SPX"
    );
    assert_eq!(
        engine
            .cycle_sort(SortColumn::ChangePct)
            .expect("asc")
            .direction,
        SortDirection::Asc
    );
    assert!(engine.cycle_sort(SortColumn::ChangePct).is_none());
}

#[test]
fn selector_draft_handles_quota_uncheck_recheck_and_localized_search() {
    let cfg = MarketIndicesConfig {
        selection: vec![sel("SPX"), sel("NDX"), sel("DJI")],
        pinned: vec![SmolStr::new_static("SPX")],
        compare_topics: vec![SmolStr::new_static("SPX")],
        ..Default::default()
    };
    let mut engine = MarketIndicesEngine::new(cfg, 2);
    let _ = engine.set_catalog(sample_catalog());

    let mut draft = SelectorDraft::open(&engine);
    assert_eq!(draft.selected_count(), 3);
    assert_eq!(draft.rail_counts()[0].selected, 3);
    assert_eq!(draft.rail_counts()[0].total, 4);

    let ukx = engine.topic_idx_by_code("UKX").expect("ukx");
    assert!(!draft.toggle(&engine, ukx));
    assert_eq!(draft.quota_feedback(), Some(2));

    let spx = engine.topic_idx_by_code("SPX").expect("spx");
    let ndx = engine.topic_idx_by_code("NDX").expect("ndx");
    assert!(draft.toggle(&engine, spx));
    assert!(draft.toggle(&engine, ndx));
    assert_eq!(draft.selected_count(), 1);
    assert!(draft.toggle(&engine, spx));
    assert_eq!(draft.selected_count(), 2);

    let us_cat = engine.category_idx_by_code("us").expect("us");
    draft.set_rail(&engine, SelectorRail::Category(us_cat));
    assert_eq!(draft.filtered_rows().len(), 3);
    draft.set_query(&engine, SmolStr::new_static("FTSE"));
    assert!(draft.filtered_rows().is_empty());
    draft.search_all_categories(&engine);
    assert_eq!(draft.filtered_rows(), &[ukx]);

    assert!(draft.commit(&mut engine));
    assert!(engine.config.pinned.contains(&SmolStr::new_static("SPX")));
    assert!(
        engine
            .config
            .compare_topics
            .contains(&SmolStr::new_static("SPX"))
    );

    let mut zero_draft = SelectorDraft::open(&engine);
    zero_draft.clear_all(&engine);
    assert!(zero_draft.commit(&mut engine));
    assert!(engine.config.selection.is_empty());
}

#[test]
fn filters_and_compare_toggle_and_collapse_behave_cleanly() {
    let cfg = MarketIndicesConfig {
        selection: vec![sel("SPX"), sel("NDX"), sel("UKX")],
        ..Default::default()
    };
    let mut engine = MarketIndicesEngine::new(cfg, 10);
    let _ = engine.set_catalog(sample_catalog());
    let cal_state = MarketCalendarState {
        calendar: test_default_calendar(),
        generation: 1,
        source_tier: CalendarSourceTier::RemoteFresh,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    };
    assert!(engine.refresh_sessions(&cal_state, 1_735_992_000));

    engine.set_search_query(SmolStr::new_static("美股指数"));
    engine.project(true, 1_000, true);
    assert_eq!(engine.projection().visible_items.len(), 2);

    engine.reset_filters();
    engine.set_status_filter(StatusFilter::Open);
    engine.project(false, 1_000, true);
    assert!(engine.projection().visible_items.is_empty());

    engine.set_status_filter(StatusFilter::Closed);
    engine.set_direction_filter(DirectionFilter::All);
    engine.project(false, 1_000, true);
    assert_eq!(engine.projection().visible_items.len(), 3);

    assert!(engine.toggle_collapse_all());
    engine.project(false, 1_000, true);
    assert!(engine.projection().visible_items.is_empty());
    assert!(matches!(
        engine.projection().rows[0],
        ProjectedRow::CategoryHeader {
            collapsed: true,
            ..
        }
    ));
    assert!(!engine.toggle_collapse_all());

    let spx = engine.topic_idx_by_code("SPX").expect("spx");
    assert_eq!(engine.toggle_compare(spx), CompareToggleResult::Added);
    assert_eq!(engine.toggle_compare(spx), CompareToggleResult::Removed);
}

#[test]
fn can_skip_project_on_quote_and_recompute_breadth_only_fast_path() {
    let cfg = MarketIndicesConfig {
        selection: vec![sel("SPX"), sel("NDX")],
        ..Default::default()
    };
    let mut engine = MarketIndicesEngine::new(cfg, 10);
    let _ = engine.set_catalog(sample_catalog());
    assert!(engine.can_skip_project_on_quote());
    assert_eq!(engine.projection_version(), 0);
    engine.project(false, 1_000, true);
    assert_eq!(engine.projection_version(), 1);

    let mut flash = TickFlashTracker::new();
    engine.ingest_quote(quote("SPX", 5500.0, 1.2, 2_000), 2.0, false, &mut flash);
    engine.recompute_breadth_only();
    assert_eq!(engine.projection_version(), 1);
    assert_eq!(engine.breadth().up, 1);
    assert_eq!(engine.breadth().down, 0);

    engine.set_direction_filter(DirectionFilter::Up);
    assert!(!engine.can_skip_project_on_quote());
    engine.reset_filters();
    assert!(engine.can_skip_project_on_quote());
    engine.cycle_sort(SortColumn::Latest);
    assert!(!engine.can_skip_project_on_quote());
}

#[test]
fn set_group_by_category_and_ephemeral_compare_sort_hover_freeze_and_throttle() {
    let cfg = MarketIndicesConfig {
        selection: vec![sel("SPX"), sel("NDX"), sel("DJI")],
        view: MarketIndicesView::Compare,
        ..Default::default()
    };
    let mut engine = MarketIndicesEngine::new(cfg, 10);
    let _ = engine.set_catalog(sample_catalog());

    assert!(!engine.set_group_by_category(true));
    assert!(engine.set_group_by_category(false));
    assert!(!engine.config.group_by_category);
    assert!(!engine.set_group_by_category(false));
    assert!(engine.set_group_by_category(true));
    assert!(engine.config.group_by_category);

    let mut flash = TickFlashTracker::new();
    engine.ingest_quote(quote("SPX", 5000.0, 1.0, 1_000), 1.0, false, &mut flash);
    engine.ingest_quote(quote("NDX", 18000.0, -3.0, 1_000), 1.0, false, &mut flash);
    engine.ingest_quote(quote("DJI", 40000.0, 2.0, 1_000), 1.0, false, &mut flash);
    engine.recompute_breadth_and_movers(false, 1_000, true);

    assert_eq!(engine.compare_sort(), None);
    assert_eq!(engine.config.sort, None);
    fn order_codes(eng: &MarketIndicesEngine) -> Vec<&str> {
        eng.movers_order()
            .iter()
            .map(|&idx| eng.topic(idx).expect("topic").code.as_str())
            .collect()
    }
    assert_eq!(order_codes(&engine), vec!["NDX", "DJI", "SPX"]);

    engine.ingest_quote(quote("SPX", 5200.0, 5.0, 1_100), 1.1, false, &mut flash);
    engine.recompute_breadth_and_movers(false, 1_100, false);
    assert_eq!(order_codes(&engine), vec!["NDX", "DJI", "SPX"]);

    engine.set_hover_frozen(true);
    engine.recompute_breadth_and_movers(false, 2_000, false);
    assert_eq!(order_codes(&engine), vec!["NDX", "DJI", "SPX"]);

    engine.set_hover_frozen(false);
    engine.recompute_breadth_and_movers(false, 2_000, false);
    assert_eq!(order_codes(&engine), vec!["SPX", "NDX", "DJI"]);

    let desc = engine
        .cycle_compare_sort(SortColumn::ChangePct)
        .expect("desc");
    assert_eq!(desc.direction, SortDirection::Desc);
    assert_eq!(engine.config.sort, None);
    engine.recompute_breadth_and_movers(false, 2_100, false);
    assert_eq!(order_codes(&engine), vec!["SPX", "DJI", "NDX"]);

    engine.ingest_quote(quote("NDX", 19000.0, 6.0, 2_200), 2.2, false, &mut flash);
    engine.set_hover_frozen(true);
    engine.recompute_breadth_and_movers(false, 3_000, false);
    assert_eq!(order_codes(&engine), vec!["SPX", "DJI", "NDX"]);

    engine.set_hover_frozen(false);
    engine.recompute_breadth_and_movers(false, 3_000, false);
    assert_eq!(order_codes(&engine), vec!["NDX", "SPX", "DJI"]);

    let asc = engine
        .cycle_compare_sort(SortColumn::ChangePct)
        .expect("asc");
    assert_eq!(asc.direction, SortDirection::Asc);
    engine.recompute_breadth_and_movers(false, 3_100, false);
    assert_eq!(order_codes(&engine), vec!["DJI", "SPX", "NDX"]);

    assert!(engine.cycle_compare_sort(SortColumn::ChangePct).is_none());
    engine.recompute_breadth_and_movers(false, 3_200, false);
    assert_eq!(order_codes(&engine), vec!["NDX", "SPX", "DJI"]);
}
