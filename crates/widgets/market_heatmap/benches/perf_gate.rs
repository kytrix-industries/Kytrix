use std::{cell::RefCell, hint::black_box, rc::Rc, sync::Arc, time::Duration};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::calendar::MarketSessionKind;
use market_model::{
    error::MarketError,
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, EquitySnapshot, EquityTradeStatus, ForceOrder,
        LongShortRatioPoint, MarketTrade, OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate,
        PerpMarketSnapshot, StatsQuery, TakerVolumePoint, Ticker, TimeFrame,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, OKX_SPOT, OKX_SWAP, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    event::{InputKind, Modifiers},
    finance::treemap::{TREEMAP_GUTTER, TreemapItem, TreemapLayoutRect, fit_treemap_top_k},
    headless::HeadlessBackend,
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    runtime::types::Dispatcher,
    style::LayoutStyle,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::LanguageState,
};
use widget_market_heatmap::{
    config::{
        AreaScaleMode, EquityColorMetric, EquityLayoutMode, EquitySizeMetric, MarketHeatmapConfig,
        MarketHeatmapTab, PerpColorMetric, PerpSizeMetric, SpotTabConfig, TileLimit,
    },
    model::{
        EquityBuildOptions, HeatmapTiming, PerpBuildOptions, RoutePerpAnswer, RouteTickerAnswer,
        SpotBuildOptions, build_equity_scene, combine_perp_snapshots, combine_spot_snapshots,
        format_countdown, parse_venue_perp_snapshot, parse_venue_spot_snapshot,
    },
    render::{BodySyncState, mount_body, sync_body, sync_search_visuals, update_countdown_text},
    us_universe::{SP500_CONSTITUENTS, UsUniverseKind, us_equity_route},
    widget::MarketHeatmapWidget,
};

const ALL_TICKERS_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

const PERP_SNAP_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::PerpSnapshots);

fn spot_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_decimal("0.01").expect("price tick"),
        qty_step: parse_decimal("0.001").expect("qty step"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: ALL_TICKERS_CAPS,
    }
}

fn perp_entry(route: &VenueRoute, base: &str, symbol: &str) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(symbol),
        price_tick: parse_decimal("0.01").expect("price tick"),
        qty_step: parse_decimal("0.001").expect("qty step"),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: PERP_SNAP_CAPS,
    }
}

fn make_ticker(key: ListingKey, open: Decimal, last: Decimal, quote_volume: Decimal) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open,
        high: None,
        low: None,
        last,
        volume: Decimal::ZERO,
        quote_volume: Some(quote_volume),
        mark_price: None,
        index_price: None,
    }
}

fn make_route_answer(
    route: &VenueRoute,
    base_count: usize,
    scale: u64,
    include_usdc: bool,
) -> RouteTickerAnswer {
    let cap = if include_usdc {
        base_count * 2
    } else {
        base_count
    };
    let mut listings = Vec::with_capacity(cap);
    let mut tickers = Vec::with_capacity(cap);
    for i in 0..base_count {
        let base = format!("A{i:03}");
        let open = Decimal::from(100 + (i % 50) as u64);
        let last = if i % 2 == 0 {
            open + Decimal::from(5)
        } else {
            open - Decimal::from(3)
        };
        let vol = Decimal::from(((base_count - i) as u64) * scale);
        let e_usdt = spot_entry(route, &base, "USDT", &format!("{base}USDT"));
        tickers.push(make_ticker(e_usdt.key.clone(), open, last, vol));
        listings.push(e_usdt);
        if include_usdc {
            let e_usdc = spot_entry(route, &base, "USDC", &format!("{base}USDC"));
            tickers.push(make_ticker(
                e_usdc.key.clone(),
                open,
                last,
                vol / Decimal::from(2),
            ));
            listings.push(e_usdc);
        }
    }
    RouteTickerAnswer { listings, tickers }
}

fn make_perp_route_answer(
    route: &VenueRoute,
    base_count: usize,
    scale: u64,
    interval_hours: u8,
) -> RoutePerpAnswer {
    let mut listings = Vec::with_capacity(base_count);
    let mut snapshots = Vec::with_capacity(base_count);
    for i in 0..base_count {
        let base = format!("P{i:03}");
        let info = perp_entry(route, &base, &format!("{base}USDT"));
        let open = Decimal::from(100 + (i % 40) as u64);
        let last = if i % 2 == 0 {
            open + Decimal::from(4)
        } else {
            open - Decimal::from(3)
        };
        let qvol = Decimal::from(((base_count - i) as u64) * scale * 2);
        let oi = Decimal::from(((base_count - i) as u64) * scale);
        let rate_bps = ((i as i64) % 15) - 5;
        snapshots.push(PerpMarketSnapshot {
            listing: info.key.clone(),
            timestamp: UnixMillis::ZERO,
            open,
            high: None,
            low: None,
            last,
            volume: Decimal::from(1_000),
            quote_volume: Some(qvol),
            mark_price: Some(last),
            index_price: Some(last),
            funding_rate: Some(Decimal::new(rate_bps, 5)),
            funding_interval_hours: Some(interval_hours),
            next_funding_time: None,
            open_interest: None,
            open_interest_notional: Some(oi),
        });
        listings.push(info);
    }
    RoutePerpAnswer {
        listings,
        snapshots,
    }
}

fn make_sp500_snapshots() -> Vec<EquitySnapshot> {
    let route = us_equity_route();
    let mut out = Vec::with_capacity(SP500_CONSTITUENTS.len());
    for (i, c) in SP500_CONSTITUENTS.iter().enumerate() {
        let instrument = Instrument::Spot {
            base: SmolStr::new_static(c.symbol),
            quote: SmolStr::new_static("USD"),
            disambiguator: None,
        };
        let key = instrument.listing_key(route.clone());
        let prev = Decimal::from(100 + (i % 200) as u64);
        let delta = ((i as i64) % 11) - 5;
        let last = (prev + Decimal::from(delta)).max(Decimal::ONE);
        let rank = (SP500_CONSTITUENTS.len() - i) as u64;
        out.push(EquitySnapshot {
            listing: key,
            timestamp: UnixMillis::new(1_735_689_600_000).expect("ts"),
            last,
            prev_close: Some(prev),
            open: Some(prev),
            high: None,
            low: None,
            volume: Decimal::from(rank * 50_000),
            turnover: Some(Decimal::from(rank * 15_000_000)),
            change_pct: None,
            market_cap: Some(Decimal::from(rank * 6_000_000_000)),
            volume_ratio: Some(Decimal::new(80 + ((i % 200) as i64), 2)),
            turnover_rate: None,
            trade_status: EquityTradeStatus::Normal,
            pre_market: None,
            post_market: None,
            overnight: None,
        });
    }
    out
}

struct PerfRig {
    hub: InMemoryMarketHub,
    answers: Mutex<AHashMap<VenueRoute, Vec<Ticker>>>,
}

impl PerfRig {
    fn new(base_count: usize) -> Arc<Self> {
        let hub = InMemoryMarketHub::new();
        let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
        let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
        let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
        let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
        let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

        let mut listings = Vec::new();
        let mut b_tickers = Vec::new();
        let mut o_tickers = Vec::new();
        let mut h_tickers = Vec::new();

        for i in 0..base_count {
            let base = match i {
                0 => SmolStr::new_static("BTC"),
                1 => SmolStr::new_static("ETH"),
                _ => SmolStr::from(format!("C{i:02}")),
            };
            let open = Decimal::from(100u64);
            let last = if i % 2 == 0 {
                Decimal::from(108u64)
            } else {
                Decimal::from(94u64)
            };
            let vol = Decimal::from((500_000_000.0 / ((i as f64) + 1.0).powf(0.6)) as u64);

            let be_u = spot_entry(&binance_spot, &base, "USDT", &format!("{base}USDT"));
            b_tickers.push(make_ticker(be_u.key.clone(), open, last, vol));
            listings.push(be_u);

            if i != 1 {
                let be_c = spot_entry(&binance_spot, &base, "USDC", &format!("{base}USDC"));
                b_tickers.push(make_ticker(
                    be_c.key.clone(),
                    open,
                    last,
                    vol / Decimal::from(2),
                ));
                listings.push(be_c);

                let oe_u = spot_entry(&okx_spot, &base, "USDT", &format!("{base}-USDT"));
                o_tickers.push(make_ticker(
                    oe_u.key.clone(),
                    open,
                    last,
                    vol / Decimal::from(3),
                ));
                listings.push(oe_u);
            }

            if i % 3 == 0 {
                let he_c = spot_entry(&hl_spot, &base, "USDC", &format!("{base}USDC"));
                h_tickers.push(make_ticker(
                    he_c.key.clone(),
                    open,
                    last,
                    vol / Decimal::from(4),
                ));
                listings.push(he_c);
            }
        }

        let bp = perp_entry(&binance_perp, "BTC", "BTCUSDT");
        let os = perp_entry(&okx_swap, "ETH", "ETH-USDT-SWAP");
        let hp = perp_entry(&hl_perp, "SOL", "SOL-PERP");
        listings.extend([bp, os, hp]);

        let scopes = vec![
            ScopeDescriptor {
                route: binance_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: binance_perp,
                capabilities: PERP_SNAP_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_swap,
                capabilities: PERP_SNAP_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: hl_spot.clone(),
                capabilities: ALL_TICKERS_CAPS,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: hl_perp,
                capabilities: PERP_SNAP_CAPS,
                has_catalog: true,
            },
        ];
        hub.set_catalog(scopes, listings);

        let mut answers = AHashMap::new();
        answers.insert(binance_spot, b_tickers);
        answers.insert(okx_spot, o_tickers);
        answers.insert(hl_spot, h_tickers);

        Arc::new(Self {
            hub,
            answers: Mutex::new(answers),
        })
    }
}

impl CatalogReader for PerfRig {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.hub.snapshot()
    }
    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.hub.subscribe_generation()
    }
    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.hub.supported_timeframes(route)
    }
    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.hub.supported_adjustments(route)
    }
    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.hub.order_book_depth(route)
    }
}

impl MarketDataSource for PerfRig {
    fn candles(&self, q: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.hub.candles(q)
    }
    fn subscribe_candles(
        &self,
        l: ListingKey,
        tf: TimeFrame,
        adj: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.hub.subscribe_candles(l, tf, adj)
    }
    fn order_book(
        &self,
        l: ListingKey,
        d: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.hub.order_book(l, d)
    }
    fn subscribe_order_book(
        &self,
        l: ListingKey,
        d: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.hub.subscribe_order_book(l, d)
    }
    fn trades(
        &self,
        l: ListingKey,
        lim: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.hub.trades(l, lim)
    }
    fn subscribe_trades(
        &self,
        l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.hub.subscribe_trades(l)
    }
    fn subscribe_force_orders(
        &self,
        r: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.hub.subscribe_force_orders(r)
    }
    fn ticker(&self, l: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.hub.ticker(l)
    }
    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        let data = self.answers.lock().get(&route).cloned().unwrap_or_default();
        Box::pin(async move { Ok(data) })
    }
    fn subscribe_ticker(
        &self,
        l: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.hub.subscribe_ticker(l)
    }
    fn open_interest(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.hub.open_interest(q)
    }
    fn top_trader_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_account_ratio(q)
    }
    fn top_trader_position_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_position_ratio(q)
    }
    fn long_short_account_ratio(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.long_short_account_ratio(q)
    }
    fn taker_volume(
        &self,
        q: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.hub.taker_volume(q)
    }
    fn prediction_events(
        &self,
        q: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.hub.prediction_events(q)
    }
    fn prediction_event(
        &self,
        e: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.hub.prediction_event(e)
    }
    fn prediction_series(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        r: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.hub.prediction_series(e, legs, r)
    }
    fn subscribe_prediction_series(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.hub.subscribe_prediction_series(e, legs)
    }
    fn prediction_order_book(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.hub.prediction_order_book(e, legs, leg)
    }
    fn subscribe_prediction_order_book(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.hub.subscribe_prediction_order_book(e, legs, leg)
    }
    fn prediction_trades(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        self.hub.prediction_trades(e, legs, leg, limit)
    }
    fn subscribe_prediction_trades(
        &self,
        e: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        self.hub.subscribe_prediction_trades(e, legs, leg)
    }
}

fn treemap_tiles(harness: &WidgetHarness) -> Vec<ui::headless::DomDumpNode> {
    let group = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap")
        .expect("treemap group");
    let tiles_layer = harness
        .window()
        .children(group.id)
        .into_iter()
        .last()
        .expect("tiles layer");
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.parent == Some(tiles_layer)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .collect()
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let rig = PerfRig::new(60);
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketHeatmapWidget>()
        .expect("register market_heatmap");
    let pane_id = PaneId::generate();
    let cfg = MarketHeatmapConfig {
        tile_limit: TileLimit::Top30,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        ..Default::default()
    };
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.market_heatmap"),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfMhm"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let rig_setup = Arc::clone(&rig);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            services.insert::<dyn CatalogReader>(Arc::clone(&rig_setup) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&rig_setup) as Arc<dyn MarketDataSource>,
            );
            services.insert(Arc::new(HeatmapTiming {
                refresh_interval_override: Some(Duration::from_secs(60)),
                attempt_timeout: Duration::from_secs(5),
            }));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t == "BTC") && h.visible_texts().iter().any(|t| t == "ETH")
    });
    let _ = harness.readback();
    harness.pump_until_idle(60);
    let backend_name = harness.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);

    let parse_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let parse_answer = make_route_answer(&parse_route, 1000, 1000, true);
    let parse_answers = vec![parse_answer];
    suite.measure_batched_us("mhm_parse_venue_2000_tickers_us", 5, 31, 1500.0, || {
        let snap =
            parse_venue_spot_snapshot(VenueId::Binance, parse_answers.clone()).expect("parse");
        black_box(snap.entries.len());
    });

    let snap_b = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Binance,
            vec![make_route_answer(
                &VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
                1500,
                1000,
                true,
            )],
        )
        .expect("b"),
    );
    let snap_o = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Okx,
            vec![make_route_answer(
                &VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
                1500,
                700,
                true,
            )],
        )
        .expect("o"),
    );
    let snap_h = Arc::new(
        parse_venue_spot_snapshot(
            VenueId::Hyperliquid,
            vec![make_route_answer(
                &VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
                1500,
                500,
                false,
            )],
        )
        .expect("h"),
    );
    let selected = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
    let snaps = [
        Arc::clone(&snap_b),
        Arc::clone(&snap_o),
        Arc::clone(&snap_h),
    ];
    let opts = SpotBuildOptions {
        tile_limit: 30,
        area_scale: AreaScaleMode::Linear,
        exclude_stablecoins: true,
        exclude_majors: false,
    };
    suite.measure_batched_us("mhm_combine_3venues_1500_bases_us", 5, 31, 500.0, || {
        let scene = combine_spot_snapshots(&selected, &snaps, opts).expect("combine");
        black_box(scene.tiles.len());
    });

    let perp_b = Arc::new(
        parse_venue_perp_snapshot(
            VenueId::Binance,
            vec![make_perp_route_answer(
                &VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
                600,
                1000,
                8,
            )],
        )
        .expect("perp b"),
    );
    let perp_o = Arc::new(
        parse_venue_perp_snapshot(
            VenueId::Okx,
            vec![make_perp_route_answer(
                &VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
                600,
                700,
                8,
            )],
        )
        .expect("perp o"),
    );
    let perp_h = Arc::new(
        parse_venue_perp_snapshot(
            VenueId::Hyperliquid,
            vec![make_perp_route_answer(
                &VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                600,
                500,
                1,
            )],
        )
        .expect("perp h"),
    );
    let perp_snaps = [perp_b, perp_o, perp_h];
    let perp_opts = PerpBuildOptions {
        size_metric: PerpSizeMetric::OpenInterest,
        color_metric: PerpColorMetric::FundingApr,
        tile_limit: 50,
        area_scale: AreaScaleMode::Balanced,
        exclude_stablecoins: true,
        exclude_majors: false,
    };
    suite.measure_batched_us("mhm_combine_perps_3venues_us", 5, 31, 600.0, || {
        let scene = combine_perp_snapshots(&selected, &perp_snaps, perp_opts).expect("perps");
        black_box(scene.tiles.len());
    });

    let sp500_snaps = make_sp500_snapshots();
    let eq_opts = EquityBuildOptions {
        universe: UsUniverseKind::Sp500,
        size_metric: EquitySizeMetric::MarketCap,
        color_metric: EquityColorMetric::Change1d,
        layout_mode: EquityLayoutMode::Sector,
        active_sector: None,
        tile_limit: 100,
        area_scale: AreaScaleMode::Balanced,
        session: MarketSessionKind::Open,
    };
    suite.measure_batched_us("mhm_build_us_sp500_sectors_us", 5, 31, 400.0, || {
        let scene = build_equity_scene(&sp500_snaps, eq_opts);
        black_box((scene.tiles.len(), scene.groups.len()));
    });

    let combined_scene = combine_spot_snapshots(&selected, &snaps, opts).expect("combined");
    let treemap_items: Vec<TreemapItem> = combined_scene
        .tiles
        .iter()
        .map(|tile| TreemapItem {
            id: tile.id.clone(),
            title: tile.title.clone(),
            subtitle: tile.subtitle.clone(),
            detail: tile.detail.clone(),
            weight: tile.weight,
            color: tile.color,
            highlighted: false,
            dimmed: false,
        })
        .collect();
    let fit_bounds = LogicalRect::new(px(0.0), px(0.0), px(960.0), px(640.0));
    let mut fit_scratch: Vec<TreemapLayoutRect> = Vec::with_capacity(30);
    let mut fitted_out = Vec::with_capacity(30);
    fit_treemap_top_k(
        &treemap_items,
        fit_bounds,
        TREEMAP_GUTTER,
        30,
        &mut fit_scratch,
        &mut fitted_out,
    );
    suite.measure_batched_us("mhm_squarified_top30_fit_us", 5, 31, 10.0, || {
        fit_treemap_top_k(
            &treemap_items,
            fit_bounds,
            TREEMAP_GUTTER,
            30,
            &mut fit_scratch,
            &mut fitted_out,
        );
        black_box(fitted_out.len());
    });

    let mut toggle_resize = false;
    suite.measure_us("mhm_resize_recompute_and_sync_us", 3, 15, 1_800.0, || {
        toggle_resize = !toggle_resize;
        let (w, h) = if toggle_resize {
            (960.0, 620.0)
        } else {
            (1280.0, 800.0)
        };
        harness.resize(w, h);
        let _ = harness.pump_frame(16.6);
        let _ = harness.pump_frame(16.6);
    });
    harness.resize(1280.0, 800.0);
    harness.pump_frames(3, 16.6);
    harness.pump_until_idle(60);

    let tiles = treemap_tiles(&harness);
    let btc_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("BTC "))
        })
        .expect("btc tile")
        .clone();
    let eth_tile = tiles
        .iter()
        .find(|n| {
            n.a11y_label
                .as_deref()
                .is_some_and(|l| l.starts_with("ETH "))
        })
        .expect("eth tile")
        .clone();

    let btc_cx = btc_tile.x + btc_tile.width * 0.5;
    let btc_cy = btc_tile.y + btc_tile.height * 0.5;
    let eth_cx = eth_tile.x + eth_tile.width * 0.5;
    let eth_cy = eth_tile.y + eth_tile.height * 0.5;

    harness.hover(btc_cx, btc_cy);
    harness.pump_until_idle(40);

    let mut move_step = 0usize;
    suite.measure_us("mhm_hover_move_step_us", 5, 25, 500.0, || {
        move_step += 1;
        let dx = if move_step.is_multiple_of(2) {
            12.0
        } else {
            -12.0
        };
        let dy = if move_step.is_multiple_of(3) {
            8.0
        } else {
            -8.0
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(btc_cx + dx), px(btc_cy + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    let mut switch_step = 0usize;
    suite.measure_us("mhm_hover_tile_switch_step_us", 5, 25, 500.0, || {
        switch_step += 1;
        let (tx, ty) = if switch_step.is_multiple_of(2) {
            (btc_cx, btc_cy)
        } else {
            (eth_cx, eth_cy)
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(tx), px(ty)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(40);

    let cd_win = harness
        .headless
        .create_window(
            "mhm-countdown-bench",
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("cd win");
    let cd_theme = {
        let reactive = harness.headless.reactive_mut();
        ThemeSignal::new(reactive, ThemeConfig::default())
    };
    let cd_lang = {
        let reactive = harness.headless.reactive_mut();
        LanguageState::new(
            reactive,
            Translate::new(i18n_locales::catalog::embedded(), Locale::En),
        )
    };
    let cd_cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        tile_limit: TileLimit::Top30,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance, VenueId::Okx],
            ..Default::default()
        },
        ..Default::default()
    };
    let cd_actions = Rc::new(RefCell::new(Vec::new()));
    let cd_disp = Dispatcher::new();
    let mut cd_handles = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(cd_win)
            .expect("cd window");
        let theme = cd_theme.get_untracked(reactive);
        let mut ui = UiContext::new(window, theme);
        let root = CanvasRoot::mount(&mut ui, LayoutStyle::default().column().fill());
        mount_body(
            &mut ui,
            root,
            &cd_cfg,
            &[VenueId::Binance, VenueId::Okx],
            &[],
            &cd_actions,
            &cd_disp,
            &cd_lang,
        )
    };
    let _ = harness
        .headless
        .step_window(cd_win, 16.6)
        .expect("step cd init");
    let initial_cd = SmolStr::new_static("59s");
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(cd_win)
            .expect("cd window");
        let theme = cd_theme.get_untracked(reactive);
        let mut ui = UiContext::new(window, theme);
        let state = BodySyncState {
            config: &cd_cfg,
            spot_venues: &[VenueId::Binance, VenueId::Okx],
            effective_spot_venues: &[VenueId::Binance, VenueId::Okx],
            perp_venues: &[],
            effective_perp_venues: &[],
            active_sector: None,
            search_query: "",
            scene: &combined_scene,
            scene_version: 1,
            us_session: MarketSessionKind::Open,
            awaiting_market: false,
            selected_empty: false,
            has_loaded_snapshot: true,
            refresh_disabled: false,
            refresh_paused: false,
            countdown_text: Some(&initial_cd),
            hovered: None,
            stage_size: Some(LogicalSize::new(px(1200.0), px(700.0))),
            body_width: 1280.0,
            lang: &cd_lang,
        };
        sync_body(&mut ui, &mut cd_handles, &state);
    }
    for _ in 0..40 {
        let out = harness
            .headless
            .step_window(cd_win, 16.6)
            .expect("settle cd");
        let anim = harness
            .headless
            .window(cd_win)
            .expect("cd win")
            .has_active_animations();
        if out.idle && !anim {
            break;
        }
    }
    let _ = harness.headless.readback(cd_win).expect("cd readback");
    for _ in 0..3 {
        let _ = harness
            .headless
            .step_window(cd_win, 16.6)
            .expect("settle cd post readback");
    }

    let mut cd_seq = 0u64;
    suite.measure_us("mhm_countdown_tick_step_us", 3, 21, 600.0, || {
        cd_seq += 1;
        let secs = 10 + (49 - (cd_seq % 50));
        let label = format_countdown((secs * 1_000) as i64);
        {
            let (window, reactive) = harness
                .headless
                .window_and_reactive_mut(cd_win)
                .expect("cd window");
            let theme = cd_theme.get_untracked(reactive);
            assert!(update_countdown_text(
                window,
                &theme,
                &mut cd_handles,
                &label,
                &cd_lang,
            ));
        }
        let out = harness
            .headless
            .step_window(cd_win, 16.6)
            .expect("countdown tick frame");
        assert!(!out.did_layout && out.did_paint);
        black_box(out.did_paint);
    });

    let search_win = harness
        .headless
        .create_window(
            "mhm-search-bench",
            LogicalSize::new(px(1280.0), px(800.0)),
            ScaleFactor::ONE,
        )
        .expect("search win");
    let search_theme = {
        let reactive = harness.headless.reactive_mut();
        ThemeSignal::new(reactive, ThemeConfig::default())
    };
    let search_lang = {
        let reactive = harness.headless.reactive_mut();
        LanguageState::new(
            reactive,
            Translate::new(i18n_locales::catalog::embedded(), Locale::En),
        )
    };
    let search_scene = combine_spot_snapshots(
        &selected,
        &snaps,
        SpotBuildOptions {
            tile_limit: 50,
            area_scale: AreaScaleMode::Linear,
            exclude_stablecoins: true,
            exclude_majors: false,
        },
    )
    .expect("search scene");
    let search_cfg = MarketHeatmapConfig {
        active_tab: MarketHeatmapTab::Spot,
        tile_limit: TileLimit::Top50,
        spot: SpotTabConfig {
            venues: vec![VenueId::Binance],
            ..Default::default()
        },
        ..Default::default()
    };
    let search_actions = Rc::new(RefCell::new(Vec::new()));
    let search_disp = Dispatcher::new();
    let mut search_handles = {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(search_win)
            .expect("search window");
        let theme = search_theme.get_untracked(reactive);
        let mut ui = UiContext::new(window, theme);
        let root = CanvasRoot::mount(&mut ui, LayoutStyle::default().column().fill());
        mount_body(
            &mut ui,
            root,
            &search_cfg,
            &[VenueId::Binance],
            &[],
            &search_actions,
            &search_disp,
            &search_lang,
        )
    };
    let _ = harness
        .headless
        .step_window(search_win, 16.6)
        .expect("step search init");
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(search_win)
            .expect("search window");
        let theme = search_theme.get_untracked(reactive);
        let mut ui = UiContext::new(window, theme);
        let state = BodySyncState {
            config: &search_cfg,
            spot_venues: &[VenueId::Binance],
            effective_spot_venues: &[VenueId::Binance],
            perp_venues: &[],
            effective_perp_venues: &[],
            active_sector: None,
            search_query: "",
            scene: &search_scene,
            scene_version: 1,
            us_session: MarketSessionKind::Open,
            awaiting_market: false,
            selected_empty: false,
            has_loaded_snapshot: true,
            refresh_disabled: false,
            refresh_paused: false,
            countdown_text: None,
            hovered: None,
            stage_size: Some(LogicalSize::new(px(1200.0), px(700.0))),
            body_width: 1280.0,
            lang: &search_lang,
        };
        sync_body(&mut ui, &mut search_handles, &state);
    }
    for _ in 0..5 {
        let _ = harness
            .headless
            .step_window(search_win, 16.6)
            .expect("settle search");
    }

    let search_queries = ["a00", "a01", "a02", ""];
    let mut search_seq = 0usize;
    suite.measure_us("mhm_search_dim_step_us", 5, 25, 500.0, || {
        let q = search_queries[search_seq % search_queries.len()];
        search_seq += 1;
        {
            let (window, reactive) = harness
                .headless
                .window_and_reactive_mut(search_win)
                .expect("search window");
            let theme = search_theme.get_untracked(reactive);
            let mut ui = UiContext::new(window, theme);
            sync_search_visuals(&mut ui, &mut search_handles, &search_scene, q, None);
        }
        let out = harness
            .headless
            .step_window(search_win, 16.6)
            .expect("search dim frame");
        assert!(!out.did_layout && out.did_paint);
        black_box(out.did_paint);
    });

    suite.finish();
}
