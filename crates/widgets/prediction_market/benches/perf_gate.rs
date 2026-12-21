use std::{
    hint::black_box,
    sync::{Arc, Mutex},
};

use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentSelection, ListingKey},
    market::{
        Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade, OpenInterestPoint,
        OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint, Ticker,
        TradeSide,
    },
    ports::MarketDataSource,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOrderBook, PredictionOrderBookUpdate,
        PredictionPricePoint, PredictionRange, PredictionSeries, PredictionTrade,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use ui::{
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
    theme::Theme,
};
use venue_kalshi::{book::KalshiReciprocalBook, dto::KalshiLegSide};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    instrument_tabs::InstrumentTabsConfig,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_prediction_market::{
    config::{
        CurveStyle, DepthYAxisUnit, OddsDisplayUnit, PredictionMarketTabConfig,
        ProbabilityScaleMode, SubPanelTab,
    },
    math::YRange,
    scene::{
        BaseChartParams, HoverOverlayParams, SceneScratch, build_base_chart_scene,
        build_depth_base_scene, build_hover_overlay_scene, compute_plot_rect,
    },
    service::StreamDelta,
    store::{PredictionBookEngine, SeriesStore},
    view::actions::ViewAction,
    viewport::ChartViewport,
    widget::PredictionMarketWidget,
};

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn make_event(event_id: &str, count: usize) -> PredictionEventDetail {
    let ev_ref = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new(event_id),
    };
    let mut markets = Vec::with_capacity(count);
    for i in 0..count {
        let m_ref = PredictionMarketRef {
            event: ev_ref.clone(),
            market_id: SmolStr::from(format!("m-{i}")),
        };
        let yes_leg = PredictionLegRef {
            market: m_ref.clone(),
            leg_id: SmolStr::from(format!("y-{i}")),
        };
        markets.push(PredictionMarket {
            market: m_ref,
            label: SmolStr::from(format!("Outcome {i}")),
            group_key: SmolStr::new_static("g"),
            group_label: SmolStr::new_static("G"),
            open: true,
            status: PredictionMarketStatus::Open,
            resolved_outcome: None,
            headline: i == 0,
            volume: Some(dec(10_000.0)),
            volume_24h: Some(dec(2_000.0)),
            liquidity: Some(dec(5_000.0)),
            end_time: Some(UnixMillis::new(1_900_000_000_000).unwrap()),
            description: None,
            condition_id: None,
            legs: vec![PredictionLeg {
                leg: yes_leg.clone(),
                label: SmolStr::new_static("Yes"),
                probability: Some(dec(0.50)),
            }],
            default_leg: Some(yes_leg),
        });
    }
    PredictionEventDetail {
        event: ev_ref,
        title: SmolStr::from(format!("Bench Event {event_id}")),
        description: None,
        resolution_source: None,
        mutually_exclusive: Some(true),
        volume: Some(dec(120_000.0)),
        volume_24h: Some(dec(24_000.0)),
        liquidity: Some(dec(30_000.0)),
        end_time: Some(UnixMillis::new(1_900_000_000_000).unwrap()),
        markets,
    }
}

fn make_series(
    legs: &[PredictionLegRef],
    n: usize,
    start_ms: i64,
    step_ms: i64,
) -> Vec<PredictionSeries> {
    legs.iter()
        .enumerate()
        .map(|(k, leg)| {
            let mut points = Vec::with_capacity(n);
            for i in 0..n {
                let p =
                    (0.15 + (k as f64) * 0.05 + ((i as f64) * 0.08).sin() * 0.06).clamp(0.01, 0.99);
                points.push(PredictionPricePoint {
                    timestamp: UnixMillis::new(start_ms + (i as i64) * step_ms).unwrap(),
                    probability: dec(p),
                });
            }
            PredictionSeries {
                leg: leg.clone(),
                points,
            }
        })
        .collect()
}

fn make_book(leg: PredictionLegRef, levels: usize) -> PredictionOrderBook {
    let mut bids = Vec::with_capacity(levels);
    let mut asks = Vec::with_capacity(levels);
    for i in 0..levels {
        let bp = (0.499 - (i as f64) * 0.0001).clamp(0.001, 0.499);
        let ap = (0.501 + (i as f64) * 0.0001).clamp(0.501, 0.999);
        bids.push(OrderBookLevel {
            price: dec(bp),
            quantity: dec(50.0 + (i % 100) as f64),
        });
        asks.push(OrderBookLevel {
            price: dec(ap),
            quantity: dec(60.0 + (i % 100) as f64),
        });
    }
    PredictionOrderBook {
        leg,
        tick_size: dec(0.0001),
        bids,
        asks,
        last_trade_price: Some(dec(0.50)),
        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
    }
}

struct BenchSource {
    event: PredictionEventDetail,
    series_producers: Mutex<Vec<StreamProducer<Vec<PredictionSeries>>>>,
    book_producers: Mutex<Vec<StreamProducer<Vec<PredictionOrderBookUpdate>>>>,
    trade_producers: Mutex<Vec<StreamProducer<Vec<PredictionTrade>>>>,
}

impl BenchSource {
    fn new(event: PredictionEventDetail) -> Arc<Self> {
        Arc::new(Self {
            event,
            series_producers: Mutex::new(Vec::new()),
            book_producers: Mutex::new(Vec::new()),
            trade_producers: Mutex::new(Vec::new()),
        })
    }
}

impl MarketDataSource for BenchSource {
    fn candles(&self, _: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn subscribe_candles(
        &self,
        _: ListingKey,
        _: market_model::market::TimeFrame,
        _: market_model::market::Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn order_book(
        &self,
        _: ListingKey,
        _: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async { Err(MarketError::NoOrderBook) })
    }
    fn subscribe_order_book(
        &self,
        _: ListingKey,
        _: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn trades(
        &self,
        _: ListingKey,
        _: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn subscribe_trades(
        &self,
        _: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn subscribe_force_orders(
        &self,
        _: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn ticker(&self, _: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn all_tickers(&self, _: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn subscribe_ticker(
        &self,
        _: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn open_interest(
        &self,
        _: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn top_trader_account_ratio(
        &self,
        _: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn top_trader_position_ratio(
        &self,
        _: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn long_short_account_ratio(
        &self,
        _: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn taker_volume(
        &self,
        _: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn prediction_events(
        &self,
        _: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        Box::pin(async {
            Ok(PredictionEventsPage {
                events: Vec::new(),
                categories: Vec::new(),
                next_cursor: None,
            })
        })
    }
    fn prediction_event(
        &self,
        _: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        let ev = self.event.clone();
        Box::pin(async move { Ok(ev) })
    }
    fn prediction_series(
        &self,
        _: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        _: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        let s = make_series(&legs, 200, 1_700_000_000_000, 60_000);
        Box::pin(async move { Ok(s) })
    }
    fn subscribe_prediction_series(
        &self,
        _: PredictionEventRef,
        _: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        let (prod, stream) = data_stream_channel(32);
        self.series_producers.lock().unwrap().push(prod);
        Box::pin(async move { Ok(stream) })
    }
    fn prediction_order_book(
        &self,
        _: PredictionEventRef,
        _: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        let b = make_book(leg, 40);
        Box::pin(async move { Ok(b) })
    }
    fn subscribe_prediction_order_book(
        &self,
        _: PredictionEventRef,
        _: Vec<PredictionLegRef>,
        _: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        let (prod, stream) = data_stream_channel(32);
        self.book_producers.lock().unwrap().push(prod);
        Box::pin(async move { Ok(stream) })
    }
    fn prediction_trades(
        &self,
        _: PredictionEventRef,
        _: Vec<PredictionLegRef>,
        _: PredictionLegRef,
        _: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn subscribe_prediction_trades(
        &self,
        _: PredictionEventRef,
        _: Vec<PredictionLegRef>,
        _: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        let (prod, stream) = data_stream_channel(32);
        self.trade_producers.lock().unwrap().push(prod);
        Box::pin(async move { Ok(stream) })
    }
}

fn mount_bench_harness(source: Arc<BenchSource>, tabs: usize) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .unwrap();
    let mut tab_entries = Vec::with_capacity(tabs);
    for i in 0..tabs {
        tab_entries.push(widget::instrument_tabs::InstrumentTabEntry::with_selection(
            InstrumentSelection::new(ListingKey::new(
                VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
                SmolStr::from(format!("ev-{i}")),
            )),
            true,
        ));
    }
    let cfg = InstrumentTabsConfig::<PredictionMarketTabConfig> {
        tabs: tab_entries,
        active_tab: 0,
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).unwrap();
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(PredictionMarketWidget::DESCRIPTOR.id.as_str()),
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
            name: SmolStr::new_static("Bench"),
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
            let src: Arc<dyn MarketDataSource> = source;
            services.insert(src);
            host.venue_states
                .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
        },
    )
}

fn main() {
    let ev = make_event("b-0", 12);
    let legs: Vec<_> = ev
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    let src_live = BenchSource::new(ev.clone());
    let mut harness = mount_bench_harness(src_live, 2);
    harness.pump_frames(8, 16.6);
    let _ = harness.readback();
    let _ = harness.pump_frame(16.6);
    let backend_name = harness.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);
    let theme = Theme::dark();
    let mut store = SeriesStore::default();
    let series = make_series(&legs, 4096, 1_700_000_000_000, 1_000);
    store.ingest_series(&series, &[]);
    let mut vp = ChartViewport::default();
    vp.set_data_bounds(1_700_000_000_000, 1_700_000_000_000 + 4095 * 1_000);
    vp.hover_pos = Some(LogicalPoint::new(px(360.0), px(180.0)));
    let vis: Vec<usize> = (0..12).collect();
    let mut scratch = SceneScratch::default();

    suite.measure_us("pm_base_scene_12x4096_us", 4, 24, 2_000.0, || {
        black_box(build_base_chart_scene(
            &store,
            &vp,
            BaseChartParams {
                theme: &theme,
                total_w: 960.0,
                total_h: 460.0,
                scale_mode: ProbabilityScaleMode::Auto,
                odds_unit: OddsDisplayUnit::Percent,
                curve_style: CurveStyle::Step,
                show_area_fill: false,
                show_spread_guides: true,
                show_midline_50: true,
                visible_indices: &vis,
                best_bid: Some(0.49),
                best_ask: Some(0.51),
                hovered_curve_idx: None,
            },
            &mut scratch,
        ));
    });

    let plot = compute_plot_rect(960.0, 460.0);
    let y_range = YRange::sanitized(0.0, 1.0);
    suite.measure_batched_us("pm_hover_eval_12x4096_us", 8, 24, 50.0, || {
        black_box(build_hover_overlay_scene(
            &store,
            &vp,
            HoverOverlayParams {
                theme: &theme,
                plot,
                y_range,
                scale_mode: ProbabilityScaleMode::Auto,
                odds_unit: OddsDisplayUnit::Percent,
                visible_indices: &vis,
            },
        ));
    });

    let mut book = PredictionBookEngine::default();
    let snap_5000 = make_book(legs[0].clone(), 2_500);
    book.apply_snapshot(&snap_5000, 10, DepthYAxisUnit::Shares);
    suite.measure_us("pm_book_reconcile_5000_us", 4, 20, 250.0, || {
        book.reconcile(10, DepthYAxisUnit::Shares);
        black_box(book.bids.len());
    });

    suite.measure_batched_us("pm_depth_curve_build_us", 8, 24, 600.0, || {
        black_box(build_depth_base_scene(
            &book,
            &theme,
            640.0,
            240.0,
            OddsDisplayUnit::Percent,
            DepthYAxisUnit::Shares,
            &mut scratch,
        ));
    });

    let mut kalshi_book = KalshiReciprocalBook::new();
    let yes_lvls: Vec<(Decimal, Decimal)> = (0..100)
        .map(|i| (dec(0.01 + (i as f64) * 0.004), dec(100.0)))
        .collect();
    let no_lvls: Vec<(Decimal, Decimal)> = (0..100)
        .map(|i| (dec(0.01 + (i as f64) * 0.004), dec(100.0)))
        .collect();
    kalshi_book.replace_snapshot(yes_lvls, no_lvls, Some(1));
    suite.measure_batched_us("pm_kalshi_orderbook_normalize_200_us", 8, 24, 50.0, || {
        black_box(kalshi_book.project_for_leg(
            KalshiLegSide::Yes,
            legs[0].clone(),
            dec(0.01),
            Some(dec(0.50)),
            UnixMillis::new(1_700_000_000_000).unwrap(),
        ));
    });

    let src_mount = BenchSource::new(ev);
    let mut mount_harness = mount_bench_harness(src_mount, 1);
    mount_harness.pump_frames(2, 16.6);
    let pm_widget_id = PredictionMarketWidget::DESCRIPTOR.id;
    suite.measure_us("pm_first_mount_frame_us", 2, 12, 10_000.0, || {
        {
            let (window, reactive) = mount_harness
                .headless
                .window_and_reactive_mut(mount_harness.win)
                .unwrap();
            let pane_id = mount_harness.primary_pane.clone();
            assert!(mount_harness.manager.set_pane_widget(
                &pane_id,
                &pm_widget_id,
                window,
                reactive,
                &mount_harness.registry,
                &mount_harness.host,
            ));
        }
        mount_harness.pump_frame(16.6);
    });

    let mut tick_seq = 0i64;
    suite.measure_us("pm_live_series_tick_frame_us", 3, 15, 2_000.0, || {
        tick_seq += 1;
        let batch = make_series(&legs[..4], 1, 1_700_100_000_000 + tick_seq * 60_000, 60_000);
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_stream_delta(StreamDelta::Series(batch));
        }
        harness.pump_frame(16.6);
    });

    let mut zoom_i = 0usize;
    suite.measure_us("pm_zoom_pan_frame_us", 3, 15, 2_000.0, || {
        zoom_i += 1;
        let delta = if zoom_i.is_multiple_of(2) {
            120.0
        } else {
            -120.0
        };
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ChartWheel {
            position: LogicalPoint::new(px(300.0), px(200.0)),
            delta_y: delta,
        });
        harness.pump_frame(16.6);
    });

    let mut ruler_i = 0usize;
    suite.measure_us("pm_ruler_drag_frame_us", 3, 15, 2_000.0, || {
        ruler_i += 1;
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        if ruler_i == 1 {
            w.push_action(ViewAction::ChartPointerDown {
                position: LogicalPoint::new(px(160.0), px(180.0)),
                shift: true,
                click_count: 1,
            });
        }
        w.push_action(ViewAction::ChartPointerMove(LogicalPoint::new(
            px(200.0 + ((ruler_i % 10) as f32) * 15.0),
            px(160.0),
        )));
        harness.pump_frame(16.6);
    });

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Book));
    }
    harness.pump_frames(2, 16.6);

    let mut book_seq = 0usize;
    suite.measure_us("pm_book_live_delta_frame_us", 3, 15, 2_000.0, || {
        book_seq += 1;
        let upd = vec![PredictionOrderBookUpdate::Levels {
            bids: vec![OrderBookLevel {
                price: dec(0.49),
                quantity: dec(100.0 + (book_seq % 50) as f64),
            }],
            asks: vec![OrderBookLevel {
                price: dec(0.51),
                quantity: dec(110.0 + (book_seq % 50) as f64),
            }],
            timestamp: UnixMillis::new(1_700_200_000_000 + book_seq as i64).unwrap(),
        }];
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_stream_delta(StreamDelta::Book(upd));
        }
        harness.pump_frame(16.6);
    });

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Trades));
    }
    harness.pump_frames(2, 16.6);

    let mut trade_seq = 0usize;
    suite.measure_us("pm_trade_tape_burst_64_frame_us", 3, 15, 2_000.0, || {
        trade_seq += 1;
        let burst: Vec<PredictionTrade> = (0..64)
            .map(|i| PredictionTrade {
                trade_id: SmolStr::from(format!("b-{trade_seq}-{i}")),
                leg: legs[0].clone(),
                price: dec(0.51),
                size: dec(15.0),
                notional: dec(7.65),
                side: if i % 2 == 0 {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                timestamp: UnixMillis::new(1_700_300_000_000 + (trade_seq as i64) * 100 + i)
                    .unwrap(),
            })
            .collect();
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_stream_delta(StreamDelta::Trades(burst));
        }
        harness.pump_frame(16.6);
    });

    let mut tab_i = 0usize;
    suite.measure_us("pm_tab_switch_warm_frame_us", 3, 15, 2_500.0, || {
        tab_i += 1;
        let tab_idx = tab_i % 2;
        harness.click_a11y(accesskit::Role::Tab, &format!("ev-{tab_idx}"));
        harness.pump_frame(16.6);
    });

    suite.finish();
}
