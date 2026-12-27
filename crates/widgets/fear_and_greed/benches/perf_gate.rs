use std::{hint::black_box, sync::Arc, time::Duration};

use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{
        CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries,
        CryptoFearAndGreedSeries, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, FiniteF64, OptFiniteF64,
        UsStocksFearAndGreedSeries,
    },
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::VenueLoadState,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::Candle,
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, LONGBRIDGE_US, VenueId, VenueRoute},
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use ui::{
    event::{InputKind, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
    reactive::ReactiveRuntime,
    theme::Theme,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::LanguageState,
};
use widget_fear_and_greed::{
    analytics::{
        AlignedPriceSeries, DualMarketAnalytics, MS_PER_DAY, MarketSeriesStore, align_epoch_days,
    },
    config::{FearAndGreedConfig, SentimentMarket, SentimentRangePreset, UsStocksViewMode},
    model::HistoryPoint,
    scene::{SentimentSceneScratch, build_overview_base_scene},
    service::{AlignedPriceCache, PriceCacheLookup},
    view::shell::ViewAction,
    viewport::SentimentViewport,
    widget::FearAndGreedWidget,
};

const END_EPOCH_DAY: i32 = 20_550;

fn day_date(epoch_day: i32) -> CalendarDate {
    let base = time::Date::from_ordinal_date(1970, 1).expect("epoch");
    let d = base + time::Duration::days(i64::from(epoch_day));
    CalendarDate {
        year: d.year() as i16,
        month: u8::from(d.month()),
        day: d.day(),
    }
}

fn ts_ms(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_history(len: usize) -> Vec<HistoryPoint> {
    let start_day = END_EPOCH_DAY - (len as i32) + 1;
    (0..len)
        .map(|i| HistoryPoint {
            date: day_date(start_day + i as i32),
            score_bps: 2500 + ((i as u16 * 47) % 6000),
        })
        .collect()
}

fn make_snapshot(len: usize) -> ModelFearAndGreedSnapshot {
    let start_day = END_EPOCH_DAY - (len as i32) + 1;
    let crypto_hist: Vec<FearAndGreedHistoryPoint> = (0..len)
        .map(|i| FearAndGreedHistoryPoint {
            date: day_date(start_day + i as i32),
            score_bps: 2500 + ((i as u16 * 47) % 6000),
        })
        .collect();
    let us_hist: Vec<FearAndGreedHistoryPoint> = (0..len)
        .map(|i| FearAndGreedHistoryPoint {
            date: day_date(start_day + i as i32),
            score_bps: 3200 + ((i as u16 * 31) % 5000),
        })
        .collect();
    let indicators: Vec<CnnIndicatorSeries> = CnnIndicatorKind::ALL
        .iter()
        .enumerate()
        .map(|(k_idx, &kind)| {
            let ind_hist: Vec<CnnIndicatorPoint> = (0..260)
                .map(|j| {
                    let val = 100.0 + f64::from(j) * 0.4 + (k_idx as f64) * 5.0;
                    CnnIndicatorPoint {
                        date: day_date(END_EPOCH_DAY - 259 + j),
                        value: FiniteF64::new(val).expect("finite"),
                        reference: OptFiniteF64::some(val - 2.0).expect("finite"),
                    }
                })
                .collect();
            CnnIndicatorSeries {
                kind,
                current_score_bps: 5200 + (k_idx as u16) * 200,
                latest_value: OptFiniteF64::from_option(ind_hist.last().map(|p| p.value.get()))
                    .expect("finite"),
                history: ind_hist,
                updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
            }
        })
        .collect();
    ModelFearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: crypto_hist.last().map_or(5000, |p| p.score_bps),
            history: crypto_hist,
            updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
        }),
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: us_hist.last().map_or(5000, |p| p.score_bps),
            history: us_hist,
            indicators,
            updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
        }),
        updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
    }
}

fn spot_listing(route: VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    ListingInfo::new(
        ListingKey::new(route, symbol),
        Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
        SmolStr::new(symbol),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::bit(CapabilityId::Candlesticks),
    )
    .with_status(ListingStatus::Trading)
    .with_description(Some(SmolStr::new(format!("{base}/{quote}"))))
}

fn spawn_harness(
    kytrix: &Arc<InMemoryKytrixHub>,
    market: &Arc<InMemoryMarketHub>,
) -> WidgetHarness {
    let kh = Arc::clone(kytrix);
    let mh = Arc::clone(market);
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<FearAndGreedWidget>()
        .expect("register");
    let encoded = VersionedWidgetConfig::encode(&FearAndGreedConfig::default()).expect("encode");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(FearAndGreedWidget::DESCRIPTOR.id.as_str()),
            config: Some(encoded),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Perf"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("perf_acct")));
            host.venue_states.sync_from_directory(mh.as_ref());
            services.insert::<dyn KytrixDataSource>(kh as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MarketDataSource>(Arc::clone(&mh) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&mh) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(mh as Arc<dyn VenueDirectory>);
        },
    )
}

fn widget_ref(h: &WidgetHarness) -> &FearAndGreedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<FearAndGreedWidget>(&h.primary_pane)
        .expect("widget")
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let history_2y = make_history(730);
    let store_2y = MarketSeriesStore::build(
        SentimentMarket::Crypto,
        6500,
        1_790_000_000_000,
        &history_2y,
    );
    let us_1y = make_history(365);
    let store_us_1y =
        MarketSeriesStore::build(SentimentMarket::UsStocks, 5400, 1_790_000_000_000, &us_1y);
    let dual = DualMarketAnalytics::from_stores(
        Some(store_2y.clone()),
        Some(store_us_1y.clone()),
        Default::default(),
    );

    let btc_key = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTCUSDT",
    );
    let candles_2y: Vec<Candle> = store_2y
        .epoch_days
        .iter()
        .enumerate()
        .map(|(i, &day)| {
            let close = 40_000 + (i as i64) * 25;
            Candle {
                open_time: ts_ms(i64::from(day) * MS_PER_DAY),
                open: Decimal::new(close - 10, 0),
                high: Decimal::new(close + 20, 0),
                low: Decimal::new(close - 20, 0),
                close: Decimal::new(close, 0),
                volume: Decimal::ONE,
                quote_volume: Decimal::ZERO,
                is_closed: true,
            }
        })
        .collect();
    let aligned_btc = Arc::new(AlignedPriceSeries::align_candles(
        SentimentMarket::Crypto,
        btc_key.clone(),
        SmolStr::new_static("BTCUSDT"),
        &store_2y.epoch_days,
        &candles_2y,
    ));

    let mut price_cache = AlignedPriceCache::default();
    price_cache.merge_page(
        SentimentMarket::Crypto,
        &btc_key,
        1,
        &store_2y.epoch_days,
        &candles_2y,
        false,
    );

    let mut vp_1y = SentimentViewport::default();
    vp_1y.apply_range_preset(SentimentRangePreset::Y1, &store_2y.epoch_days);
    let theme = Theme::dark();
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        Translate::new(i18n_locales::catalog::embedded(), Locale::En),
    );
    let mut scratch = SentimentSceneScratch::default();

    let kytrix = Arc::new(InMemoryKytrixHub::new());
    kytrix.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            fear_and_greed: true,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }));
    kytrix.state.write().fear_and_greed = Ok(Some(make_snapshot(730)));

    let market = Arc::new(InMemoryMarketHub::new());
    let binance = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let btc = spot_listing(binance, "BTC", "USDT", "BTCUSDT");
    let spy = spot_listing(lb_us, "SPY", "USD", "SPY/USD");
    market.set_catalog(Vec::new(), vec![btc.clone(), spy.clone()]);
    market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    market.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    {
        let mut st = market.state.write();
        st.candles.insert(btc.key, Ok(candles_2y.clone()));
        st.candles.insert(spy.key, Ok(candles_2y.clone()));
    }

    let mut harness = spawn_harness(&kytrix, &market);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).overview_view().is_some()
    });
    harness.pump_until_idle(60);

    let ws_main = harness.manager.entries()[0].id.clone();
    let ws_blank = {
        let (win, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .add_workspace("Blank", win, reactive, &harness.registry, &harness.host)
            .expect("blank")
    };
    {
        let (win, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .switch_workspace(&ws_main, win, reactive, &harness.registry, &harness.host);
    }
    harness.pump_until_idle(60);

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    suite.measure_batched_us("fng_analytics_build_2y_us", 10, 41, 100.0, || {
        let s = MarketSeriesStore::build(
            SentimentMarket::Crypto,
            6500,
            1_790_000_000_000,
            &history_2y,
        );
        black_box(s.len());
    });

    suite.measure_batched_us("fng_window_stats_prefix_o1_us", 20, 101, 5.0, || {
        let stats = store_2y.window_stats_o1(365, 730);
        black_box(stats.mean_bps);
    });

    suite.measure_batched_us("fng_dual_market_align_1y_us", 10, 41, 50.0, || {
        let idx = align_epoch_days(&store_us_1y.epoch_days, &store_2y.epoch_days, 4);
        black_box(idx.len());
    });

    let last_day = *store_2y.epoch_days.last().unwrap_or(&0);
    let needed_day = *store_2y.epoch_days.first().unwrap_or(&0);
    let cache_len = store_2y.len();
    suite.measure_batched_us("fng_price_align_lru_hit_us", 20, 101, 5.0, || {
        let hit = price_cache.lookup(
            SentimentMarket::Crypto,
            &btc_key,
            1,
            cache_len,
            last_day,
            needed_day,
        );
        black_box(matches!(hit, PriceCacheLookup::FullHit(_)));
    });

    let half = candles_2y.len() / 2;
    let (older_candles, newer_candles) = candles_2y.split_at(half);
    let mut merge_cache = AlignedPriceCache::default();
    suite.measure_batched_us(
        "fng_price_paginated_merge_align_2y_us",
        5,
        25,
        120.0,
        || {
            merge_cache.clear();
            let p1 = merge_cache.merge_page(
                SentimentMarket::Crypto,
                &btc_key,
                1,
                &store_2y.epoch_days,
                newer_candles,
                false,
            );
            let p2 = merge_cache.merge_page(
                SentimentMarket::Crypto,
                &btc_key,
                1,
                &store_2y.epoch_days,
                older_candles,
                false,
            );
            black_box((p1.valid_count, p2.valid_count));
        },
    );

    suite.measure_batched_us("fng_scene_decimate_and_mesh_1y_us", 10, 41, 150.0, || {
        let scene = build_overview_base_scene(
            &store_2y,
            &dual,
            Some(&aligned_btc),
            &vp_1y,
            720.0,
            380.0,
            true,
            true,
            true,
            true,
            true,
            false,
            &theme,
            &lang,
            &mut scratch,
        );
        black_box(scene.content.layers.len());
    });

    suite.measure_us("fng_mount_cold_widget_us", 3, 15, 1_600.0, || {
        {
            let (win, reactive) = harness
                .headless
                .window_and_reactive_mut(harness.win)
                .expect("win");
            harness.manager.switch_workspace(
                &ws_blank,
                win,
                reactive,
                &harness.registry,
                &harness.host,
            );
            harness.manager.warm_cache_mut().remove_workspace(&ws_main);
            harness.manager.switch_workspace(
                &ws_main,
                win,
                reactive,
                &harness.registry,
                &harness.host,
            );
        }
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).overview_view().is_some()
    });
    harness.pump_until_idle(60);

    let plot_rect = harness.rect_of(
        widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .plot_host(),
    );
    let mut scrub_step = 0usize;
    suite.measure_us("fng_hover_scrub_zero_churn_us", 5, 25, 800.0, || {
        scrub_step += 1;
        let frac = ((scrub_step % 20) as f32 + 0.5) / 20.0;
        let x = plot_rect.origin.x.value() + plot_rect.size.width.value() * frac;
        let y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });

    let fixed_x = plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5;
    let base_y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5;
    harness.hover(fixed_x, base_y);
    harness.pump_until_idle(20);
    let mut same_step = 0usize;
    suite.measure_us("fng_hover_same_index_noop_us", 5, 25, 200.0, || {
        same_step += 1;
        let dy = if same_step % 2 == 0 { 0.15 } else { -0.15 };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(fixed_x), px(base_y + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout && !out.did_paint);
        black_box(out.did_paint);
    });
    let mut y_step = 0usize;
    suite.measure_us("fng_hover_same_index_y_follow_us", 5, 25, 300.0, || {
        y_step += 1;
        let frac_y = if y_step % 2 == 0 { 0.35 } else { 0.65 };
        let y = plot_rect.origin.y.value() + plot_rect.size.height.value() * frac_y;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(fixed_x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(out.did_paint && !out.did_layout);
        black_box(out.did_paint);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(60);

    harness.click_node(widget_ref(&harness).toolbar().layers_btn.root());
    harness.pump_frames(2, 16.6);
    let ma7_sw = widget_ref(&harness)
        .layers_popover()
        .expect("layers popover")
        .with_ui(|ui| ui.ma7_switch.root())
        .expect("ui");
    let ma7_rect = harness.rect_of(ma7_sw);
    let ma7_cx = ma7_rect.origin.x.value() + ma7_rect.size.width.value() * 0.5;
    let ma7_cy = ma7_rect.origin.y.value() + ma7_rect.size.height.value() * 0.5;
    suite.measure_us("fng_layers_popover_toggle_frame_us", 3, 15, 1_200.0, || {
        harness.headless.click(harness.win, ma7_cx, ma7_cy);
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    widget_ref(&harness).push_action(ViewAction::ToggleLayersPopover);
    harness.pump_frames(2, 16.6);

    let mut tab_idx = 0usize;
    suite.measure_us("fng_market_tab_switch_us", 3, 15, 3_000.0, || {
        tab_idx = 1 - tab_idx;
        let target = if tab_idx == 0 {
            SentimentMarket::Crypto
        } else {
            SentimentMarket::UsStocks
        };
        widget_ref(&harness).push_action(ViewAction::SelectMarket(target));
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });

    widget_ref(&harness).push_action(ViewAction::SelectMarket(SentimentMarket::UsStocks));
    harness.pump_frames(2, 16.6);

    let mut view_idx = 0usize;
    suite.measure_us(
        "fng_cnn_7_factors_overview_render_us",
        3,
        15,
        3_500.0,
        || {
            view_idx = 1 - view_idx;
            let mode = if view_idx == 0 {
                UsStocksViewMode::Overview
            } else {
                UsStocksViewMode::Factors
            };
            widget_ref(&harness).push_action(ViewAction::SelectUsView(mode));
            let out = harness.pump_frame(16.6);
            black_box(out.did_paint);
        },
    );

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(2, 16.6);

    let mut factor_idx = 0usize;
    suite.measure_us("fng_cnn_factor_detail_chart_us", 3, 15, 2_500.0, || {
        factor_idx = (factor_idx + 1) % CnnIndicatorKind::ALL.len();
        widget_ref(&harness).push_action(ViewAction::SelectCnnIndicator(
            CnnIndicatorKind::ALL[factor_idx],
        ));
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });

    suite.finish();
}
