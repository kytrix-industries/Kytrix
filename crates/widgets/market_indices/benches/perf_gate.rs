use std::{hint::black_box, sync::Arc, time::Duration};

use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        LocalizedLabel, MarketIndexAssetClass, MarketIndexCategory, MarketIndexDefinition,
        MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote,
        MarketIndicesCatalog,
    },
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
    perf::PerfSuite,
    theme::{Theme, ThemeConfig},
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_market_indices::{
    clock::{ManualIndicesClock, MarketIndicesClock},
    config::{
        CompareAxis, MarketIndicesConfig, MarketIndicesSort, MarketIndicesSortColumn,
        MarketIndicesView, SortDirection,
    },
    engine::{MarketIndicesEngine, MarketIndicesFilter, UniverseId},
    model::{
        LocalizedMarketIndexName, MarketIndexQuote as LocalQuote, MarketIndexTopic,
        SelectedMarketIndex, prepare_catalog,
    },
    scene::{
        CompareChartGeom, InspectorChartGeom, SceneScratch, build_sparkline,
        compute_heatmap_layout_into,
    },
    view::common::ViewAction,
    widget::MarketIndicesWidget,
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn default_now_ms() -> UnixMillis {
    ts(1_735_689_600_000 + 15 * 3_600_000)
}

fn entitled_session(limit: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: true,
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: limit,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

fn make_catalog(total: usize) -> MarketIndicesCatalog {
    let cats = [
        (
            "us",
            "US Equities",
            "美股指数",
            "XNYS",
            MarketIndexAssetClass::EquityIndex,
            "USD",
            2,
        ),
        (
            "eu",
            "Europe",
            "欧洲指数",
            "XLON",
            MarketIndexAssetClass::EquityIndex,
            "EUR",
            2,
        ),
        (
            "rates",
            "Bond Yields",
            "国债收益率",
            "XNYS",
            MarketIndexAssetClass::BondYield,
            "USD",
            3,
        ),
        (
            "fx",
            "Forex",
            "外汇",
            "XFX",
            MarketIndexAssetClass::Forex,
            "USD",
            4,
        ),
    ];
    let categories: Vec<MarketIndexCategory> = cats
        .iter()
        .map(|(code, en, zh, ..)| MarketIndexCategory {
            code: SmolStr::new(code),
            name: LocalizedLabel {
                en: SmolStr::new(en),
                zh: SmolStr::new(zh),
            },
        })
        .collect();
    let mut indices = Vec::with_capacity(total);
    for i in 0..total {
        let (cat, _, _, mic, ac, ccy, dec) = cats[i % cats.len()];
        indices.push(MarketIndexDefinition {
            code: format_smolstr!("IDX_{i:04}"),
            name: LocalizedLabel {
                en: format_smolstr!("Index {i:04}"),
                zh: format_smolstr!("指数 {i:04}"),
            },
            category: SmolStr::new(cat),
            asset_class: ac,
            price_decimals: dec,
            market_id: Some(SmolStr::new(mic)),
            currency: Some(SmolStr::new(ccy)),
            featured: i < 8,
        });
    }
    MarketIndicesCatalog {
        revision: 1,
        categories,
        indices,
    }
}

fn make_selection(cat: &MarketIndicesCatalog, count: usize) -> Vec<SelectedMarketIndex> {
    cat.indices
        .iter()
        .take(count)
        .map(|d| SelectedMarketIndex {
            topic: MarketIndexTopic::from_code(d.code.as_str()).expect("topic"),
            name: LocalizedMarketIndexName::new(d.name.en.clone(), d.name.zh.clone())
                .expect("name"),
        })
        .collect()
}

fn make_wire_quote(code: &str, idx: usize, tick: i64, now_ms: UnixMillis) -> MarketIndexQuote {
    let base = 4_000.0 + (idx as f64) * 10.0;
    let last = base + ((idx as i64 + tick) % 9 - 4) as f64 * 3.0;
    MarketIndexQuote {
        code: SmolStr::new(code),
        last_price: last,
        open_price: base + 1.0,
        high_price: last.max(base + 5.0),
        low_price: last.min(base - 5.0),
        prev_close_price: base,
        change_pct: ((last - base) / base) * 100.0,
        is_trading: idx % 5 != 0,
        timestamp_ms: ts(now_ms.as_i64() + tick * 1_000),
    }
}

fn make_local_quote(idx: usize, tick: i64, now_ms: UnixMillis) -> LocalQuote {
    let base = 4_000.0 + (idx as f64) * 10.0;
    let last = base + ((idx as i64 + tick) % 9 - 4) as f64 * 3.0 + (tick as f64) * 0.1;
    LocalQuote {
        last_price: last,
        open_price: base + 1.0,
        high_price: last.max(base + 5.0),
        low_price: last.min(base - 5.0),
        prev_close_price: base,
        change_pct: ((last - base) / base) * 100.0,
        is_trading: idx % 5 != 0,
        timestamp: ts(now_ms.as_i64() + tick * 1_000),
    }
}

fn make_intraday(
    code: &str,
    idx: usize,
    pts: usize,
    now_ms: UnixMillis,
) -> MarketIndexIntradaySeries {
    let base = 4_000.0 + (idx as f64) * 10.0;
    let mut points = Vec::with_capacity(pts);
    let start = now_ms.as_i64() - (pts as i64) * 120_000;
    for p in 0..pts {
        points.push(MarketIndexIntradayPoint {
            timestamp_ms: ts(start + (p as i64) * 120_000),
            price: base + ((p as f64) * 0.2 + (idx as f64) * 0.15).sin() * 14.0,
        });
    }
    MarketIndexIntradaySeries {
        code: SmolStr::new(code),
        prev_close_price: base,
        is_previous_session: false,
        points,
    }
}

fn mount_bench_harness(
    view: MarketIndicesView,
    item_count: usize,
    intraday_pts: usize,
) -> (
    WidgetHarness,
    Arc<InMemoryKytrixHub>,
    Arc<ManualIndicesClock>,
) {
    let now_ms = default_now_ms();
    let catalog = make_catalog(item_count.max(256));
    let sel = make_selection(&catalog, item_count);
    let mut config = MarketIndicesConfig {
        view,
        compare_topics: sel.iter().take(6).map(|s| s.topic.clone()).collect(),
        ..MarketIndicesConfig::default()
    };
    config.set_selection(sel);

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(256)));
    {
        let mut st = hub.state.write();
        for (i, d) in catalog.indices.iter().take(item_count).enumerate() {
            st.index_quotes.insert(
                d.code.clone(),
                make_wire_quote(d.code.as_str(), i, 0, now_ms),
            );
            if intraday_pts > 0 {
                st.index_intraday.insert(
                    d.code.clone(),
                    make_intraday(d.code.as_str(), i, intraday_pts, now_ms),
                );
            }
        }
        st.market_indices_catalog = Ok(Some(catalog));
    }

    let clock = Arc::new(ManualIndicesClock::new(now_ms));
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketIndicesWidget>()
        .expect("register");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(MarketIndicesWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Bench"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_c = Arc::clone(&hub);
    let clock_c = Arc::clone(&clock);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1200.0), px(760.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some("bench".into()));
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_c) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MarketIndicesClock>(
                Arc::clone(&clock_c) as Arc<dyn MarketIndicesClock>
            );
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<MarketIndicesWidget>(&h.primary_pane)
            .expect("w");
        w.catalog_ref().is_some() && w.engine().quote(UniverseId(0)).is_some()
    });
    harness.pump_until_idle(60);
    (harness, hub, clock)
}

fn widget_ref(h: &WidgetHarness) -> &MarketIndicesWidget {
    h.manager
        .stage()
        .pane_widget_ref::<MarketIndicesWidget>(&h.primary_pane)
        .expect("w")
}

fn widget_mut(h: &mut WidgetHarness) -> &mut MarketIndicesWidget {
    h.manager
        .stage_mut()
        .pane_widget_mut::<MarketIndicesWidget>(&h.primary_pane)
        .expect("w")
}

fn main() {
    let (mut grid_h, grid_hub, grid_clock) = mount_bench_harness(MarketIndicesView::Grid, 64, 48);
    let backend_name = grid_h.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);
    let now_ms = default_now_ms();
    let theme = Theme::from_config(ThemeConfig::default());

    let raw_catalog = make_catalog(256);
    let catalog = prepare_catalog(raw_catalog.clone()).expect("catalog");
    let sel = make_selection(&raw_catalog, 256);
    let mut cfg = MarketIndicesConfig::default();
    cfg.set_selection(sel.clone());
    cfg.compare_topics = sel.iter().take(6).map(|s| s.topic.clone()).collect();
    cfg.sort = Some(MarketIndicesSort {
        column: MarketIndicesSortColumn::ChangePercent,
        direction: SortDirection::Desc,
    });

    let mut engine = MarketIndicesEngine::new();
    engine.sync_universe(&cfg, Some(&catalog), Some(256), None, now_ms, None, None);
    for (i, s) in sel.iter().enumerate() {
        let wire = make_intraday(s.topic.code(), i, 240, now_ms);
        let _ = engine.ingest_intraday_batch(&[wire]);
    }
    let filter = MarketIndicesFilter::default();

    let mut tick = 1_i64;
    let mut incoming: Vec<(MarketIndexTopic, LocalQuote)> = Vec::with_capacity(256);
    suite.measure_us("market_indices_ingest_256_us", 2, 12, 150.0, || {
        tick += 1;
        incoming.clear();
        for (i, s) in sel.iter().enumerate() {
            incoming.push((s.topic.clone(), make_local_quote(i, tick, now_ms)));
        }
        let res = engine.ingest_quotes(&incoming, None, ts(now_ms.as_i64() + tick * 1_000));
        black_box(res.updated_count);
    });

    suite.measure_us("market_indices_project_256_us", 2, 12, 250.0, || {
        tick += 1;
        engine.mark_projection_dirty(true);
        let changed = engine.project_if_needed(
            &cfg,
            &filter,
            Locale::En,
            ts(now_ms.as_i64() + tick * 1_000),
            true,
        );
        black_box(changed);
    });

    let mut scratch = SceneScratch::new();
    suite.measure_us("market_indices_sparkline_240_us", 4, 24, 120.0, || {
        let chart = build_sparkline(
            &mut scratch,
            engine.intraday(UniverseId(0)),
            engine.quote(UniverseId(0)),
            engine.asset_class(UniverseId(0)),
            180.0,
            34.0,
            &theme,
        );
        black_box(chart.layers.len());
    });

    engine.resolve_compare(&cfg);
    let mut cmp_geom = CompareChartGeom::new();
    let mut cmp_w = 640.0_f32;
    suite.measure_us("market_indices_compare_6x240_us", 2, 12, 400.0, || {
        cmp_w = if cmp_w > 630.0 { 620.0 } else { 640.0 };
        cmp_geom.invalidate();
        let rebuilt = cmp_geom.rebuild_if_needed(
            engine.compare(),
            CompareAxis::Clock,
            UtcOffset::UTC,
            cmp_w,
            200.0,
            &theme,
        );
        black_box(rebuilt);
    });

    let mut insp_geom = InspectorChartGeom::new();
    suite.measure_us("market_indices_inspector_240_us", 2, 12, 180.0, || {
        insp_geom.invalidate();
        let rebuilt = insp_geom.rebuild_if_needed(
            engine.intraday(UniverseId(0)),
            engine.quote(UniverseId(0)),
            engine.asset_class(UniverseId(0)),
            engine.price_decimals(UniverseId(0)),
            UtcOffset::UTC,
            300.0,
            156.0,
            &theme,
        );
        black_box(rebuilt);
    });

    let all_ids: Vec<UniverseId> = (0..256).map(|i| UniverseId(i as u16)).collect();
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(960.0), px(640.0));
    suite.measure_us("market_indices_treemap_256_us", 2, 12, 350.0, || {
        compute_heatmap_layout_into(&engine, &all_ids, bounds, true, &mut scratch);
        black_box(scratch.heatmap_tiles.len());
    });

    {
        let mut t = 1_i64;
        suite.measure_us("market_indices_frame_grid_64_us", 2, 8, 2_500.0, || {
            t += 1;
            let cur = ts(grid_clock.now_ms().as_i64() + t * 1_000);
            for i in 0..8usize {
                grid_hub.publish_market_index_quote(make_wire_quote(
                    &format!("IDX_{i:04}"),
                    i,
                    t,
                    cur,
                ));
            }
            let out = grid_h.pump_frame(16.6);
            black_box(out.did_paint);
        });
    }

    {
        let (mut h, hub, clock) = mount_bench_harness(MarketIndicesView::Table, 64, 48);
        let mut t = 1_i64;
        suite.measure_us("market_indices_frame_table_64_us", 2, 8, 2_500.0, || {
            t += 1;
            let cur = ts(clock.now_ms().as_i64() + t * 1_000);
            for i in 0..8usize {
                hub.publish_market_index_quote(make_wire_quote(&format!("IDX_{i:04}"), i, t, cur));
            }
            let out = h.pump_frame(16.6);
            black_box(out.did_paint);
        });
    }

    {
        let (mut h, hub, clock) = mount_bench_harness(MarketIndicesView::Heatmap, 64, 24);
        let mut t = 1_i64;
        suite.measure_us("market_indices_frame_heatmap_64_us", 2, 8, 2_500.0, || {
            t += 1;
            let cur = ts(clock.now_ms().as_i64() + t * 1_000);
            for i in 0..8usize {
                hub.publish_market_index_quote(make_wire_quote(&format!("IDX_{i:04}"), i, t, cur));
            }
            let out = h.pump_frame(16.6);
            black_box(out.did_paint);
        });
    }

    {
        let (mut h, _, _) = mount_bench_harness(MarketIndicesView::Table, 256, 24);
        let mut s = 0usize;
        suite.measure_us(
            "market_indices_frame_table_scroll_256_us",
            2,
            10,
            1_800.0,
            || {
                s += 1;
                let delta = if s % 2 == 0 { 4.0 } else { -4.0 };
                h.wheel_px(500.0, 360.0, 0.0, delta * 30.0, Modifiers::empty());
                let out = h.pump_frame(16.6);
                black_box(out.did_paint);
            },
        );
    }

    {
        let (mut h, _, _) = mount_bench_harness(MarketIndicesView::Compare, 16, 120);
        let mut s = 0usize;
        suite.measure_us(
            "market_indices_frame_compare_crosshair_us",
            2,
            12,
            1_200.0,
            || {
                s += 1;
                let frac = ((s % 20) as f32 + 0.5) / 20.0;
                widget_mut(&mut h)
                    .view_mut()
                    .compare_mut()
                    .set_crosshair_frac_for_test(Some(frac));
                let out = h.pump_frame(16.6);
                black_box(out.did_paint);
            },
        );
    }

    {
        let (mut h, _, _) = mount_bench_harness(MarketIndicesView::Grid, 16, 120);
        let first = widget_ref(&h).engine().topic(UniverseId(0)).clone();
        widget_mut(&mut h)
            .view()
            .actions_queue()
            .borrow_mut()
            .push(ViewAction::InspectTopic(first));
        h.pump_until_idle(40);
        let pts = widget_ref(&h).view().inspector().chart_point_count().max(2);
        let mut s = 0usize;
        suite.measure_us(
            "market_indices_frame_inspector_crosshair_us",
            2,
            12,
            1_200.0,
            || {
                s += 1;
                let idx = (s * 7) % pts;
                widget_mut(&mut h)
                    .view_mut()
                    .inspector_mut()
                    .set_crosshair_index_for_test(Some(idx));
                let out = h.pump_frame(16.6);
                black_box(out.did_paint);
            },
        );
    }

    suite.finish();
}
