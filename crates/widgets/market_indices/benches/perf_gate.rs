use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::time::UnixMillis;
use kytrix_model::{
    calendar::{
        CalendarCoverage, CompiledMarketCalendar, MARKET_CALENDAR_SCHEMA_VERSION,
        MarketCalendarDocument, MarketCalendarEntry, MarketCalendarState, MarketGroup,
        MarketSessionKind, SessionWindow, WeeklySchedule,
    },
    domains::{
        AsciiCode8, AsciiCode16, FiniteF64, LocalizedLabel, MarketIndexAssetClass,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog,
    },
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MarketCalendarSource},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    chart::ChartContent,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    finance::{
        plot_frame::PlotRect,
        treemap::{
            TreemapColor, TreemapFitMode, TreemapFittedGroup, TreemapFittedTile, TreemapGroup,
            TreemapGroupedScratch, TreemapItem, fit_grouped_treemap_with_scratch,
        },
    },
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    theme::{MarketColorScheme, Theme},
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
    clock::{ManualMarketIndicesClock, MarketIndicesClock},
    config::{
        CompareAxis, HeatmapSizing, MarketIndicesConfig, MarketIndicesView, SelectedIndexEntry,
        SortColumn, SortDirection, TableSort,
    },
    engine::MarketIndicesEngine,
    flash::TickFlashTracker,
    scene::{
        ComparePlotData, CompareSeriesInput, InspectorPlotData, SparklineCache, SparklineSlot,
        build_compare_base_into, build_inspector_base_into,
    },
    view::table::TableViewDom,
    widget::MarketIndicesWidget,
};

const BASE_MS: i64 = 1_778_682_600_000;

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

fn fin(v: f64) -> FiniteF64 {
    FiniteF64::new(v).expect("finite f64")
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
            market_indices: limit,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

fn build_catalog(count: usize) -> MarketIndicesCatalog {
    let cats = [
        ("americas", "Americas", "美洲"),
        ("europe", "Europe", "欧洲"),
        ("asia", "Asia-Pacific", "亚太"),
        ("rates", "Rates & Macro", "利率与宏观"),
    ];
    let classes = [
        MarketIndexAssetClass::EquityIndex,
        MarketIndexAssetClass::BondYield,
        MarketIndexAssetClass::Forex,
        MarketIndexAssetClass::Commodity,
        MarketIndexAssetClass::Volatility,
        MarketIndexAssetClass::Crypto,
        MarketIndexAssetClass::Other,
    ];
    let mics = ["XNYS", "XNAS", "XETR", "XTKS", "XHKG", "XCME", "FX"];
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        let c = cats[i % cats.len()];
        let ac = classes[i % classes.len()];
        let mic = mics[i % mics.len()];
        indices.push(MarketIndexDefinition {
            code: format_smolstr!("IDX{i:04}"),
            category: SmolStr::new_static(c.0),
            name: LocalizedLabel {
                en: format_smolstr!("Index {i:04}"),
                zh: format_smolstr!("指数{i:04}"),
            },
            asset_class: ac,
            price_decimals: if ac == MarketIndexAssetClass::BondYield {
                3
            } else {
                2
            },
            market_id: Some(AsciiCode16::new_static(mic)),
            currency: Some(AsciiCode8::new_static("USD")),
            featured: i < 8 || i % 16 == 0,
        });
    }
    MarketIndicesCatalog {
        revision: 1,
        categories: cats
            .into_iter()
            .map(|(code, en, zh)| MarketIndexCategory {
                code: SmolStr::new_static(code),
                name: LocalizedLabel {
                    en: SmolStr::new_static(en),
                    zh: SmolStr::new_static(zh),
                },
            })
            .collect(),
        indices,
    }
}

fn build_calendar_state() -> MarketCalendarState {
    let open_all_day = vec![SessionWindow {
        kind: MarketSessionKind::Open,
        start_min: 0,
        end_min: 24 * 60,
    }];
    let week = WeeklySchedule {
        mon: open_all_day.clone(),
        tue: open_all_day.clone(),
        wed: open_all_day.clone(),
        thu: open_all_day.clone(),
        fri: open_all_day,
        sat: Vec::new(),
        sun: Vec::new(),
    };
    let mics = [
        ("XNYS", MarketGroup::Americas, "America/New_York"),
        ("XNAS", MarketGroup::Americas, "America/New_York"),
        ("XETR", MarketGroup::Europe, "Europe/Berlin"),
        ("XTKS", MarketGroup::AsiaPacific, "Asia/Tokyo"),
        ("XHKG", MarketGroup::AsiaPacific, "Asia/Hong_Kong"),
        ("XCME", MarketGroup::DerivativesFx, "America/Chicago"),
        ("FX", MarketGroup::DerivativesFx, "Etc/UTC"),
    ];
    let doc = MarketCalendarDocument {
        schema_version: MARKET_CALENDAR_SCHEMA_VERSION,
        generated_at_ms: BASE_MS,
        coverage: CalendarCoverage {
            from: SmolStr::new_static("2025-01-01"),
            to: SmolStr::new_static("2028-12-31"),
        },
        markets: mics
            .into_iter()
            .map(|(mic, group, tz)| MarketCalendarEntry {
                mic: SmolStr::new_static(mic),
                group,
                timezone: SmolStr::new_static(tz),
                schedule: week.clone(),
                overrides: Vec::new(),
            })
            .collect(),
    };
    let compiled = CompiledMarketCalendar::compile(2, doc).expect("compile calendar");
    MarketCalendarState {
        calendar: Arc::new(compiled),
        generation: 2,
        source_tier: kytrix_model::calendar::CalendarSourceTier::RemoteFresh,
        syncing: false,
        last_synced_at_ms: Some(ts(BASE_MS)),
        last_error: None,
    }
}

fn make_quote(code: &str, idx: usize, seq: i64) -> MarketIndexQuote {
    let base = 1000.0 + idx as f64 * 10.0;
    let delta_pct = ((seq + idx as i64) % 15 - 7) as f64 * 0.25;
    let last = base * (1.0 + delta_pct * 0.01);
    MarketIndexQuote {
        code: SmolStr::new(code),
        last_price: fin(last),
        open_price: fin(base),
        high_price: fin(last.max(base) + 5.0),
        low_price: fin(last.min(base) - 5.0),
        prev_close_price: fin(base),
        change_pct: fin(delta_pct),
        is_trading: true,
        timestamp_ms: ts(BASE_MS + seq * 16),
    }
}

fn make_240_points(base: f64, delta_pct: f64) -> Vec<MarketIndexIntradayPoint> {
    (0..240)
        .map(|i| {
            let frac = i as f64 / 239.0;
            let wave = (i as f64 * 0.2).sin() * 0.002;
            MarketIndexIntradayPoint {
                timestamp_ms: ts(BASE_MS - (240 - i as i64) * 60_000),
                price: fin(base * (1.0 + (delta_pct * 0.01) * frac + wave)),
            }
        })
        .collect()
}

fn make_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualMarketIndicesClock>,
    config: MarketIndicesConfig,
    size: (f32, f32),
) -> (WidgetHarness, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketIndicesWidget>()
        .expect("register market_indices");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(MarketIndicesWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode cfg")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfMarketIndices"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("perf_acct")));
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MarketCalendarSource>(
                Arc::clone(&hub) as Arc<dyn MarketCalendarSource>
            );
            services.insert::<dyn MarketIndicesClock>(
                Arc::clone(&clock) as Arc<dyn MarketIndicesClock>,
            );
        },
    );
    (h, pane_id)
}

fn widget_ref<'a>(h: &'a WidgetHarness, pane_id: &PaneId) -> &'a MarketIndicesWidget {
    h.manager
        .stage()
        .pane_widget_ref::<MarketIndicesWidget>(pane_id)
        .expect("market_indices")
}

fn switch_view(h: &mut WidgetHarness, pane_id: &PaneId, view: MarketIndicesView) {
    let tab_bar = widget_ref(h, pane_id).root_view().chrome().tab_bar();
    let idx = match view {
        MarketIndicesView::Grid => 0,
        MarketIndicesView::Table => 1,
        MarketIndicesView::Heatmap => 2,
        MarketIndicesView::Compare => 3,
    };
    let node = *tab_bar.tabs().get(idx).expect("tab node");
    h.click_node(node);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, pane_id).engine().config.view == view
    });
    h.pump_until_idle(60);
}

fn measure_quote_frame_us(
    suite: &mut PerfSuite,
    name: &'static str,
    max_us_redline: f64,
    hub: &InMemoryKytrixHub,
    h: &mut WidgetHarness,
    code: &str,
    idx: usize,
    tick_seq: &mut i64,
    require_no_layout: bool,
) {
    let iters = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us(name, max_us_redline, || {
        for _ in 0..2 {
            *tick_seq += 1;
            hub.publish_market_index_quote(make_quote(code, idx, *tick_seq));
            std::thread::sleep(Duration::from_millis(1));
            let _ = h.pump_frame(16.6);
        }
        let mut samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            *tick_seq += 1;
            hub.publish_market_index_quote(make_quote(code, idx, *tick_seq));
            std::thread::sleep(Duration::from_millis(3));
            let t0 = Instant::now();
            let out = h.pump_frame(16.6);
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            if require_no_layout {
                assert!(!out.did_layout);
            }
            assert!(
                out.did_paint || out.motion_only_update,
                "metric={name} code={code} seq={} out={out:?}",
                *tick_seq
            );
            black_box(out.did_paint);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let cal_state = build_calendar_state();
    let catalog_256 = build_catalog(256);

    let hub_boot = Arc::new(InMemoryKytrixHub::new());
    hub_boot.set_entitlements(Some(entitled_session(256)));
    hub_boot.set_market_calendar(cal_state.clone());
    hub_boot.state.write().market_indices_catalog = Ok(Some(catalog_256.clone()));
    for (i, d) in catalog_256.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let pct = match i {
            0 => 5.0,
            1 => -5.0,
            _ => ((i % 7) as f64 - 3.0) * 0.5,
        };
        hub_boot.publish_market_index_quote(make_quote(&d.code, i, 1));
        hub_boot.publish_market_index_intraday(MarketIndexIntradaySeries {
            code: d.code.clone(),
            prev_close_price: fin(base),
            is_previous_session: false,
            points: make_240_points(base, pct),
        });
    }

    let cfg_64 = MarketIndicesConfig {
        selection: catalog_256
            .indices
            .iter()
            .take(64)
            .map(|d| SelectedIndexEntry {
                code: d.code.clone(),
                name: d.name.clone(),
            })
            .collect(),
        pinned: vec![
            SmolStr::new_static("IDX0000"),
            SmolStr::new_static("IDX0004"),
        ],
        compare_topics: (0..6).map(|i| format_smolstr!("IDX{i:04}")).collect(),
        view: MarketIndicesView::Grid,
        group_by_category: true,
        heatmap_sizing: HeatmapSizing::Equal,
        ..MarketIndicesConfig::default()
    };
    let clock_64 = Arc::new(ManualMarketIndicesClock::from_i64(BASE_MS));
    let (mut h64, pane_64) = make_harness(
        Arc::clone(&hub_boot),
        Arc::clone(&clock_64),
        cfg_64,
        (1100.0, 720.0),
    );
    h64.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_64)
            .engine()
            .topic_by_code("IDX0000")
            .is_some_and(|t| t.quote.is_some())
    });
    h64.pump_until_idle(60);
    let backend_name = h64.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);

    {
        let cfg = MarketIndicesConfig {
            selection: catalog_256
                .indices
                .iter()
                .map(|d| SelectedIndexEntry {
                    code: d.code.clone(),
                    name: d.name.clone(),
                })
                .collect(),
            pinned: vec![
                SmolStr::new_static("IDX0000"),
                SmolStr::new_static("IDX0001"),
            ],
            sort: Some(TableSort {
                column: SortColumn::ChangePct,
                direction: SortDirection::Desc,
            }),
            ..MarketIndicesConfig::default()
        };
        let mut engine = MarketIndicesEngine::new(cfg, 256);
        let _ = engine.set_catalog(catalog_256.clone());
        let _ = engine.refresh_sessions(&cal_state, BASE_MS / 1000);
        let mut flash = TickFlashTracker::new();
        let quotes_256: Vec<MarketIndexQuote> = catalog_256
            .indices
            .iter()
            .enumerate()
            .map(|(i, d)| make_quote(&d.code, i, 2))
            .collect();
        for q in &quotes_256 {
            let _ = engine.ingest_quote(q.clone(), 1.0, false, &mut flash);
        }

        let mut seq = 3i64;
        suite.measure_batched_us("market_indices_ingest_256_us", 5, 41, 150.0, || {
            seq += 1;
            let now_s = seq as f64 * 0.016;
            for q in &quotes_256 {
                let mut next = q.clone();
                next.last_price = fin(next.last_price.get() + (seq % 3) as f64 * 0.1);
                next.timestamp_ms = ts(BASE_MS + seq * 16);
                let _ = engine.ingest_quote(next, now_s, false, &mut flash);
            }
            black_box(engine.topics().len());
        });

        let mut toggle_dir = false;
        suite.measure_batched_us("market_indices_project_256_us", 5, 41, 250.0, || {
            toggle_dir = !toggle_dir;
            engine.config.sort = Some(TableSort {
                column: SortColumn::ChangePct,
                direction: if toggle_dir {
                    SortDirection::Desc
                } else {
                    SortDirection::Asc
                },
            });
            engine.project(false, BASE_MS + seq * 16, true);
            black_box(engine.projection().visible_items.len());
        });

        let mut spark_engine = MarketIndicesEngine::new(
            MarketIndicesConfig {
                selection: vec![SelectedIndexEntry {
                    code: SmolStr::new_static("IDX0000"),
                    name: catalog_256.indices[0].name.clone(),
                }],
                ..MarketIndicesConfig::default()
            },
            256,
        );
        let _ = spark_engine.set_catalog(catalog_256.clone());
        let _ = spark_engine.ingest_intraday(MarketIndexIntradaySeries {
            code: SmolStr::new_static("IDX0000"),
            prev_close_price: fin(1000.0),
            is_previous_session: false,
            points: make_240_points(1000.0, 2.5),
        });
        let _ = spark_engine.ingest_quote(make_quote("IDX0000", 0, 5), 1.0, false, &mut flash);
        let mut spark_cache = SparklineCache::new();
        let mut spark_out = ChartContent::new();
        let theme = Theme::dark();
        let mut y_shift = 0.0f32;
        suite.measure_batched_us("market_indices_sparkline_240_us", 5, 51, 15.0, || {
            y_shift = (y_shift + 12.0) % 240.0;
            let slot = [SparklineSlot {
                topic: widget_market_indices::model::TopicIdx(0),
                chart_origin: LogicalPoint::new(px(10.0), px(y_shift)),
                chart_size: LogicalSize::new(px(140.0), px(28.0)),
            }];
            spark_cache.build_viewport_batch_into(
                spark_engine.topics(),
                &slot,
                &theme.palette,
                MarketColorScheme::International,
                &mut spark_out,
            );
            black_box(spark_out.layers.len());
        });

        let cmp_pts: Vec<Vec<MarketIndexIntradayPoint>> = (0..6)
            .map(|i| make_240_points(100.0 + i as f64 * 10.0, (i as f64 - 2.0) * 1.5))
            .collect();
        let cmp_inputs: Vec<CompareSeriesInput<'_>> = (0..6)
            .map(|i| CompareSeriesInput {
                topic: widget_market_indices::model::TopicIdx(i as u32),
                code: catalog_256.indices[i].code.as_str(),
                asset_class: if i % 2 == 1 {
                    MarketIndexAssetClass::BondYield
                } else {
                    MarketIndexAssetClass::EquityIndex
                },
                color: theme.palette.chart_series[i],
                points: &cmp_pts[i],
                prev_close_price: 100.0 + i as f64 * 10.0,
                session_window_ms: None,
            })
            .collect();
        let mut cmp_chart = ChartContent::new();
        let mut cmp_data = ComparePlotData::default();
        let cmp_plot = PlotRect::new(0.0, 0.0, 720.0, 160.0);
        suite.measure_batched_us("market_indices_compare_6x240_us", 5, 41, 400.0, || {
            build_compare_base_into(
                &cmp_inputs,
                CompareAxis::Clock,
                UtcOffset::UTC,
                cmp_plot,
                &theme.palette,
                &mut cmp_data,
                &mut cmp_chart,
            );
            black_box(cmp_data.series.len());
        });

        let insp_pts = make_240_points(5500.0, 2.0);
        let mut insp_chart = ChartContent::new();
        let mut insp_data = InspectorPlotData::default();
        let insp_plot = PlotRect::new(0.0, 0.0, 260.0, 156.0);
        suite.measure_batched_us("market_indices_inspector_240_us", 5, 41, 180.0, || {
            build_inspector_base_into(
                &insp_pts,
                5500.0,
                2,
                MarketIndexAssetClass::EquityIndex,
                true,
                false,
                UtcOffset::UTC,
                insp_plot,
                &theme.palette,
                &mut insp_data,
                &mut insp_chart,
            );
            black_box(insp_data.screen_pts.len());
        });

        let tm_items: Vec<TreemapItem> = (0..256)
            .map(|i| TreemapItem {
                id: format_smolstr!("IDX{i:04}"),
                title: format_smolstr!("IDX{i:04}"),
                subtitle: SmolStr::new_static("+1.20%"),
                detail: SmolStr::new_static("1,020.00"),
                weight: 1.0 + (i % 7) as f64 * 0.4,
                color: TreemapColor::market_delta(((i % 7) as f64 - 3.0) * 1.1, 4.0),
                highlighted: false,
                dimmed: false,
            })
            .collect();
        let tm_groups: Vec<TreemapGroup> = (0..4)
            .map(|g| TreemapGroup {
                id: format_smolstr!("g{g}"),
                title: format_smolstr!("Group {g}"),
                meta: SmolStr::new_static("+0.50%"),
                color: TreemapColor::market_delta(0.5, 4.0),
                weight: 64.0,
                items_range: (g * 64)..((g + 1) * 64),
            })
            .collect();
        let tm_bounds = LogicalRect::new(px(0.0), px(0.0), px(1080.0), px(620.0));
        let mut fit_scratch = TreemapGroupedScratch::default();
        let mut layout_scratch = Vec::new();
        let mut tm_out_groups: Vec<TreemapFittedGroup> = Vec::with_capacity(4);
        let mut tm_out_tiles: Vec<TreemapFittedTile> = Vec::with_capacity(256);
        suite.measure_batched_us("market_indices_treemap_256_us", 5, 41, 350.0, || {
            fit_grouped_treemap_with_scratch(
                &tm_items,
                &tm_groups,
                tm_bounds,
                256,
                TreemapFitMode::KeepAllHideOverflowLabels,
                &mut fit_scratch,
                &mut layout_scratch,
                &mut tm_out_groups,
                &mut tm_out_tiles,
            );
            black_box(tm_out_tiles.len());
        });
    }

    let mut tick_seq = 20i64;
    measure_quote_frame_us(
        &mut suite,
        "market_indices_frame_grid_64_us",
        2500.0,
        &hub_boot,
        &mut h64,
        "IDX0000",
        0,
        &mut tick_seq,
        false,
    );
    h64.pump_until_idle(60);

    let grid_vp = h64.rect_of(widget_ref(&h64, &pane_64).root_view().grid().viewport());
    let card0_r = widget_ref(&h64, &pane_64)
        .root_view()
        .grid()
        .item_rect(0)
        .expect("card0");
    let card1_r = widget_ref(&h64, &pane_64)
        .root_view()
        .grid()
        .item_rect(1)
        .expect("card1");
    let g_sx =
        grid_vp.origin.x.value() + card0_r.origin.x.value() + card0_r.size.width.value() * 0.5;
    let g_sy =
        grid_vp.origin.y.value() + card0_r.origin.y.value() + card0_r.size.height.value() * 0.5;
    let g_dx =
        grid_vp.origin.x.value() + card1_r.origin.x.value() + card1_r.size.width.value() * 0.5;
    h64.headless.inject_input(
        h64.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(g_sx), px(g_sy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h64.pump_frame(16.6);
    h64.headless.inject_input(
        h64.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(g_sx + 18.0), px(g_sy)),
            modifiers: Modifiers::empty(),
        },
    );
    h64.pump_frame(16.6);

    let mut gdrag_step = 0usize;
    suite.measure_us(
        "market_indices_frame_grid_drag_move_us",
        2,
        15,
        600.0,
        || {
            gdrag_step += 1;
            let x = if gdrag_step % 2 == 1 { g_dx } else { g_sx };
            h64.headless.inject_input(
                h64.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(g_sy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.motion_only_update);
        },
    );
    h64.key_tap(KeyCode::Escape, Modifiers::empty());
    h64.pump_until_idle(60);

    h64.click(g_sx, g_sy);
    h64.pump_until_idle(40);
    let insp_plot_r = h64.rect_of(
        widget_ref(&h64, &pane_64)
            .root_view()
            .inspector()
            .active_body()
            .expect("insp body")
            .plot_box_node(),
    );
    let mut insp_step = 0usize;
    suite.measure_us(
        "market_indices_frame_inspector_crosshair_us",
        2,
        15,
        1200.0,
        || {
            insp_step += 1;
            let frac = ((insp_step % 15) as f32 + 0.5) / 16.0;
            h64.headless.inject_input(
                h64.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(
                        px(insp_plot_r.origin.x.value() + insp_plot_r.size.width.value() * frac),
                        px(insp_plot_r.origin.y.value() + insp_plot_r.size.height.value() * 0.5),
                    ),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.did_paint);
        },
    );
    h64.click_a11y(accesskit::Role::Button, "Close inspector");
    h64.pump_until_idle(60);

    switch_view(&mut h64, &pane_64, MarketIndicesView::Table);
    measure_quote_frame_us(
        &mut suite,
        "market_indices_frame_table_64_us",
        2500.0,
        &hub_boot,
        &mut h64,
        "IDX0000",
        0,
        &mut tick_seq,
        false,
    );
    h64.pump_until_idle(60);

    let tbl_slot_r = h64.rect_of(widget_ref(&h64, &pane_64).root_view().table().table_slot());
    let row0_y =
        tbl_slot_r.origin.y.value() + TableViewDom::CAT_HEADER_H_PX + TableViewDom::ROW_H_PX * 0.5;
    h64.hover(tbl_slot_r.origin.x.value() + 140.0, row0_y);
    h64.pump_until_idle(40);
    let tbl_handle_r = h64.rect_of(
        widget_ref(&h64, &pane_64)
            .root_view()
            .table()
            .hover_drag_handle_node(),
    );
    let t_sx = tbl_handle_r.origin.x.value() + tbl_handle_r.size.width.value() * 0.5;
    h64.headless.inject_input(
        h64.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(t_sx), px(row0_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h64.pump_frame(16.6);
    h64.headless.inject_input(
        h64.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(t_sx), px(row0_y + TableViewDom::ROW_H_PX)),
            modifiers: Modifiers::empty(),
        },
    );
    h64.pump_frame(16.6);
    let mut tdrag_step = 0usize;
    suite.measure_us(
        "market_indices_frame_table_drag_move_us",
        2,
        15,
        600.0,
        || {
            tdrag_step += 1;
            let y = if tdrag_step % 2 == 1 {
                row0_y
            } else {
                row0_y + TableViewDom::ROW_H_PX
            };
            h64.headless.inject_input(
                h64.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(t_sx), px(y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.motion_only_update);
        },
    );
    h64.key_tap(KeyCode::Escape, Modifiers::empty());
    h64.pump_until_idle(60);

    measure_quote_frame_us(
        &mut suite,
        "market_indices_frame_quote_tick_paint_only_us",
        1200.0,
        &hub_boot,
        &mut h64,
        "IDX0004",
        4,
        &mut tick_seq,
        true,
    );
    h64.pump_until_idle(60);

    switch_view(&mut h64, &pane_64, MarketIndicesView::Heatmap);
    measure_quote_frame_us(
        &mut suite,
        "market_indices_frame_heatmap_64_us",
        2500.0,
        &hub_boot,
        &mut h64,
        "IDX0000",
        0,
        &mut tick_seq,
        false,
    );
    h64.pump_until_idle(60);

    let hm_stage = h64.rect_of(
        widget_ref(&h64, &pane_64)
            .root_view()
            .heatmap()
            .stage_inner(),
    );
    let hm_tile_pts: Vec<(f32, f32)> = widget_ref(&h64, &pane_64)
        .root_view()
        .heatmap()
        .treemap_pool()
        .fitted()
        .iter()
        .map(|t| {
            (
                hm_stage.origin.x.value()
                    + t.rect.origin.x.value()
                    + t.rect.size.width.value() * 0.5,
                hm_stage.origin.y.value()
                    + t.rect.origin.y.value()
                    + t.rect.size.height.value() * 0.5,
            )
        })
        .collect();
    let mut hm_step = 0usize;
    suite.measure_us(
        "market_indices_frame_heatmap_hover_us",
        2,
        15,
        600.0,
        || {
            hm_step += 1;
            let (tx, ty) = hm_tile_pts[hm_step % hm_tile_pts.len()];
            h64.headless.inject_input(
                h64.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(tx), px(ty)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.did_paint);
        },
    );
    h64.hover(2.0, 2.0);
    h64.pump_until_idle(60);

    switch_view(&mut h64, &pane_64, MarketIndicesView::Compare);
    let cmp_plot_r = h64.rect_of(
        widget_ref(&h64, &pane_64)
            .root_view()
            .compare()
            .plot_box_node(),
    );
    let mut cmp_step = 0usize;
    suite.measure_us(
        "market_indices_frame_compare_crosshair_us",
        2,
        15,
        1200.0,
        || {
            cmp_step += 1;
            let frac = ((cmp_step % 15) as f32 + 0.5) / 16.0;
            h64.headless.inject_input(
                h64.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(
                        px(cmp_plot_r.origin.x.value() + cmp_plot_r.size.width.value() * frac),
                        px(cmp_plot_r.origin.y.value() + cmp_plot_r.size.height.value() * 0.5),
                    ),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.did_paint);
        },
    );
    h64.pump_until_idle(60);

    let cmp_mv_r = h64.rect_of(
        widget_ref(&h64, &pane_64)
            .root_view()
            .compare()
            .movers_viewport_node(),
    );
    let mut mv_step = 0usize;
    suite.measure_us(
        "market_indices_frame_compare_movers_scroll_us",
        2,
        15,
        1500.0,
        || {
            let dy = if (mv_step / 4).is_multiple_of(2) {
                120.0
            } else {
                -120.0
            };
            mv_step += 1;
            h64.headless.inject_input(
                h64.win,
                InputKind::Scroll {
                    position: LogicalPoint::new(
                        px(cmp_mv_r.origin.x.value() + cmp_mv_r.size.width.value() * 0.5),
                        px(cmp_mv_r.origin.y.value() + cmp_mv_r.size.height.value() * 0.5),
                    ),
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.did_layout);
        },
    );
    h64.pump_until_idle(60);

    switch_view(&mut h64, &pane_64, MarketIndicesView::Grid);
    h64.headless.resize_window(
        h64.win,
        LogicalSize::new(px(960.0), px(640.0)),
        ScaleFactor::ONE,
    );
    h64.pump_until_idle(40);
    let mut grid_resize_step = 0usize;
    suite.measure_us("market_indices_frame_grid_resize_us", 2, 15, 2500.0, || {
        grid_resize_step += 1;
        let (w, ht) = if grid_resize_step % 2 == 1 {
            (1920.0, 1080.0)
        } else {
            (960.0, 640.0)
        };
        h64.headless
            .resize_window(h64.win, LogicalSize::new(px(w), px(ht)), ScaleFactor::ONE);
        let out = h64.pump_frame(16.6);
        assert!(out.did_paint || out.did_layout || out.motion_only_update);
        black_box(out.did_layout);
    });

    switch_view(&mut h64, &pane_64, MarketIndicesView::Table);
    h64.headless.resize_window(
        h64.win,
        LogicalSize::new(px(1100.0), px(640.0)),
        ScaleFactor::ONE,
    );
    h64.pump_until_idle(40);
    let mut table_resize_step = 0usize;
    suite.measure_us(
        "market_indices_frame_table_tier_resize_us",
        2,
        15,
        2500.0,
        || {
            table_resize_step += 1;
            let (w, ht) = if table_resize_step % 2 == 1 {
                (760.0, 640.0)
            } else {
                (1100.0, 640.0)
            };
            h64.headless
                .resize_window(h64.win, LogicalSize::new(px(w), px(ht)), ScaleFactor::ONE);
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.did_layout || out.motion_only_update);
            black_box(out.did_layout);
        },
    );

    switch_view(&mut h64, &pane_64, MarketIndicesView::Grid);
    h64.headless.resize_window(
        h64.win,
        LogicalSize::new(px(1100.0), px(720.0)),
        ScaleFactor::ONE,
    );
    h64.pump_until_idle(40);
    let tab_centers: [(f32, f32); 4] = std::array::from_fn(|i| {
        let tab_node = *widget_ref(&h64, &pane_64)
            .root_view()
            .chrome()
            .tab_bar()
            .tabs()
            .get(i)
            .expect("tab node");
        let r = h64.rect_of(tab_node);
        (
            r.origin.x.value() + r.size.width.value() * 0.5,
            r.origin.y.value() + r.size.height.value() * 0.5,
        )
    });
    let mut tab_step = 0usize;
    suite.measure_us(
        "market_indices_frame_tab_switch_roundtrip_us",
        2,
        15,
        2000.0,
        || {
            tab_step = (tab_step + 1) % 4;
            let (tx, ty) = tab_centers[tab_step];
            h64.headless.click(h64.win, tx, ty);
            let out = h64.pump_frame(16.6);
            assert!(out.did_paint || out.did_layout || out.motion_only_update);
            black_box(out.did_paint);
        },
    );

    let cfg_256 = MarketIndicesConfig {
        selection: catalog_256
            .indices
            .iter()
            .map(|d| SelectedIndexEntry {
                code: d.code.clone(),
                name: d.name.clone(),
            })
            .collect(),
        view: MarketIndicesView::Table,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock_256 = Arc::new(ManualMarketIndicesClock::from_i64(BASE_MS));
    let (mut h256, pane_256) =
        make_harness(Arc::clone(&hub_boot), clock_256, cfg_256, (1100.0, 720.0));
    h256.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_256)
            .engine()
            .topic_by_code("IDX0000")
            .is_some_and(|t| t.quote.is_some())
    });
    h256.pump_until_idle(60);

    let tbl256_r = h256.rect_of(
        widget_ref(&h256, &pane_256)
            .root_view()
            .table()
            .table_slot(),
    );
    let mut ts_step = 0usize;
    suite.measure_us(
        "market_indices_frame_table_scroll_256_us",
        2,
        15,
        1800.0,
        || {
            let dy = if (ts_step / 4).is_multiple_of(2) {
                180.0
            } else {
                -180.0
            };
            ts_step += 1;
            h256.headless.inject_input(
                h256.win,
                InputKind::Scroll {
                    position: LogicalPoint::new(
                        px(tbl256_r.origin.x.value() + tbl256_r.size.width.value() * 0.5),
                        px(tbl256_r.origin.y.value() + tbl256_r.size.height.value() * 0.5),
                    ),
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h256.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.did_layout);
        },
    );
    h256.pump_until_idle(60);

    switch_view(&mut h256, &pane_256, MarketIndicesView::Grid);
    let grd256_r = h256.rect_of(widget_ref(&h256, &pane_256).root_view().grid().viewport());
    let mut gs_step = 0usize;
    suite.measure_us(
        "market_indices_frame_grid_scroll_256_us",
        2,
        15,
        1800.0,
        || {
            let dy = if (gs_step / 4).is_multiple_of(2) {
                180.0
            } else {
                -180.0
            };
            gs_step += 1;
            h256.headless.inject_input(
                h256.win,
                InputKind::Scroll {
                    position: LogicalPoint::new(
                        px(grd256_r.origin.x.value() + grd256_r.size.width.value() * 0.5),
                        px(grd256_r.origin.y.value() + grd256_r.size.height.value() * 0.5),
                    ),
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = h256.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.did_layout);
        },
    );

    let catalog_4096 = build_catalog(4096);
    let cfg_4k = MarketIndicesConfig {
        selection: catalog_4096
            .indices
            .iter()
            .take(4)
            .map(|d| SelectedIndexEntry {
                code: d.code.clone(),
                name: d.name.clone(),
            })
            .collect(),
        ..MarketIndicesConfig::default()
    };
    let hub_4k = Arc::new(InMemoryKytrixHub::new());
    hub_4k.set_entitlements(Some(entitled_session(16)));
    hub_4k.set_market_calendar(cal_state);
    hub_4k.state.write().market_indices_catalog = Ok(Some(catalog_4096));
    let clock_4k = Arc::new(ManualMarketIndicesClock::from_i64(BASE_MS));
    let (mut h4k, pane_4k) = make_harness(hub_4k, clock_4k, cfg_4k, (1100.0, 720.0));
    h4k.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_4k).engine().catalog().is_some()
    });
    h4k.pump_until_idle(60);

    let choose_btn = widget_ref(&h4k, &pane_4k)
        .root_view()
        .chrome()
        .choose_btn_node();
    h4k.click_node(choose_btn);
    h4k.pump_until_idle(40);
    assert!(widget_ref(&h4k, &pane_4k).is_selector_open());
    h4k.type_text("IDX05");
    h4k.pump_until_idle(40);

    let mut toggle_key = false;
    suite.measure_us(
        "market_indices_frame_selector_search_4096_us",
        2,
        15,
        2500.0,
        || {
            toggle_key = !toggle_key;
            if toggle_key {
                h4k.headless.inject_input(
                    h4k.win,
                    InputKind::Key {
                        code: KeyCode::Unknown('1' as u32),
                        state: KeyState::Down,
                        modifiers: Modifiers::empty(),
                        repeat: false,
                        text: Some(SmolStr::new_static("1")),
                    },
                );
                h4k.headless.inject_input(
                    h4k.win,
                    InputKind::Key {
                        code: KeyCode::Unknown('1' as u32),
                        state: KeyState::Up,
                        modifiers: Modifiers::empty(),
                        repeat: false,
                        text: None,
                    },
                );
            } else {
                h4k.headless
                    .key_tap(h4k.win, KeyCode::Backspace, Modifiers::empty());
            }
            let out = h4k.pump_frame(16.6);
            assert!(out.did_paint || out.motion_only_update);
            black_box(out.did_paint);
        },
    );

    suite.finish();
}
