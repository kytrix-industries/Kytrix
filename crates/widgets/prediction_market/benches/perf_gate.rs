use std::{
    hint::black_box,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, PushOutcome, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{CatalogSnapshot, InstrumentSelection, ListingKey},
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookLevel, OrderBookSnapshot, OrderBookUpdate, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame, TradeSide,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCandle, PredictionCategory, PredictionEventCard, PredictionEventDetail,
        PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionEventsSort,
        PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOptionSummary, PredictionOracleStatus,
        PredictionOrderBook, PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{HYPERLIQUID_CORE_PERP, KALSHI_PREDICT, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use tokio::sync::watch;
use ui::{
    controls::plot::scale::PlotRect,
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessBackend, node_effective_screen_rect},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    reactive::ReactiveRuntime,
    theme::Theme,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    pane::workspace::StageEnv,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, TabId, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::LanguageState,
    warm_cache::WorkspaceWarmCache,
};
use widget_prediction_market::{
    clock::{ManualPredictionClock, PredictionClock},
    config::{
        ChartScale, CurveStyle, DetailTab, OddsUnit, PredictionMarketTabConfig, PrimarySubpanelTab,
        ScannerFilterConfig, SubPanelDock, WidgetMode,
    },
    distribution::detect_implied_distribution,
    math::format_odds,
    quant::{compute_implied_apy, compute_overround, vig_normalize_into},
    scene::{
        BaseSceneOptions, PredictionSceneScratch, SeriesSceneInput, build_base_scene,
        build_depth_scene, build_distribution_scene,
    },
    store::{GroupedBookSnapshot, PredictionBookEngine, ScannerStore, SeriesBuffer, TradeTapeRing},
    viewport::{ChartViewport, DetailHostMode},
    widget::{PredictionMarketWidget, WIDGET_ID},
};

const BASE_NOW_MS: i64 = 1_750_000_000_000;

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("unix millis")
}

fn sample_probe_median<S>(
    warmup: usize,
    iters: usize,
    state: &mut S,
    mut setup: impl FnMut(&mut S),
    mut timed: impl FnMut(&mut S),
) -> f64 {
    let (w, n) = if cfg!(debug_assertions) {
        (warmup.min(1), 3)
    } else {
        (warmup, iters.max(1))
    };
    for _ in 0..w {
        setup(state);
        timed(state);
    }
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        setup(state);
        let t0 = Instant::now();
        timed(state);
        samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

struct BenchHub {
    inner: InMemoryMarketHub,
    series_producers: Mutex<Vec<StreamProducer<Vec<PredictionSeries>>>>,
    book_producers: Mutex<Vec<StreamProducer<Vec<PredictionOrderBookUpdate>>>>,
    trades_producers: Mutex<Vec<StreamProducer<Vec<PredictionTrade>>>>,
    series_gate: Mutex<Option<watch::Receiver<bool>>>,
    book_gate: Mutex<Option<watch::Receiver<bool>>>,
    series_waiting: Arc<AtomicUsize>,
    book_waiting: Arc<AtomicUsize>,
    series_done: Arc<AtomicUsize>,
    book_done: Arc<AtomicUsize>,
}

impl BenchHub {
    fn new() -> Arc<Self> {
        let inner = InMemoryMarketHub::new();
        inner.set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
        inner.set_venue_state(VenueId::Kalshi, VenueLoadState::Loaded);
        inner.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
        Arc::new(Self {
            inner,
            series_producers: Mutex::new(Vec::new()),
            book_producers: Mutex::new(Vec::new()),
            trades_producers: Mutex::new(Vec::new()),
            series_gate: Mutex::new(None),
            book_gate: Mutex::new(None),
            series_waiting: Arc::new(AtomicUsize::new(0)),
            book_waiting: Arc::new(AtomicUsize::new(0)),
            series_done: Arc::new(AtomicUsize::new(0)),
            book_done: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn arm_loading_gates(&self) -> (watch::Sender<bool>, watch::Sender<bool>) {
        let (s_tx, s_rx) = watch::channel(false);
        let (b_tx, b_rx) = watch::channel(false);
        self.series_waiting.store(0, Ordering::Release);
        self.book_waiting.store(0, Ordering::Release);
        self.series_done.store(0, Ordering::Release);
        self.book_done.store(0, Ordering::Release);
        *self.series_gate.lock().expect("series_gate") = Some(s_rx);
        *self.book_gate.lock().expect("book_gate") = Some(b_rx);
        (s_tx, b_tx)
    }

    fn release_loading_gates(
        &self,
        series_tx: &watch::Sender<bool>,
        book_tx: &watch::Sender<bool>,
    ) {
        *self.series_gate.lock().expect("series_gate") = None;
        *self.book_gate.lock().expect("book_gate") = None;
        let _ = series_tx.send(true);
        let _ = book_tx.send(true);
    }

    fn series_waiting_count(&self) -> usize {
        self.series_waiting.load(Ordering::Acquire)
    }

    fn book_waiting_count(&self) -> usize {
        self.book_waiting.load(Ordering::Acquire)
    }

    fn all_gated_done(&self) -> bool {
        let sw = self.series_waiting.load(Ordering::Acquire);
        let bw = self.book_waiting.load(Ordering::Acquire);
        let sd = self.series_done.load(Ordering::Acquire);
        let bd = self.book_done.load(Ordering::Acquire);
        sw >= 1 && bw >= 1 && sd >= sw && bd >= bw
    }

    fn set_scanner_page(&self, venue: VenueId, page: PredictionEventsPage) {
        self.inner
            .state
            .write()
            .prediction_pages
            .insert(venue, Ok(page));
    }

    fn set_event_detail(&self, detail: PredictionEventDetail) {
        let ev = detail.event.clone();
        self.inner
            .state
            .write()
            .prediction_details
            .insert(ev, Ok(detail));
    }

    fn set_series(&self, event: PredictionEventRef, series: Vec<PredictionSeries>) {
        self.inner
            .state
            .write()
            .prediction_series
            .insert(event, Ok(series));
    }

    fn set_book(&self, leg: PredictionLegRef, book: PredictionOrderBook) {
        self.inner
            .state
            .write()
            .prediction_books
            .insert(leg, Ok(book));
    }

    fn set_trades(&self, leg: PredictionLegRef, trades: Vec<PredictionTrade>) {
        self.inner
            .state
            .write()
            .prediction_trades
            .insert(leg, Ok(trades));
    }

    fn push_series(&self, batch: Vec<PredictionSeries>) -> usize {
        let mut guard = self.series_producers.lock().expect("series_producers");
        guard.retain(|p| !p.is_closed());
        let mut sent = 0usize;
        for prod in guard.iter() {
            if matches!(prod.try_push(batch.clone()), PushOutcome::Delivered) {
                sent += 1;
            }
        }
        sent
    }

    fn push_book(&self, updates: Vec<PredictionOrderBookUpdate>) -> usize {
        let mut guard = self.book_producers.lock().expect("book_producers");
        guard.retain(|p| !p.is_closed());
        let mut sent = 0usize;
        for prod in guard.iter() {
            if matches!(prod.try_push(updates.clone()), PushOutcome::Delivered) {
                sent += 1;
            }
        }
        sent
    }

    fn push_trades(&self, trades: Vec<PredictionTrade>) -> usize {
        let mut guard = self.trades_producers.lock().expect("trades_producers");
        guard.retain(|p| !p.is_closed());
        let mut sent = 0usize;
        for prod in guard.iter() {
            if matches!(prod.try_push(trades.clone()), PushOutcome::Delivered) {
                sent += 1;
            }
        }
        sent
    }

    fn active_series_streams(&self) -> usize {
        let mut guard = self.series_producers.lock().expect("series_producers");
        guard.retain(|p| !p.is_closed());
        guard.len()
    }

    fn active_book_streams(&self) -> usize {
        let mut guard = self.book_producers.lock().expect("book_producers");
        guard.retain(|p| !p.is_closed());
        guard.len()
    }

    fn active_trades_streams(&self) -> usize {
        let mut guard = self.trades_producers.lock().expect("trades_producers");
        guard.retain(|p| !p.is_closed());
        guard.len()
    }
}

impl VenueDirectory for BenchHub {
    fn venues(&self) -> Vec<VenueId> {
        self.inner.venues()
    }

    fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.inner.venue_state(venue)
    }

    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
        self.inner.subscribe_states()
    }

    fn needs_credentials(&self, venue: VenueId) -> bool {
        self.inner.needs_credentials(venue)
    }

    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>> {
        self.inner.load(venue)
    }

    fn cancel_load(&self, venue: VenueId) {
        self.inner.cancel_load(venue)
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        self.inner.disconnect(venue)
    }

    fn probe_idle_venues(&self) {
        self.inner.probe_idle_venues()
    }
}

impl CatalogReader for BenchHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.inner.snapshot()
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.inner.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.inner.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.inner.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.inner.order_book_depth(route)
    }
}

impl MarketDataSource for BenchHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.inner.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.inner.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.inner.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.inner.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.inner.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.inner.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.inner.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(route)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.inner.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.inner.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.inner.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        let gate = self.series_gate.lock().expect("series_gate").clone();
        let waiting = Arc::clone(&self.series_waiting);
        let done = Arc::clone(&self.series_done);
        let requested = legs.clone();
        let fut = self.inner.prediction_series(event, legs, range);
        Box::pin(async move {
            if let Some(mut rx) = gate {
                waiting.fetch_add(1, Ordering::AcqRel);
                let _ = rx.wait_for(|&open| open).await;
                let res = fut.await.map(|all| {
                    if requested.is_empty() {
                        all
                    } else {
                        all.into_iter()
                            .filter(|s| requested.contains(&s.leg))
                            .collect()
                    }
                });
                done.fetch_add(1, Ordering::AcqRel);
                return res;
            }
            fut.await
        })
    }

    fn subscribe_prediction_series(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        let (prod, stream) = data_stream_channel(128);
        {
            let mut guard = self.series_producers.lock().expect("series_producers");
            guard.retain(|p| !p.is_closed());
            guard.push(prod);
        }
        Box::pin(async move { Ok(stream) })
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        let gate = self.book_gate.lock().expect("book_gate").clone();
        let waiting = Arc::clone(&self.book_waiting);
        let done = Arc::clone(&self.book_done);
        let fut = self.inner.prediction_order_book(event, legs, leg);
        Box::pin(async move {
            if let Some(mut rx) = gate {
                waiting.fetch_add(1, Ordering::AcqRel);
                let _ = rx.wait_for(|&open| open).await;
                let res = fut.await;
                done.fetch_add(1, Ordering::AcqRel);
                return res;
            }
            fut.await
        })
    }

    fn subscribe_prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        let (prod, stream) = data_stream_channel(128);
        {
            let mut guard = self.book_producers.lock().expect("book_producers");
            guard.retain(|p| !p.is_closed());
            guard.push(prod);
        }
        Box::pin(async move { Ok(stream) })
    }

    fn prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        self.inner.prediction_trades(event, legs, leg, limit)
    }

    fn subscribe_prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        let (prod, stream) = data_stream_channel(128);
        {
            let mut guard = self.trades_producers.lock().expect("trades_producers");
            guard.retain(|p| !p.is_closed());
            guard.push(prod);
        }
        Box::pin(async move { Ok(stream) })
    }
}

fn pm_widget<'a>(h: &'a WidgetHarness, pane: &PaneId) -> &'a PredictionMarketWidget {
    h.manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(pane)
        .expect("PredictionMarketWidget")
}

fn wait_service_inbox(h: &WidgetHarness, pane: &PaneId) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while !pm_widget(h, pane).has_pending_service_events() {
        if Instant::now() >= deadline {
            break;
        }
        std::thread::yield_now();
    }
}

fn make_scanner_cards(count: usize, venue: VenueId, route: VenueRoute) -> Vec<PredictionEventCard> {
    let cats = [
        ("crypto", "Crypto"),
        ("macro", "Macro"),
        ("politics", "Politics"),
        ("sports", "Sports"),
    ];
    (0..count)
        .map(|i| {
            let (ck, cl) = cats[i % cats.len()];
            let p = 0.08 + ((i * 37) % 88) as f64 / 100.0;
            let bid = (p - 0.01).max(0.01);
            let ask = (p + 0.01 + ((i % 4) as f64) * 0.005).min(0.99);
            let spread = (ask - bid).max(0.005);
            let chg = ((i % 19) as f64 - 9.0) * 0.012;
            let ev = PredictionEventRef {
                route: route.clone(),
                event_id: format_smolstr!("{}-ev-{i:03}", venue.as_str()),
            };
            PredictionEventCard {
                event: ev,
                title: format_smolstr!("Bench Event #{i:03} {cl} Market Outcome"),
                category: PredictionCategory {
                    key: SmolStr::new_static(ck),
                    label: SmolStr::new_static(cl),
                },
                tags: vec![SmolStr::new_static(ck)],
                volume: Some(dec(150_000.0 + (i as f64) * 12_500.0)),
                volume_24h: Some(dec(18_000.0 + ((i * 73) % 100) as f64 * 4_200.0)),
                liquidity: Some(dec(24_000.0 + ((i * 29) % 100) as f64 * 2_800.0)),
                open_interest: Some(dec(42_000.0 + ((i * 41) % 100) as f64 * 3_500.0)),
                end_time: Some(ts(BASE_NOW_MS + ((i % 45) as i64 + 1) * 86_400_000)),
                best_bid: Some(dec(bid)),
                best_ask: Some(dec(ask)),
                spread: Some(dec(spread)),
                change_24h: Some(dec(chg)),
                oracle_status: PredictionOracleStatus::Active,
                options: vec![
                    PredictionOptionSummary {
                        label: SmolStr::new_static("Option A"),
                        probability: Some(dec(p)),
                        change_24h: Some(dec(chg)),
                    },
                    PredictionOptionSummary {
                        label: SmolStr::new_static("Option B"),
                        probability: Some(dec((1.0 - p).max(0.01))),
                        change_24h: Some(dec(-chg)),
                    },
                ],
            }
        })
        .collect()
}

fn make_monitor_event(event_id: &str, count: usize) -> PredictionEventDetail {
    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let ev_ref = PredictionEventRef {
        route,
        event_id: SmolStr::new(event_id),
    };
    let mut markets = Vec::with_capacity(count);
    for i in 0..count {
        let m_ref = PredictionMarketRef {
            event: ev_ref.clone(),
            market_id: format_smolstr!("m-{i}"),
        };
        let yes_leg = PredictionLegRef {
            market: m_ref.clone(),
            leg_id: format_smolstr!("y-{i}"),
        };
        let no_leg = PredictionLegRef {
            market: m_ref.clone(),
            leg_id: format_smolstr!("n-{i}"),
        };
        let p = (0.38 - (i as f64) * 0.045).clamp(0.06, 0.90);
        markets.push(PredictionMarket {
            market: m_ref,
            label: format_smolstr!("Candidate {i}"),
            group_key: SmolStr::new_static("main"),
            group_label: SmolStr::new_static("Main"),
            status: PredictionMarketStatus::Open,
            resolved_outcome: None,
            headline: i == 0,
            volume: Some(dec(180_000.0 - (i as f64) * 12_000.0)),
            volume_24h: Some(dec(36_000.0 - (i as f64) * 2_500.0)),
            liquidity: Some(dec(64_000.0 - (i as f64) * 4_000.0)),
            open_interest: Some(dec(120_000.0 - (i as f64) * 8_000.0)),
            tick_size: Some(Decimal::new(1, 2)),
            best_bid: Some(dec((p - 0.01).max(0.01))),
            best_ask: Some(dec((p + 0.01).min(0.99))),
            change_24h: Some(dec(0.025 - (i as f64) * 0.006)),
            close_time: Some(ts(BASE_NOW_MS + 14 * 86_400_000)),
            end_time: Some(ts(BASE_NOW_MS + 15 * 86_400_000)),
            oracle_status: PredictionOracleStatus::Active,
            description: Some(SmolStr::new_static("Benchmark market settlement rules.")),
            condition_id: Some(format_smolstr!("0xcond-{event_id}-{i}")),
            legs: vec![
                PredictionLeg {
                    leg: yes_leg.clone(),
                    label: SmolStr::new_static("Yes"),
                    probability: Some(dec(p)),
                },
                PredictionLeg {
                    leg: no_leg,
                    label: SmolStr::new_static("No"),
                    probability: Some(dec((1.0 - p).max(0.01))),
                },
            ],
            default_leg: Some(yes_leg),
        });
    }
    PredictionEventDetail {
        event: ev_ref,
        title: format_smolstr!("Benchmark Monitor Event {event_id}"),
        description: Some(SmolStr::new_static("Benchmark event rules body.")),
        resolution_source: Some(SmolStr::new_static("Official Feed")),
        mutually_exclusive: Some(true),
        tags: vec![SmolStr::new_static("macro")],
        volume: Some(dec(960_000.0)),
        volume_24h: Some(dec(240_000.0)),
        liquidity: Some(dec(310_000.0)),
        open_interest: Some(dec(620_000.0)),
        close_time: Some(ts(BASE_NOW_MS + 14 * 86_400_000)),
        end_time: Some(ts(BASE_NOW_MS + 15 * 86_400_000)),
        oracle_status: PredictionOracleStatus::Active,
        external_url: Some(format_smolstr!("https://polymarket.com/event/{event_id}")),
        markets,
    }
}

fn make_threshold_markets(count: usize) -> Vec<PredictionMarket> {
    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let ev = PredictionEventRef {
        route,
        event_id: SmolStr::new_static("ev-dist-32"),
    };
    (0..count)
        .map(|i| {
            let strike = 60_000 + (i as i64) * 2_500;
            let p = (0.96 - (i as f64) * (0.92 / (count.max(2) - 1) as f64)).clamp(0.02, 0.98);
            let m_ref = PredictionMarketRef {
                event: ev.clone(),
                market_id: format_smolstr!("strike-{i}"),
            };
            let yes = PredictionLegRef {
                market: m_ref.clone(),
                leg_id: format_smolstr!("sy-{i}"),
            };
            PredictionMarket {
                market: m_ref,
                label: format_smolstr!("BTC above ${strike}"),
                group_key: SmolStr::new_static("strikes"),
                group_label: SmolStr::new_static("Strikes"),
                status: PredictionMarketStatus::Open,
                resolved_outcome: None,
                headline: i == 0,
                volume: Some(dec(50_000.0)),
                volume_24h: Some(dec(12_000.0)),
                liquidity: Some(dec(20_000.0)),
                open_interest: Some(dec(40_000.0)),
                tick_size: Some(Decimal::new(1, 2)),
                best_bid: Some(dec((p - 0.01).max(0.01))),
                best_ask: Some(dec((p + 0.01).min(0.99))),
                change_24h: Some(dec(-0.015)),
                close_time: Some(ts(BASE_NOW_MS + 10 * 86_400_000)),
                end_time: Some(ts(BASE_NOW_MS + 10 * 86_400_000)),
                oracle_status: PredictionOracleStatus::Active,
                description: None,
                condition_id: None,
                legs: vec![PredictionLeg {
                    leg: yes.clone(),
                    label: SmolStr::new_static("Yes"),
                    probability: Some(dec(p)),
                }],
                default_leg: Some(yes),
            }
        })
        .collect()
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
                let wave = ((i as f64) * 0.06 + (k as f64) * 0.7).sin() * 0.08;
                let p = (0.20 + (k as f64) * 0.10 + wave).clamp(0.02, 0.98);
                points.push(PredictionPricePoint {
                    timestamp: ts(start_ms + (i as i64) * step_ms),
                    probability: dec(p),
                });
            }
            PredictionSeries {
                leg: leg.clone(),
                points,
                candles: Vec::new(),
            }
        })
        .collect()
}

fn make_ohlcv_series(leg: PredictionLegRef, n: usize, start_ms: i64) -> PredictionSeries {
    let mut points = Vec::with_capacity(n);
    let mut candles = Vec::with_capacity(n);
    let mut prev = 0.45f64;
    for i in 0..n {
        let t = ts(start_ms + (i as i64) * 60_000);
        let delta = ((i as f64) * 0.13).sin() * 0.018;
        let close = (prev + delta).clamp(0.04, 0.96);
        let high = (prev.max(close) + 0.008).min(0.99);
        let low = (prev.min(close) - 0.008).max(0.01);
        points.push(PredictionPricePoint {
            timestamp: t,
            probability: dec(close),
        });
        candles.push(PredictionCandle {
            timestamp: t,
            open: dec(prev),
            high: dec(high),
            low: dec(low),
            close: dec(close),
            volume: dec(1_200.0 + ((i * 53) % 900) as f64),
            open_interest: Some(dec(45_000.0 + (i as f64) * 10.0)),
        });
        prev = close;
    }
    PredictionSeries {
        leg,
        points,
        candles,
    }
}

fn make_book(
    leg: PredictionLegRef,
    levels_per_side: usize,
    step: f64,
    tick: Decimal,
) -> PredictionOrderBook {
    let mut bids = Vec::with_capacity(levels_per_side);
    let mut asks = Vec::with_capacity(levels_per_side);
    for i in 0..levels_per_side {
        let off = (i as f64 + 1.0) * step;
        let bp = (0.50 - off).max(0.001);
        let ap = (0.50 + off).min(0.999);
        let qty = Decimal::new(400 + (i as i64) * 18, 0);
        bids.push(OrderBookLevel {
            price: dec(bp),
            quantity: qty,
        });
        asks.push(OrderBookLevel {
            price: dec(ap),
            quantity: qty,
        });
    }
    PredictionOrderBook {
        leg,
        tick_size: tick,
        bids,
        asks,
        last_trade_price: Some(dec(0.50)),
        timestamp: ts(BASE_NOW_MS),
    }
}

fn make_trades(leg: PredictionLegRef, count: usize, start_ms: i64) -> Vec<PredictionTrade> {
    (0..count)
        .map(|i| {
            let whale = i % 16 == 0;
            let size = if whale {
                Decimal::new(24_000, 0)
            } else {
                Decimal::new(180 + (i as i64) * 5, 0)
            };
            let price = dec(0.49 + ((i % 7) as f64) * 0.004);
            let notional = (price * size).round_dp(2);
            PredictionTrade {
                trade_id: format_smolstr!("init-tr-{i}"),
                leg: leg.clone(),
                price,
                size,
                notional,
                side: if i % 2 == 0 {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                timestamp: ts(start_ms + (i as i64) * 1_000),
            }
        })
        .collect()
}

fn event_selection(ev: &PredictionEventRef) -> InstrumentSelection {
    InstrumentSelection::new(ListingKey::new(ev.route.clone(), ev.event_id.clone()))
}

fn build_harness(
    doc: WorkspacesDocument,
    hub: Arc<BenchHub>,
    clock: Arc<ManualPredictionClock>,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register prediction market widget");
    let hub_c = Arc::clone(&hub);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1200.0), px(700.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.venue_states.sync_from_directory(hub_c.as_ref());
            services.insert::<dyn PredictionClock>(clock as Arc<dyn PredictionClock>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_c) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_c) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(hub_c as Arc<dyn VenueDirectory>);
        },
    )
}

fn single_pane_doc(cfg: InstrumentTabsConfig<PredictionMarketTabConfig>) -> WorkspacesDocument {
    let ws_id = WorkspaceId::generate();
    let pane = PaneSpec::widget(
        WIDGET_ID.as_str(),
        Some(VersionedWidgetConfig::encode(&cfg).expect("encode cfg")),
    );
    WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Bench"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    }
}

fn seed_bench_hub(hub: &BenchHub) -> (PredictionEventDetail, PredictionEventDetail) {
    let pm_cards = make_scanner_cards(
        64,
        VenueId::Polymarket,
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
    );
    let kalshi_cards = make_scanner_cards(
        32,
        VenueId::Kalshi,
        VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT),
    );
    let hl_cards = make_scanner_cards(
        32,
        VenueId::Hyperliquid,
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
    );
    let cats = vec![
        PredictionCategory {
            key: SmolStr::new_static("crypto"),
            label: SmolStr::new_static("Crypto"),
        },
        PredictionCategory {
            key: SmolStr::new_static("macro"),
            label: SmolStr::new_static("Macro"),
        },
        PredictionCategory {
            key: SmolStr::new_static("politics"),
            label: SmolStr::new_static("Politics"),
        },
        PredictionCategory {
            key: SmolStr::new_static("sports"),
            label: SmolStr::new_static("Sports"),
        },
    ];
    hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: pm_cards,
            categories: cats.clone(),
            next_cursor: None,
        },
    );
    hub.set_scanner_page(
        VenueId::Kalshi,
        PredictionEventsPage {
            events: kalshi_cards,
            categories: cats.clone(),
            next_cursor: None,
        },
    );
    hub.set_scanner_page(
        VenueId::Hyperliquid,
        PredictionEventsPage {
            events: hl_cards,
            categories: cats,
            next_cursor: None,
        },
    );

    let detail_a = make_monitor_event("ev-bench-a", 6);
    let detail_b = make_monitor_event("ev-bench-b", 6);
    for detail in [&detail_a, &detail_b] {
        hub.set_event_detail(detail.clone());
        let all_legs: Vec<PredictionLegRef> = detail
            .markets
            .iter()
            .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
            .collect();
        let series = make_series(&all_legs, 2_048, BASE_NOW_MS - 2_048 * 60_000, 60_000);
        hub.set_series(detail.event.clone(), series);
        for leg in &all_legs {
            hub.set_book(
                leg.clone(),
                make_book(leg.clone(), 64, 0.005, Decimal::new(1, 2)),
            );
            hub.set_trades(
                leg.clone(),
                make_trades(leg.clone(), 128, BASE_NOW_MS - 128_000),
            );
        }
    }
    (detail_a, detail_b)
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let hub = BenchHub::new();
    let (detail_a, detail_b) = seed_bench_hub(&hub);
    let clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));

    let legs_a: Vec<PredictionLegRef> = detail_a
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    let pinned_a: Vec<SmolStr> = detail_a
        .markets
        .iter()
        .map(|m| m.market.market_id.clone())
        .collect();
    let pinned_b: Vec<SmolStr> = detail_b
        .markets
        .iter()
        .map(|m| m.market.market_id.clone())
        .collect();

    let monitor_tabs_cfg = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(event_selection(&detail_a.event)),
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(detail_a.event.clone()),
                    pinned_market_ids: pinned_a.clone(),
                    show_future_dimming: true,
                    primary_tab: PrimarySubpanelTab::Outcomes,
                    ..PredictionMarketTabConfig::default()
                },
            },
            InstrumentTabEntry {
                id: TabId::generate(),
                selection: Some(event_selection(&detail_b.event)),
                pinned: true,
                config: PredictionMarketTabConfig {
                    mode: WidgetMode::Monitor,
                    event: Some(detail_b.event.clone()),
                    pinned_market_ids: pinned_b,
                    primary_tab: PrimarySubpanelTab::Outcomes,
                    ..PredictionMarketTabConfig::default()
                },
            },
        ],
        0,
    );

    let mut harness = build_harness(
        single_pane_doc(monitor_tabs_cfg),
        Arc::clone(&hub),
        Arc::clone(&clock),
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        let w = pm_widget(h, &h.primary_pane);
        w.event_detail().is_some()
            && !w.series().visible_legs().is_empty()
            && w.chart_surface().is_some()
            && hub.active_series_streams() >= 1
    });
    harness.pump_until_idle(30);
    let _ = harness.readback();
    let _ = harness.pump_frame(16.6);
    let backend_name = harness.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);

    let theme = Theme::dark();
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        i18n::translate::Translate::new(
            i18n_locales::catalog::embedded(),
            i18n::locale::Locale::En,
        ),
    );
    let plot = PlotRect::new(8.0, 24.0, 760.0, 380.0);
    let mut scratch = PredictionSceneScratch::default();

    let mut scanner_store = ScannerStore::default();
    scanner_store.replace_venue_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: make_scanner_cards(
                128,
                VenueId::Polymarket,
                VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
            ),
            categories: Vec::new(),
            next_cursor: None,
        },
        BASE_NOW_MS,
    );
    scanner_store.replace_venue_page(
        VenueId::Kalshi,
        PredictionEventsPage {
            events: make_scanner_cards(
                64,
                VenueId::Kalshi,
                VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT),
            ),
            categories: Vec::new(),
            next_cursor: None,
        },
        BASE_NOW_MS,
    );
    scanner_store.replace_venue_page(
        VenueId::Hyperliquid,
        PredictionEventsPage {
            events: make_scanner_cards(
                64,
                VenueId::Hyperliquid,
                VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            ),
            categories: Vec::new(),
            next_cursor: None,
        },
        BASE_NOW_MS,
    );
    let mut sort_idx = 0usize;
    let all_sorts = PredictionEventsSort::ALL;
    suite.measure_batched_us("pm_scanner_filter_sort_256_us", 10, 41, 150.0, || {
        let sort = all_sorts[sort_idx % all_sorts.len()];
        sort_idx = sort_idx.wrapping_add(1);
        let filter = ScannerFilterConfig {
            venue_filter: if sort_idx.is_multiple_of(3) {
                Some(VenueId::Polymarket)
            } else {
                None
            },
            category: if sort_idx.is_multiple_of(5) {
                Some(SmolStr::new_static("macro"))
            } else {
                None
            },
            search: if sort_idx.is_multiple_of(7) {
                SmolStr::new_static("market")
            } else {
                SmolStr::new_static("")
            },
            sort,
            ..ScannerFilterConfig::default()
        };
        scanner_store.apply_filter_and_sort(&filter, BASE_NOW_MS);
        black_box(scanner_store.visible_len());
    });

    let series_6x4k = make_series(&legs_a[..6], 4_096, BASE_NOW_MS - 4_096 * 60_000, 60_000);
    let bufs_6x4k: Vec<SeriesBuffer> = series_6x4k
        .iter()
        .map(|s| {
            let mut b = SeriesBuffer::default();
            b.replace_from_series(s);
            b
        })
        .collect();
    let mut vp_6x4k = ChartViewport::default();
    let (lo_4k, hi_4k) = bufs_6x4k[0].bounds_ms().expect("bounds");
    vp_6x4k.set_data_bounds(lo_4k, hi_4k);
    let opts_logit = BaseSceneOptions {
        scale: ChartScale::Logit,
        unit: OddsUnit::Percent,
        show_midline_50: true,
        show_bid_ask_guides: true,
        bid_ask: Some((0.48, 0.52)),
        utc_offset: UtcOffset::UTC,
        ..BaseSceneOptions::default()
    };
    suite.measure_batched_us(
        "pm_series_decimate_and_scene_6x4096_us",
        8,
        31,
        350.0,
        || {
            let inputs: Vec<SeriesSceneInput<'_>> = legs_a[..6]
                .iter()
                .enumerate()
                .map(|(i, leg)| SeriesSceneInput {
                    leg,
                    label: format_smolstr!("S{i}"),
                    color_slot: i as u8,
                    buffer: &bufs_6x4k[i],
                    prob_scale: 1.0,
                })
                .collect();
            let scene = build_base_scene(
                &inputs,
                &vp_6x4k,
                plot,
                &opts_logit,
                &theme,
                &lang,
                &mut scratch,
            );
            black_box((scene.content.layers.len(), scene.end_pills.len()));
        },
    );

    let ohlcv_series = make_ohlcv_series(legs_a[0].clone(), 1_024, BASE_NOW_MS - 1_024 * 60_000);
    let mut ohlcv_buf = SeriesBuffer::default();
    ohlcv_buf.replace_from_series(&ohlcv_series);
    let mut vp_ohlcv = ChartViewport::default();
    let (lo_c, hi_c) = ohlcv_buf.bounds_ms().expect("ohlcv bounds");
    vp_ohlcv.set_data_bounds(lo_c, hi_c);
    let opts_ohlcv = BaseSceneOptions {
        scale: ChartScale::Auto,
        unit: OddsUnit::Cents,
        show_candles: true,
        show_volume: true,
        show_area: false,
        show_midline_50: true,
        utc_offset: UtcOffset::UTC,
        ..BaseSceneOptions::default()
    };
    suite.measure_batched_us("pm_ohlcv_candles_scene_1024_us", 8, 31, 250.0, || {
        let input = [SeriesSceneInput {
            leg: &legs_a[0],
            label: SmolStr::new_static("Yes"),
            color_slot: 0,
            buffer: &ohlcv_buf,
            prob_scale: 1.0,
        }];
        let scene = build_base_scene(
            &input,
            &vp_ohlcv,
            plot,
            &opts_ohlcv,
            &theme,
            &lang,
            &mut scratch,
        );
        black_box((scene.content.layers.len(), scene.y_ticks.len()));
    });

    let threshold_markets = make_threshold_markets(32);
    suite.measure_batched_us(
        "pm_implied_distribution_pdf_cdf_32_us",
        10,
        41,
        120.0,
        || {
            let dist = detect_implied_distribution(&threshold_markets, false);
            let scene = build_distribution_scene(dist.as_ref(), plot, &theme, &mut scratch);
            black_box((
                dist.as_ref().map(|d| d.expected_value),
                scene.content.layers.len(),
            ));
        },
    );

    let mut book_engine = PredictionBookEngine::new();
    let snap_512 = make_book(legs_a[0].clone(), 256, 0.001, Decimal::new(1, 3));
    book_engine.apply_snapshot(&snap_512);
    let mut grouped_snap = GroupedBookSnapshot::default();
    let mut delta_seq = 0i64;
    suite.measure_batched_us(
        "pm_book_reconcile_group_and_slippage_512_us",
        10,
        41,
        200.0,
        || {
            delta_seq += 1;
            let upd = PredictionOrderBookUpdate::Levels {
                bids: vec![OrderBookLevel {
                    price: dec(0.499),
                    quantity: Decimal::new(800 + (delta_seq % 40) * 15, 0),
                }],
                asks: vec![OrderBookLevel {
                    price: dec(0.501),
                    quantity: Decimal::new(820 + (delta_seq % 40) * 12, 0),
                }],
                timestamp: ts(BASE_NOW_MS + delta_seq),
            };
            let _ = book_engine.apply_update(&upd);
            book_engine.group_into(1, 64, Some(0.50), &mut grouped_snap);
            black_box((
                grouped_snap.asks.len(),
                grouped_snap.bids.len(),
                grouped_snap.slippage.chips[2].buy_vwap,
            ));
        },
    );

    book_engine.group_into(1, 64, Some(0.50), &mut grouped_snap);
    suite.measure_batched_us("pm_depth_scene_build_128_us", 10, 41, 100.0, || {
        let scene = build_depth_scene(&grouped_snap, plot, OddsUnit::Percent, &theme, &mut scratch);
        black_box((scene.content.layers.len(), scene.bid_2pp_x, scene.ask_2pp_x));
    });

    let probs_64: Vec<f64> = (0..64)
        .map(|i| 0.008 + ((i * 17) % 32) as f64 * 0.0012)
        .collect();
    let mut vig_out = Vec::with_capacity(64);
    suite.measure_batched_us("pm_quant_overround_vig_apy_64_us", 16, 51, 80.0, || {
        let ov = compute_overround(Some(true), &probs_64, false).expect("overround");
        vig_normalize_into(&probs_64, ov.sum_prob, &mut vig_out);
        let mut apy_acc = 0.0f64;
        for &p in &vig_out {
            if let Some(a) = compute_implied_apy(p, BASE_NOW_MS, BASE_NOW_MS + 30 * 86_400_000) {
                apy_acc += a.simple_annualized;
            }
        }
        let f0 = format_odds(vig_out[0], OddsUnit::Percent);
        let f1 = format_odds(vig_out[1], OddsUnit::Cents);
        let f2 = format_odds(vig_out[2], OddsUnit::Decimal);
        let f3 = format_odds(vig_out[3], OddsUnit::American);
        black_box((
            ov.vig_pp,
            apy_acc,
            f0.len() + f1.len() + f2.len() + f3.len(),
        ));
    });

    let mut trade_store = TradeTapeRing::new();
    let mut burst_seq = 0i64;
    let mut scratch_burst = make_trades(legs_a[0].clone(), 64, BASE_NOW_MS);
    suite.measure_batched_us("pm_trade_ring_ingest_and_flow_64_us", 16, 51, 60.0, || {
        burst_seq += 1;
        for (i, t) in scratch_burst.iter_mut().enumerate() {
            t.trade_id = format_smolstr!("cpu-{burst_seq}-{i}");
            t.timestamp = ts(BASE_NOW_MS + burst_seq * 100 + i as i64);
        }
        let _ = trade_store.ingest_batch(&scratch_burst, 5_000.0, true);
        trade_store.set_min_notional(100.0);
        black_box((
            trade_store.filtered_indices().len(),
            trade_store.buy_flow_ratio(),
        ));
    });

    let mut scanner_mount_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            None,
            PredictionMarketTabConfig::default(),
        )),
        Arc::clone(&hub),
        Arc::clone(&clock),
    );
    scanner_mount_h.pump_frames(2, 16.6);
    let pm_widget_id = PredictionMarketWidget::DESCRIPTOR.id;
    suite.measure_us("pm_scanner_first_mount_frame_us", 2, 11, 4_500.0, || {
        {
            let (window, reactive) = scanner_mount_h
                .headless
                .window_and_reactive_mut(scanner_mount_h.win)
                .expect("window");
            let pane_id = scanner_mount_h.primary_pane.clone();
            assert!(scanner_mount_h.manager.set_pane_widget(
                &pane_id,
                &pm_widget_id,
                window,
                reactive,
                &scanner_mount_h.registry,
                &scanner_mount_h.host,
            ));
        }
        let out = scanner_mount_h.pump_frame(16.6);
        assert!(out.did_paint);
    });

    let mut scanner_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            None,
            PredictionMarketTabConfig::default(),
        )),
        Arc::clone(&hub),
        Arc::clone(&clock),
    );
    scanner_h.pump_until(Duration::from_secs(5), |h| {
        pm_widget(h, &h.primary_pane).scanner().visible_len() >= 100
    });
    scanner_h.pump_until_idle(30);
    let scan_row_r = scanner_h.rect_of(
        pm_widget(&scanner_h, &scanner_h.primary_pane)
            .scanner_view()
            .and_then(|s| s.first_visible_row())
            .expect("scanner row"),
    );
    let scan_pos = LogicalPoint::new(
        px(scan_row_r.origin.x.0 + scan_row_r.size.width.0 * 0.5),
        px(scan_row_r.origin.y.0 + 40.0),
    );
    let mut scan_scroll_i = 0usize;
    suite.measure_us("pm_scanner_scroll_filter_frame_us", 3, 15, 1_500.0, || {
        scan_scroll_i += 1;
        let dy = if scan_scroll_i.is_multiple_of(2) {
            -180.0
        } else {
            180.0
        };
        scanner_h.headless.inject_input(
            scanner_h.win,
            InputKind::Scroll {
                position: scan_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = scanner_h.pump_frame(16.6);
        assert!(out.did_paint);
    });

    let monitor_mount_cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&detail_a.event)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(detail_a.event.clone()),
            pinned_market_ids: pinned_a,
            primary_tab: PrimarySubpanelTab::Outcomes,
            ..PredictionMarketTabConfig::default()
        },
    );
    let monitor_content = PaneContentSpec::Widget {
        widget_id: SmolStr::new(WIDGET_ID.as_str()),
        config: Some(VersionedWidgetConfig::encode(&monitor_mount_cfg).expect("encode")),
    };
    let mut monitor_mount_h = build_harness(
        single_pane_doc(monitor_mount_cfg),
        Arc::clone(&hub),
        Arc::clone(&clock),
    );
    monitor_mount_h.pump_frames(2, 16.6);
    let monitor_mount_pane = monitor_mount_h.primary_pane.clone();
    suite.measure_probe_us("pm_first_mount_frame_us", 4_500.0, || {
        sample_probe_median(
            2,
            11,
            &mut monitor_mount_h,
            |h| {
                let mut empty_cache = WorkspaceWarmCache::default();
                {
                    let (window, reactive) =
                        h.headless.window_and_reactive_mut(h.win).expect("window");
                    let mut env = StageEnv::new(window, reactive, &h.registry, &h.host);
                    assert!(h.manager.stage_mut().set_pane_content(
                        &monitor_mount_pane,
                        PaneContentSpec::Empty,
                        &mut env,
                        &mut empty_cache,
                    ));
                }
                h.pump_frame(16.6);
            },
            |h| {
                let mut empty_cache = WorkspaceWarmCache::default();
                {
                    let (window, reactive) =
                        h.headless.window_and_reactive_mut(h.win).expect("window");
                    let mut env = StageEnv::new(window, reactive, &h.registry, &h.host);
                    assert!(h.manager.stage_mut().set_pane_content(
                        &monitor_mount_pane,
                        monitor_content.clone(),
                        &mut env,
                        &mut empty_cache,
                    ));
                }
                let out = h.pump_frame(16.6);
                assert!(out.did_paint);
            },
        )
    });

    let plot_r = harness.rect_of(
        pm_widget(&harness, &harness.primary_pane)
            .chart_surface()
            .expect("chart")
            .plot_host(),
    );
    let hover_x_fixed = plot_r.origin.x.0 + plot_r.size.width.0 * 0.50;
    let hover_y_base = plot_r.origin.y.0 + plot_r.size.height.0 * 0.45;
    harness.hover(hover_x_fixed, hover_y_base);
    harness.pump_until_idle(20);
    let mut y_step = 0usize;
    suite.measure_us(
        "pm_hover_crosshair_y_motion_only_frame_us",
        4,
        21,
        400.0,
        || {
            y_step += 1;
            let dy = ((y_step % 7) as f32 - 3.0) * 14.0;
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(hover_x_fixed), px(hover_y_base + dy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(!out.did_layout && out.motion_only_update);
        },
    );

    let mut x_step = 0usize;
    suite.measure_us(
        "pm_hover_crosshair_x_scrub_frame_us",
        4,
        21,
        1_200.0,
        || {
            x_step += 1;
            let frac = 0.15 + ((x_step % 17) as f32) * 0.04;
            let x = plot_r.origin.x.0 + plot_r.size.width.0 * frac;
            let y = plot_r.origin.y.0 + plot_r.size.height.0 * 0.42;
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(!out.did_layout && (out.did_paint || out.motion_only_update));
        },
    );

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(20);

    let mut live_tick_seq = 0i64;
    let pane_id = harness.primary_pane.clone();
    suite.measure_probe_us("pm_live_series_tick_frame_us", 1_200.0, || {
        sample_probe_median(
            3,
            15,
            &mut harness,
            |h| {
                live_tick_seq += 1;
                let batch = make_series(
                    &legs_a[..4],
                    1,
                    BASE_NOW_MS + live_tick_seq * 60_000,
                    60_000,
                );
                assert!(hub.push_series(batch) >= 1);
                wait_service_inbox(h, &pane_id);
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    !out.did_layout && out.did_paint,
                    "pm_trade_tape_burst_64_frame_us unexpected frame outcome: {out:?}"
                );
            },
        )
    });

    let zoom_pos = LogicalPoint::new(
        px(plot_r.origin.x.0 + plot_r.size.width.0 * 0.5),
        px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.5),
    );
    let mut zoom_i = 0usize;
    suite.measure_us("pm_zoom_pan_frame_us", 3, 15, 2_000.0, || {
        zoom_i += 1;
        let dy = if zoom_i.is_multiple_of(2) {
            120.0
        } else {
            -120.0
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: zoom_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(out.did_paint);
    });
    harness.double_click(zoom_pos.x.0, zoom_pos.y.0);
    harness.pump_until_idle(20);

    let ruler_p0 = LogicalPoint::new(
        px(plot_r.origin.x.0 + plot_r.size.width.0 * 0.25),
        px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.50),
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: ruler_p0,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    harness.pump_frame(16.6);
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(plot_r.origin.x.0 + plot_r.size.width.0 * 0.45),
                px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.40),
            ),
            modifiers: Modifiers::SHIFT,
        },
    );
    harness.pump_frame(16.6);
    let mut ruler_i = 0usize;
    suite.measure_us("pm_ruler_drag_frame_us", 3, 15, 1_200.0, || {
        ruler_i += 1;
        let frac = 0.40 + ((ruler_i % 10) as f32) * 0.04;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(plot_r.origin.x.0 + plot_r.size.width.0 * frac),
                    px(plot_r.origin.y.0 + plot_r.size.height.0 * 0.40),
                ),
                modifiers: Modifiers::SHIFT,
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout && (out.did_paint || out.motion_only_update));
    });
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: ruler_p0,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    harness.key_tap(ui::event::KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(20);

    let (_, row0_open) = pm_widget(&harness, &harness.primary_pane)
        .subpanel()
        .and_then(|s| s.outcomes())
        .and_then(|o| o.first_bar_and_row())
        .expect("outcomes row 0");
    let r0_open = harness.visual_rect_of(row0_open);
    harness.click(
        r0_open.origin.x.0 + r0_open.size.width.0 * 0.5,
        r0_open.origin.y.0 + r0_open.size.height.0 * 0.5,
    );
    harness.pump_until_idle(25);

    harness.click_text("Order Book");
    harness.pump_until(Duration::from_secs(3), |h| {
        !pm_widget(h, &h.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && hub.active_book_streams() >= 1
    });
    harness.pump_until_idle(25);

    let mut book_live_seq = 0i64;
    suite.measure_probe_us("pm_book_live_delta_frame_us", 1_500.0, || {
        sample_probe_median(
            3,
            15,
            &mut harness,
            |h| {
                book_live_seq += 1;
                let upd = vec![PredictionOrderBookUpdate::Levels {
                    bids: vec![OrderBookLevel {
                        price: dec(0.495),
                        quantity: Decimal::new(500 + (book_live_seq % 40) * 10, 0),
                    }],
                    asks: vec![OrderBookLevel {
                        price: dec(0.505),
                        quantity: Decimal::new(520 + (book_live_seq % 40) * 10, 0),
                    }],
                    timestamp: ts(BASE_NOW_MS + 10_000 + book_live_seq),
                }];
                assert!(hub.push_book(upd) >= 1);
                wait_service_inbox(h, &pane_id);
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(!out.did_layout && (out.did_paint || out.motion_only_update));
            },
        )
    });

    harness.click_text("Trades");
    harness.pump_until(Duration::from_secs(3), |h| {
        !pm_widget(h, &h.primary_pane).trades().is_empty() && hub.active_trades_streams() >= 1
    });
    harness.pump_until_idle(25);

    let mut trade_live_seq = 0i64;
    suite.measure_probe_us("pm_trade_tape_burst_64_frame_us", 1_500.0, || {
        sample_probe_median(
            3,
            15,
            &mut harness,
            |h| {
                trade_live_seq += 1;
                let burst: Vec<PredictionTrade> = (0..64)
                    .map(|i| {
                        let whale = i == 63;
                        let size = if whale {
                            Decimal::new(24_000 + (trade_live_seq % 5) * 1_000, 0)
                        } else {
                            Decimal::new(150, 0)
                        };
                        let price = if whale {
                            dec(0.50 + ((trade_live_seq % 3) as f64) * 0.01)
                        } else {
                            dec(0.51)
                        };
                        let notional = (price * size).round_dp(2);
                        PredictionTrade {
                            trade_id: format_smolstr!("live-b-{trade_live_seq}-{i}"),
                            leg: legs_a[0].clone(),
                            price,
                            size,
                            notional,
                            side: if i % 2 == 0 {
                                TradeSide::Buy
                            } else {
                                TradeSide::Sell
                            },
                            timestamp: ts(BASE_NOW_MS + 20_000 + trade_live_seq * 100 + i),
                        }
                    })
                    .collect();
                assert!(hub.push_trades(burst) >= 1);
                wait_service_inbox(h, &pane_id);
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    !out.did_layout && out.did_paint,
                    "pm_trade_tape_burst_64_frame_us unexpected frame outcome: {out:?}"
                );
            },
        )
    });

    harness.click_a11y(accesskit::Role::Tab, "ev-bench-b");
    harness.pump_until(Duration::from_secs(3), |h| {
        pm_widget(h, &h.primary_pane)
            .event_detail()
            .is_some_and(|d| d.event == detail_b.event)
    });
    harness.pump_until_idle(25);
    harness.click_a11y(accesskit::Role::Tab, "ev-bench-a");
    harness.pump_until_idle(25);

    let tab_a_pos = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Tab)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("ev-bench-a"))
        })
        .map(|n| (n.x + n.width * 0.5, n.y + n.height * 0.5))
        .expect("tab a pos");
    let tab_b_pos = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Tab)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("ev-bench-b"))
        })
        .map(|n| (n.x + n.width * 0.5, n.y + n.height * 0.5))
        .expect("tab b pos");

    let mut tab_i = 0usize;
    suite.measure_us("pm_tab_switch_warm_frame_us", 3, 15, 1_800.0, || {
        tab_i += 1;
        let (tx, ty) = if tab_i.is_multiple_of(2) {
            tab_a_pos
        } else {
            tab_b_pos
        };
        harness.headless.click(harness.win, tx, ty);
        let out = harness.pump_frame(16.6);
        assert!(out.did_paint);
    });
    drop(harness);

    let dual_hub = BenchHub::new();
    let (dual_detail_a, _) = seed_bench_hub(&dual_hub);
    let dual_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let dual_legs: Vec<PredictionLegRef> = dual_detail_a
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    let dual_no_leg = dual_detail_a.markets[0].legs[1].leg.clone();
    let dual_pinned: Vec<SmolStr> = dual_detail_a
        .markets
        .iter()
        .take(4)
        .map(|m| m.market.market_id.clone())
        .collect();
    let mut dual_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&dual_detail_a.event)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(dual_detail_a.event.clone()),
                pinned_market_ids: dual_pinned,
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.55,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-0")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&dual_hub),
        Arc::clone(&dual_clock),
    );
    dual_h.pump_until(Duration::from_secs(5), |h| {
        let w = pm_widget(h, &h.primary_pane);
        w.viewport().has_data
            && w.detail_viewport().has_data
            && w.detail_chart_surface().is_some()
            && dual_hub.active_series_streams() >= 1
    });
    dual_h.pump_until_idle(30);
    let dual_pane = dual_h.primary_pane.clone();

    let mut dual_tick_seq = 0i64;
    suite.measure_probe_us("pm_dual_chart_live_tick_frame_us", 1_500.0, || {
        sample_probe_median(
            3,
            15,
            &mut dual_h,
            |h| {
                dual_tick_seq += 1;
                let t = BASE_NOW_MS + dual_tick_seq * 60_000;
                let mut batch: Vec<PredictionSeries> = dual_legs[..4]
                    .iter()
                    .enumerate()
                    .map(|(k, l)| PredictionSeries {
                        leg: l.clone(),
                        points: vec![PredictionPricePoint {
                            timestamp: ts(t),
                            probability: dec(
                                0.381 - (k as f64) * 0.045 + ((dual_tick_seq % 7) as f64) * 0.001
                            ),
                        }],
                        candles: Vec::new(),
                    })
                    .collect();
                batch.push(PredictionSeries {
                    leg: dual_no_leg.clone(),
                    points: vec![PredictionPricePoint {
                        timestamp: ts(t),
                        probability: dec(0.619 - ((dual_tick_seq % 7) as f64) * 0.001),
                    }],
                    candles: Vec::new(),
                });
                assert!(dual_hub.push_series(batch) >= 1);
                wait_service_inbox(h, &dual_pane);
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    !out.did_layout && out.did_paint,
                    "pm_dual_chart_live_tick_frame_us unexpected outcome: {out:?}"
                );
            },
        )
    });

    let det_plot_r = dual_h.rect_of(
        pm_widget(&dual_h, &dual_pane)
            .detail_chart_surface()
            .expect("detail chart")
            .plot_host(),
    );
    let det_hover_x = det_plot_r.origin.x.0 + det_plot_r.size.width.0 * 0.50;
    let det_hover_y = det_plot_r.origin.y.0 + det_plot_r.size.height.0 * 0.45;
    dual_h.hover(det_hover_x, det_hover_y);
    dual_h.pump_until_idle(20);
    let mut det_y_step = 0usize;
    suite.measure_us(
        "pm_dual_chart_detail_hover_y_motion_only_frame_us",
        4,
        21,
        450.0,
        || {
            det_y_step += 1;
            let dy = ((det_y_step % 7) as f32 - 3.0) * 10.0;
            dual_h.headless.inject_input(
                dual_h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(det_hover_x), px(det_hover_y + dy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = dual_h.pump_frame(16.6);
            assert!(
                !out.did_layout && !out.did_paint && out.motion_only_update,
                "pm_dual_chart_detail_hover_y_motion_only_frame_us unexpected: {out:?}"
            );
        },
    );

    let main_base_before_scrub = pm_widget(&dual_h, &dual_pane).base_chart_builds();
    let mut det_x_step = 0usize;
    suite.measure_us(
        "pm_dual_chart_detail_hover_x_scrub_frame_us",
        4,
        21,
        1_200.0,
        || {
            det_x_step += 1;
            let frac = 0.15 + ((det_x_step % 17) as f32) * 0.04;
            let x = det_plot_r.origin.x.0 + det_plot_r.size.width.0 * frac;
            let y = det_plot_r.origin.y.0 + det_plot_r.size.height.0 * 0.42;
            dual_h.headless.inject_input(
                dual_h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = dual_h.pump_frame(16.6);
            assert!(!out.did_layout && (out.did_paint || out.motion_only_update));
        },
    );
    assert_eq!(
        pm_widget(&dual_h, &dual_pane).base_chart_builds() - main_base_before_scrub,
        0
    );
    drop(dual_h);

    let dock_hub = BenchHub::new();
    let (dock_detail, _) = seed_bench_hub(&dock_hub);
    let dock_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut dock_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&dock_detail.event)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(dock_detail.event.clone()),
                subpanel_dock: SubPanelDock::Right,
                split_ratio: 0.45,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-0")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&dock_hub),
        Arc::clone(&dock_clock),
    );
    dock_h.pump_until(Duration::from_secs(5), |h| {
        let w = pm_widget(h, &h.primary_pane);
        w.viewport().has_data
            && w.detail_viewport().has_data
            && w.detail_host_mode() == DetailHostMode::DockRight
    });
    dock_h.pump_until_idle(30);
    let dock_pane = dock_h.primary_pane.clone();
    let dock_mounts0 = pm_widget(&dock_h, &dock_pane).detail_panel_mounts();
    let dock_sizes = [
        LogicalSize::new(px(1000.0), px(700.0)),
        LogicalSize::new(px(1000.0), px(460.0)),
        LogicalSize::new(px(1200.0), px(700.0)),
    ];
    let mut dock_step = 0usize;
    suite.measure_probe_us("pm_subpanel_detail_dock_transition_frame_us", 2_200.0, || {
        sample_probe_median(
            3,
            15,
            &mut dock_h,
            |h| {
                let sz = dock_sizes[dock_step % dock_sizes.len()];
                dock_step += 1;
                h.headless.resize_window(h.win, sz, ScaleFactor::ONE);
                let _ = h.pump_frame(16.6);
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    out.did_paint,
                    "pm_subpanel_detail_dock_transition_frame_us expected did_paint, got {out:?}"
                );
            },
        )
    });
    assert_eq!(
        pm_widget(&dock_h, &dock_pane).detail_panel_mounts() - dock_mounts0,
        0
    );
    drop(dock_h);

    let sum_hub = BenchHub::new();
    let mut sum_detail = make_monitor_event("ev-bench-summary", 3);
    let sum_end_ms = BASE_NOW_MS + 15 * 86_400_000 + 23 * 3_600_000;
    sum_detail.end_time = Some(ts(sum_end_ms));
    for m in &mut sum_detail.markets {
        m.end_time = Some(ts(sum_end_ms));
    }
    sum_detail.markets[0].best_bid = None;
    sum_detail.markets[0].best_ask = None;
    let sum_ev = sum_detail.event.clone();
    let sum_lead_leg = sum_detail.markets[0].default_leg.clone().expect("lead leg");
    let sum_all_legs: Vec<PredictionLegRef> = sum_detail
        .markets
        .iter()
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    sum_hub.set_event_detail(sum_detail);
    sum_hub.set_series(
        sum_ev.clone(),
        make_series(&sum_all_legs, 64, BASE_NOW_MS - 64 * 60_000, 60_000),
    );
    let sum_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut sum_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&sum_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(sum_ev),
                subpanel_open: false,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&sum_hub),
        Arc::clone(&sum_clock),
    );
    sum_h.headless.resize_window(
        sum_h.win,
        LogicalSize::new(px(1400.0), px(720.0)),
        ScaleFactor::ONE,
    );
    sum_h.pump_until(Duration::from_secs(5), |h| {
        pm_widget(h, &h.primary_pane).viewport().has_data && sum_hub.active_series_streams() >= 1
    });
    sum_hub.push_series(vec![PredictionSeries {
        leg: sum_lead_leg.clone(),
        points: vec![PredictionPricePoint {
            timestamp: ts(BASE_NOW_MS + 60_000),
            probability: dec(0.451),
        }],
        candles: Vec::new(),
    }]);
    sum_h.pump_until_idle(30);
    let sum_pane = sum_h.primary_pane.clone();

    let mut sum_seq = 0i64;
    suite.measure_probe_us("pm_summary_strip_kpi_tick_frame_us", 600.0, || {
        sample_probe_median(
            3,
            21,
            &mut sum_h,
            |h| {
                sum_seq += 1;
                sum_clock.set(BASE_NOW_MS + (sum_seq % 10) * 3_600_000);
                let p = 0.451 + ((sum_seq % 9) as f64) * 0.001;
                assert!(
                    sum_hub.push_series(vec![PredictionSeries {
                        leg: sum_lead_leg.clone(),
                        points: vec![PredictionPricePoint {
                            timestamp: ts(BASE_NOW_MS + (sum_seq + 1) * 60_000),
                            probability: dec(p),
                        }],
                        candles: Vec::new(),
                    }]) >= 1
                );
                wait_service_inbox(h, &sum_pane);
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    !out.did_layout && out.did_paint,
                    "pm_summary_strip_kpi_tick_frame_us unexpected outcome: {out:?}"
                );
            },
        )
    });
    drop(sum_h);

    let stag_hub = BenchHub::new();
    let stag_detail = make_monitor_event("ev-bench-staggered", 6);
    let stag_ev = stag_detail.event.clone();
    let stag_legs: Vec<PredictionLegRef> = stag_detail
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    let stag_pinned: Vec<SmolStr> = stag_detail
        .markets
        .iter()
        .map(|m| m.market.market_id.clone())
        .collect();
    stag_hub.set_event_detail(stag_detail);
    let stag_day_ms: i64 = 86_400_000;
    let stag_start = BASE_NOW_MS - 15 * stag_day_ms;
    let stag_series: Vec<PredictionSeries> = stag_legs
        .iter()
        .enumerate()
        .map(|(k, leg)| {
            let first_day = if k < 2 { 0 } else { 10 };
            let pts: Vec<PredictionPricePoint> = (first_day..=15)
                .map(|d| {
                    let wave = ((d as f64) * 0.4 + (k as f64) * 0.65).sin() * 0.08;
                    let p = (0.18 + (k as f64) * 0.11 + wave).clamp(0.05, 0.94);
                    PredictionPricePoint {
                        timestamp: ts(stag_start + d * stag_day_ms),
                        probability: dec(p),
                    }
                })
                .collect();
            PredictionSeries {
                leg: leg.clone(),
                points: pts,
                candles: Vec::new(),
            }
        })
        .collect();
    stag_hub.set_series(stag_ev.clone(), stag_series);
    let stag_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut stag_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&stag_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(stag_ev),
                pinned_market_ids: stag_pinned,
                chart_scale: ChartScale::Logit,
                curve_style: CurveStyle::Linear,
                subpanel_open: false,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&stag_hub),
        Arc::clone(&stag_clock),
    );
    stag_h.pump_until(Duration::from_secs(5), |h| {
        pm_widget(h, &h.primary_pane).viewport().has_data
    });
    stag_h.pump_until_idle(25);
    let stag_pane = stag_h.primary_pane.clone();
    let stag_plot_r = stag_h.rect_of(
        pm_widget(&stag_h, &stag_pane)
            .chart_surface()
            .expect("stag chart")
            .plot_host(),
    );
    let stag_y = stag_plot_r.origin.y.0 + stag_plot_r.size.height.0 * 0.45;
    stag_h.hover(
        stag_plot_r.origin.x.0 + stag_plot_r.size.width.0 * 0.20,
        stag_y,
    );
    stag_h.pump_until_idle(20);
    let stag_base0 = pm_widget(&stag_h, &stag_pane).base_chart_builds();
    let mut stag_step = 0usize;
    let mut stag_prev_late = false;
    suite.measure_us("pm_staggered_hover_interp_frame_us", 4, 21, 1_400.0, || {
        stag_step += 1;
        let idx = stag_step % 20;
        let frac = 0.14 + (idx as f32) * 0.04;
        let is_late = frac >= 0.65;
        let crossed = is_late != stag_prev_late;
        stag_prev_late = is_late;
        let x = stag_plot_r.origin.x.0 + stag_plot_r.size.width.0 * frac;
        stag_h.headless.inject_input(
            stag_h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(stag_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = stag_h.pump_frame(16.6);
        assert!(
            out.did_paint || out.motion_only_update,
            "pm_staggered_hover_interp_frame_us expected paint or motion: {out:?}"
        );
        if !crossed {
            assert!(
                !out.did_layout,
                "pm_staggered_hover_interp_frame_us non-crossing step must not layout: {out:?}"
            );
        }
    });
    assert_eq!(
        pm_widget(&stag_h, &stag_pane).base_chart_builds() - stag_base0,
        0
    );
    drop(stag_h);

    let drag_hub = BenchHub::new();
    let drag_detail = make_monitor_event("ev-bench-drag", 48);
    let drag_ev = drag_detail.event.clone();
    let drag_all_legs: Vec<PredictionLegRef> = drag_detail
        .markets
        .iter()
        .take(6)
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    drag_hub.set_event_detail(drag_detail);
    drag_hub.set_series(
        drag_ev.clone(),
        make_series(&drag_all_legs, 256, BASE_NOW_MS - 256 * 60_000, 60_000),
    );
    let drag_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut drag_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&drag_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(drag_ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.38,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-0")),
                detail_tab: DetailTab::YesNoChart,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&drag_hub),
        Arc::clone(&drag_clock),
    );
    drag_h.headless.resize_window(
        drag_h.win,
        LogicalSize::new(px(1400.0), px(900.0)),
        ScaleFactor::ONE,
    );
    drag_h.pump_until(Duration::from_secs(5), |h| {
        let w = pm_widget(h, &h.primary_pane);
        w.viewport().has_data
            && w.detail_viewport().has_data
            && w.detail_host_mode() == DetailHostMode::DockRight
    });
    drag_h.pump_until_idle(30);
    let drag_pane = drag_h.primary_pane.clone();
    let (drag_spl, drag_bodies, drag_dock_btn) = {
        let sub = pm_widget(&drag_h, &drag_pane).subpanel().expect("subpanel");
        let det = sub.inline_detail().expect("inline detail");
        (
            sub.detail_splitter(),
            sub.bodies_host(),
            det.dock_toggle_button_node().expect("det dock btn"),
        )
    };
    let drag_mounts0 = pm_widget(&drag_h, &drag_pane).detail_panel_mounts();
    let drag_body_r = drag_h.rect_of(drag_bodies);
    let drag_right_edge = drag_body_r.origin.x.0 + drag_body_r.size.width.0;
    let drag_spl_r =
        node_effective_screen_rect(drag_h.window(), drag_spl).expect("detail splitter hit rect");
    let drag_cy = drag_spl_r.origin.y.0 + drag_spl_r.size.height.0 * 0.5;
    drag_h.headless.inject_input(
        drag_h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(drag_spl_r.origin.x.0 + drag_spl_r.size.width.0 * 0.5),
                px(drag_cy),
            ),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    drag_h.pump_frame(16.6);
    let mut drag_step = 0usize;
    suite.measure_us("pm_detail_splitter_drag_frame_us", 4, 21, 2_200.0, || {
        drag_step += 1;
        let offset = if drag_step.is_multiple_of(2) {
            120.0
        } else {
            -120.0
        };
        let target_w = 480.0 + offset;
        let x = drag_right_edge - target_w - 0.5;
        drag_h.headless.inject_input(
            drag_h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(drag_cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = drag_h.pump_frame(16.6);
        assert!(
            out.did_paint,
            "pm_detail_splitter_drag_frame_us expected did_paint, got {out:?}"
        );
    });
    drag_h.headless.inject_input(
        drag_h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(drag_right_edge - 480.0 - 0.5), px(drag_cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    drag_h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&drag_h, &drag_pane).detail_panel_mounts() - drag_mounts0,
        0
    );

    let flip_mounts0 = pm_widget(&drag_h, &drag_pane).detail_panel_mounts();
    suite.measure_us("pm_detail_dock_flip_frame_us", 3, 15, 2_200.0, || {
        let prev_mode = pm_widget(&drag_h, &drag_pane).detail_host_mode();
        let expected_mode = match prev_mode {
            DetailHostMode::DockRight => DetailHostMode::DockBottom,
            _ => DetailHostMode::DockRight,
        };
        let r = drag_h.rect_of(drag_dock_btn);
        drag_h.headless.click(
            drag_h.win,
            r.origin.x.0 + r.size.width.0 * 0.5,
            r.origin.y.0 + r.size.height.0 * 0.5,
        );
        let out = drag_h.pump_frame(16.6);
        assert!(
            out.did_paint,
            "pm_detail_dock_flip_frame_us expected did_paint, got {out:?}"
        );
        assert_eq!(
            pm_widget(&drag_h, &drag_pane).detail_host_mode(),
            expected_mode
        );
    });
    assert_eq!(
        pm_widget(&drag_h, &drag_pane).detail_panel_mounts() - flip_mounts0,
        0
    );
    drop(drag_h);

    let mut scan4k_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            None,
            PredictionMarketTabConfig::default(),
        )),
        Arc::clone(&hub),
        Arc::clone(&clock),
    );
    scan4k_h.headless.resize_window(
        scan4k_h.win,
        LogicalSize::new(px(2560.0), px(1440.0)),
        ScaleFactor::ONE,
    );
    scan4k_h.pump_until(Duration::from_secs(5), |h| {
        pm_widget(h, &h.primary_pane).scanner().visible_len() >= 100
    });
    scan4k_h.pump_until_idle(30);
    let scan4k_pane = scan4k_h.primary_pane.clone();
    let scan4k_nodes = scan4k_h.dom_nodes().len();
    let scan4k_slot_r = scan4k_h.rect_of(
        pm_widget(&scan4k_h, &scan4k_pane)
            .scanner_view()
            .expect("4k scanner")
            .list_slot(),
    );
    let scan4k_pos = LogicalPoint::new(
        px(scan4k_slot_r.origin.x.0 + scan4k_slot_r.size.width.0 * 0.5),
        px(scan4k_slot_r.origin.y.0 + scan4k_slot_r.size.height.0 * 0.5),
    );
    let mut scan4k_i = 0usize;
    suite.measure_us("pm_tall_4k_scanner_scroll_frame_us", 4, 21, 2_400.0, || {
        scan4k_i += 1;
        let dy = if scan4k_i.is_multiple_of(2) {
            -180.0
        } else {
            180.0
        };
        scan4k_h.headless.inject_input(
            scan4k_h.win,
            InputKind::Scroll {
                position: scan4k_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = scan4k_h.pump_frame(16.6);
        assert!(out.did_paint);
        assert_eq!(scan4k_h.dom_nodes().len(), scan4k_nodes);
    });
    drop(scan4k_h);

    let out4k_hub = BenchHub::new();
    let out4k_detail = make_monitor_event("ev-bench-out4k", 96);
    let out4k_ev = out4k_detail.event.clone();
    let out4k_legs: Vec<PredictionLegRef> = out4k_detail
        .markets
        .iter()
        .take(4)
        .filter_map(|m| m.default_leg.clone())
        .collect();
    out4k_hub.set_event_detail(out4k_detail);
    out4k_hub.set_series(
        out4k_ev.clone(),
        make_series(&out4k_legs, 256, BASE_NOW_MS - 256 * 60_000, 60_000),
    );
    let out4k_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut out4k_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&out4k_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(out4k_ev),
                subpanel_dock: SubPanelDock::Right,
                split_ratio: 0.40,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_dismissed_by_user: true,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&out4k_hub),
        Arc::clone(&out4k_clock),
    );
    out4k_h.headless.resize_window(
        out4k_h.win,
        LogicalSize::new(px(2560.0), px(1440.0)),
        ScaleFactor::ONE,
    );
    out4k_h.pump_until(Duration::from_secs(5), |h| {
        pm_widget(h, &h.primary_pane).viewport().has_data
    });
    out4k_h.pump_until_idle(30);
    let out4k_pane = out4k_h.primary_pane.clone();
    let out4k_nodes = out4k_h.dom_nodes().len();
    let out4k_slot_r = out4k_h.rect_of(
        pm_widget(&out4k_h, &out4k_pane)
            .subpanel()
            .and_then(|s| s.outcomes())
            .expect("4k outcomes")
            .list_slot(),
    );
    let out4k_pos = LogicalPoint::new(
        px(out4k_slot_r.origin.x.0 + out4k_slot_r.size.width.0 * 0.5),
        px(out4k_slot_r.origin.y.0 + out4k_slot_r.size.height.0 * 0.5),
    );
    let mut out4k_i = 0usize;
    suite.measure_us(
        "pm_tall_4k_outcomes_scroll_frame_us",
        4,
        21,
        2_200.0,
        || {
            out4k_i += 1;
            let dy = if out4k_i.is_multiple_of(2) {
                -180.0
            } else {
                180.0
            };
            out4k_h.headless.inject_input(
                out4k_h.win,
                InputKind::Scroll {
                    position: out4k_pos,
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = out4k_h.pump_frame(16.6);
            assert!(out.did_paint);
            assert_eq!(out4k_h.dom_nodes().len(), out4k_nodes);
        },
    );
    drop(out4k_h);

    let er_hub = BenchHub::new();
    let (er_detail, _) = seed_bench_hub(&er_hub);
    let er_ev = er_detail.event.clone();
    let er_leg = er_detail.markets[0].default_leg.clone().expect("er leg");
    let er_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut er_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&er_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(er_ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.42,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-0")),
                detail_tab: DetailTab::Book,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&er_hub),
        Arc::clone(&er_clock),
    );
    er_h.headless.resize_window(
        er_h.win,
        LogicalSize::new(px(1400.0), px(900.0)),
        ScaleFactor::ONE,
    );
    er_h.pump_until(Duration::from_secs(5), |h| {
        !pm_widget(h, &h.primary_pane)
            .book_snapshot()
            .bids
            .is_empty()
            && er_hub.active_book_streams() >= 1
    });
    er_h.pump_until_idle(30);
    let er_pane = er_h.primary_pane.clone();
    let er_mounts0 = pm_widget(&er_h, &er_pane).detail_panel_mounts();
    let full_book = make_book(er_leg, 64, 0.005, Decimal::new(1, 2));
    let mut er_seq = 0i64;
    suite.measure_probe_us("pm_empty_ready_transition_frame_us", 2_200.0, || {
        sample_probe_median(
            3,
            15,
            &mut er_h,
            |h| {
                er_seq += 1;
                let upd = if er_seq % 2 == 1 {
                    PredictionOrderBookUpdate::Replace {
                        bids: Vec::new(),
                        asks: Vec::new(),
                        timestamp: ts(BASE_NOW_MS + 50_000 + er_seq * 100),
                    }
                } else {
                    PredictionOrderBookUpdate::Replace {
                        bids: full_book.bids.clone(),
                        asks: full_book.asks.clone(),
                        timestamp: ts(BASE_NOW_MS + 50_000 + er_seq * 100),
                    }
                };
                assert!(er_hub.push_book(vec![upd]) >= 1);
                wait_service_inbox(h, &er_pane);
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    out.did_paint,
                    "pm_empty_ready_transition_frame_us expected did_paint, got {out:?}"
                );
            },
        )
    });
    assert_eq!(
        pm_widget(&er_h, &er_pane).detail_panel_mounts() - er_mounts0,
        0
    );
    drop(er_h);

    let bdrag_hub = BenchHub::new();
    let bdrag_detail = make_monitor_event("ev-bench-book-drag", 48);
    let bdrag_ev = bdrag_detail.event.clone();
    let bdrag_all_legs: Vec<PredictionLegRef> = bdrag_detail
        .markets
        .iter()
        .take(6)
        .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
        .collect();
    let bdrag_book_leg = bdrag_detail.markets[0]
        .default_leg
        .clone()
        .expect("bdrag book leg");
    bdrag_hub.set_event_detail(bdrag_detail);
    bdrag_hub.set_series(
        bdrag_ev.clone(),
        make_series(&bdrag_all_legs, 256, BASE_NOW_MS - 256 * 60_000, 60_000),
    );
    bdrag_hub.set_book(
        bdrag_book_leg.clone(),
        make_book(bdrag_book_leg, 64, 0.005, Decimal::new(1, 2)),
    );
    let bdrag_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut bdrag_h = build_harness(
        single_pane_doc(InstrumentTabsConfig::single_with_config(
            Some(event_selection(&bdrag_ev)),
            PredictionMarketTabConfig {
                mode: WidgetMode::Monitor,
                event: Some(bdrag_ev),
                subpanel_dock: SubPanelDock::Bottom,
                split_ratio: 0.38,
                primary_tab: PrimarySubpanelTab::Outcomes,
                detail_market_id: Some(SmolStr::new_static("m-0")),
                detail_tab: DetailTab::Book,
                ..PredictionMarketTabConfig::default()
            },
        )),
        Arc::clone(&bdrag_hub),
        Arc::clone(&bdrag_clock),
    );
    bdrag_h.headless.resize_window(
        bdrag_h.win,
        LogicalSize::new(px(1400.0), px(900.0)),
        ScaleFactor::ONE,
    );
    bdrag_h.pump_until(Duration::from_secs(5), |h| {
        let w = pm_widget(h, &h.primary_pane);
        w.viewport().has_data
            && w.detail_host_mode() == DetailHostMode::DockRight
            && !w.book_snapshot().bids.is_empty()
            && !w.book_snapshot().asks.is_empty()
    });
    bdrag_h.pump_until_idle(30);
    let bdrag_pane = bdrag_h.primary_pane.clone();
    let (bdrag_spl, bdrag_bodies, bdrag_inline_slot) = {
        let sub = pm_widget(&bdrag_h, &bdrag_pane)
            .subpanel()
            .expect("subpanel");
        (
            sub.detail_splitter(),
            sub.bodies_host(),
            sub.detail_inline_slot(),
        )
    };
    let bdrag_mounts0 = pm_widget(&bdrag_h, &bdrag_pane).detail_panel_mounts();
    let bdrag_main_base0 = pm_widget(&bdrag_h, &bdrag_pane).base_chart_builds();
    let bdrag_det_base0 = pm_widget(&bdrag_h, &bdrag_pane).detail_base_chart_builds();
    let bdrag_nodes0 = bdrag_h.dom_nodes().len();
    let bdrag_body_r = bdrag_h.rect_of(bdrag_bodies);
    let bdrag_right_edge = bdrag_body_r.origin.x.0 + bdrag_body_r.size.width.0;
    let bdrag_spl_r =
        node_effective_screen_rect(bdrag_h.window(), bdrag_spl).expect("book drag splitter rect");
    assert!(bdrag_spl_r.size.width.0 >= 5.5);
    let bdrag_cy = bdrag_spl_r.origin.y.0 + bdrag_spl_r.size.height.0 * 0.5;
    bdrag_h.headless.inject_input(
        bdrag_h.win,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(bdrag_spl_r.origin.x.0 + bdrag_spl_r.size.width.0 * 0.5),
                px(bdrag_cy),
            ),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    bdrag_h.pump_until_idle(20);
    let mut bdrag_step = 0usize;
    suite.measure_us(
        "pm_detail_splitter_drag_book_sync_frame_us",
        4,
        21,
        2_200.0,
        || {
            bdrag_step += 1;
            let offset = if bdrag_step.is_multiple_of(2) {
                120.0
            } else {
                -120.0
            };
            let target_w = 480.0 + offset;
            let x = bdrag_right_edge - target_w - 0.5;
            bdrag_h.headless.inject_input(
                bdrag_h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(bdrag_cy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = bdrag_h.pump_frame(16.6);
            assert!(
                out.did_paint,
                "pm_detail_splitter_drag_book_sync_frame_us expected did_paint, got {out:?}"
            );
        },
    );
    let verify_target_w = 540.0f32;
    bdrag_h.headless.inject_input(
        bdrag_h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(bdrag_right_edge - verify_target_w - 0.5), px(bdrag_cy)),
            modifiers: Modifiers::empty(),
        },
    );
    let verify_out = bdrag_h.pump_frame(16.6);
    assert!(verify_out.did_paint);
    let slot_r = bdrag_h.rect_of(bdrag_inline_slot);
    assert!(
        (slot_r.size.width.0 - verify_target_w).abs() <= 1.5,
        "book drag slot width {} != expected {}",
        slot_r.size.width.0,
        verify_target_w
    );
    {
        let bv = pm_widget(&bdrag_h, &bdrag_pane)
            .subpanel()
            .and_then(|s| s.book())
            .expect("book view");
        assert!(
            !bv.rect_changed(bdrag_h.window()),
            "book view must converge on the same drag frame"
        );
        let ask_slot_r = bdrag_h.rect_of(bv.asks_slot());
        let bid_slot_r = bdrag_h.rect_of(bv.bids_slot());
        let (ask_bar, ask_row) = bv.side_bar_and_row(true, 0).expect("ask top row");
        let (bid_bar, _) = bv.side_bar_and_row(false, 0).expect("bid top row");
        let ask_bar_r = node_effective_screen_rect(bdrag_h.window(), ask_bar).expect("ask bar");
        let ask_row_r = node_effective_screen_rect(bdrag_h.window(), ask_row).expect("ask row");
        let bid_bar_r = node_effective_screen_rect(bdrag_h.window(), bid_bar).expect("bid bar");
        assert!(
            ((ask_bar_r.origin.x.0 + ask_bar_r.size.width.0)
                - (ask_slot_r.origin.x.0 + ask_slot_r.size.width.0))
                .abs()
                <= 1.0
        );
        assert!(
            ((bid_bar_r.origin.x.0 + bid_bar_r.size.width.0)
                - (bid_slot_r.origin.x.0 + bid_slot_r.size.width.0))
                .abs()
                <= 1.0
        );
        assert!(
            ((ask_row_r.origin.y.0 + ask_row_r.size.height.0)
                - (ask_slot_r.origin.y.0 + ask_slot_r.size.height.0))
                .abs()
                <= 1.5
        );
    }
    assert!(
        !bdrag_h.window().has_active_animations(),
        "book drag snap_bar must leave zero active spring animations"
    );
    let next_idle = bdrag_h.pump_frame(16.6);
    assert!(
        !next_idle.did_layout && !next_idle.did_paint && !next_idle.motion_only_update,
        "book drag must settle in 0 frames with zero spring tail, got {next_idle:?}"
    );
    bdrag_h.headless.inject_input(
        bdrag_h.win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(bdrag_right_edge - verify_target_w - 0.5), px(bdrag_cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    bdrag_h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&bdrag_h, &bdrag_pane).detail_panel_mounts() - bdrag_mounts0,
        0
    );
    assert_eq!(
        pm_widget(&bdrag_h, &bdrag_pane).base_chart_builds() - bdrag_main_base0,
        0
    );
    assert_eq!(
        pm_widget(&bdrag_h, &bdrag_pane).detail_base_chart_builds() - bdrag_det_base0,
        0
    );
    assert_eq!(bdrag_h.dom_nodes().len(), bdrag_nodes0);
    drop(bdrag_h);

    let bl_hub = BenchHub::new();
    let bl_detail_0 = make_monitor_event("ev-bench-bl-0", 6);
    let bl_detail_1 = make_monitor_event("ev-bench-bl-1", 6);
    let bl_cards = vec![
        PredictionEventCard {
            event: bl_detail_0.event.clone(),
            title: SmolStr::new_static("Loader Bench Event Alpha"),
            category: PredictionCategory {
                key: SmolStr::new_static("macro"),
                label: SmolStr::new_static("Macro"),
            },
            tags: vec![SmolStr::new_static("macro")],
            volume: Some(dec(500_000.0)),
            volume_24h: Some(dec(120_000.0)),
            liquidity: Some(dec(80_000.0)),
            open_interest: Some(dec(140_000.0)),
            end_time: Some(ts(BASE_NOW_MS + 15 * 86_400_000)),
            best_bid: Some(dec(0.49)),
            best_ask: Some(dec(0.51)),
            spread: Some(dec(0.02)),
            change_24h: Some(dec(0.03)),
            oracle_status: PredictionOracleStatus::Active,
            options: vec![PredictionOptionSummary {
                label: SmolStr::new_static("Candidate 0"),
                probability: Some(dec(0.38)),
                change_24h: Some(dec(0.02)),
            }],
        },
        PredictionEventCard {
            event: bl_detail_1.event.clone(),
            title: SmolStr::new_static("Loader Bench Event Beta"),
            category: PredictionCategory {
                key: SmolStr::new_static("macro"),
                label: SmolStr::new_static("Macro"),
            },
            tags: vec![SmolStr::new_static("macro")],
            volume: Some(dec(480_000.0)),
            volume_24h: Some(dec(110_000.0)),
            liquidity: Some(dec(75_000.0)),
            open_interest: Some(dec(130_000.0)),
            end_time: Some(ts(BASE_NOW_MS + 15 * 86_400_000)),
            best_bid: Some(dec(0.48)),
            best_ask: Some(dec(0.52)),
            spread: Some(dec(0.04)),
            change_24h: Some(dec(-0.02)),
            oracle_status: PredictionOracleStatus::Active,
            options: vec![PredictionOptionSummary {
                label: SmolStr::new_static("Candidate 0"),
                probability: Some(dec(0.38)),
                change_24h: Some(dec(-0.02)),
            }],
        },
    ];
    bl_hub.set_scanner_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: bl_cards,
            categories: vec![PredictionCategory {
                key: SmolStr::new_static("macro"),
                label: SmolStr::new_static("Macro"),
            }],
            next_cursor: None,
        },
    );
    bl_hub.set_scanner_page(
        VenueId::Kalshi,
        PredictionEventsPage {
            events: Vec::new(),
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    bl_hub.set_scanner_page(
        VenueId::Hyperliquid,
        PredictionEventsPage {
            events: Vec::new(),
            categories: Vec::new(),
            next_cursor: None,
        },
    );
    for detail in [&bl_detail_0, &bl_detail_1] {
        bl_hub.set_event_detail(detail.clone());
        let all_legs: Vec<PredictionLegRef> = detail
            .markets
            .iter()
            .flat_map(|m| m.legs.iter().map(|l| l.leg.clone()))
            .collect();
        bl_hub.set_series(
            detail.event.clone(),
            make_series(&all_legs, 256, BASE_NOW_MS - 256 * 60_000, 60_000),
        );
        for leg in &all_legs {
            bl_hub.set_book(
                leg.clone(),
                make_book(leg.clone(), 64, 0.005, Decimal::new(1, 2)),
            );
        }
    }
    let bl_pinned: Vec<SmolStr> = bl_detail_0
        .markets
        .iter()
        .map(|m| m.market.market_id.clone())
        .collect();
    let bl_cfg = InstrumentTabsConfig::single_with_config(
        Some(event_selection(&bl_detail_0.event)),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(bl_detail_0.event.clone()),
            pinned_market_ids: bl_pinned,
            subpanel_dock: SubPanelDock::Bottom,
            split_ratio: 0.42,
            primary_tab: PrimarySubpanelTab::Outcomes,
            detail_market_id: Some(SmolStr::new_static("m-0")),
            detail_tab: DetailTab::Book,
            ..PredictionMarketTabConfig::default()
        },
    );
    let bl_clock = Arc::new(ManualPredictionClock::new(BASE_NOW_MS));
    let mut bl_h = build_harness(
        single_pane_doc(bl_cfg),
        Arc::clone(&bl_hub),
        Arc::clone(&bl_clock),
    );
    bl_h.headless.resize_window(
        bl_h.win,
        LogicalSize::new(px(1400.0), px(900.0)),
        ScaleFactor::ONE,
    );
    bl_h.pump_until(Duration::from_secs(5), |h| {
        let w = pm_widget(h, &h.primary_pane);
        w.viewport().has_data
            && w.detail_host_mode() == DetailHostMode::DockRight
            && !w.book_snapshot().bids.is_empty()
    });
    bl_h.pump_until_idle(30);
    let bl_pane = bl_h.primary_pane.clone();
    let bl_mounts0 = pm_widget(&bl_h, &bl_pane).detail_panel_mounts();
    let bl_sub0 = pm_widget(&bl_h, &bl_pane).subpanel_mounts();
    let mut bl_iter = 0usize;
    suite.measure_probe_us(
        "pm_brand_loader_enter_exit_transition_frame_us",
        2_200.0,
        || {
            sample_probe_median(
                2,
                11,
                &mut bl_h,
                |h| {
                    bl_iter += 1;
                    let (target_title, target_ev) = if bl_iter.is_multiple_of(2) {
                        ("Loader Bench Event Alpha", &bl_detail_0.event)
                    } else {
                        ("Loader Bench Event Beta", &bl_detail_1.event)
                    };
                    let scan_btn = pm_widget(h, &bl_pane).monitor_scanner_button();
                    let scan_btn_r = h.rect_of(scan_btn);
                    h.click(
                        scan_btn_r.origin.x.0 + scan_btn_r.size.width.0 * 0.5,
                        scan_btn_r.origin.y.0 + scan_btn_r.size.height.0 * 0.5,
                    );
                    h.pump_until(Duration::from_secs(5), |harness| {
                        harness
                            .visible_texts()
                            .iter()
                            .any(|t| t.contains(target_title))
                    });
                    h.pump_until_idle(15);
                    let (series_tx, book_tx) = bl_hub.arm_loading_gates();
                    let card_pos = h
                        .dom_nodes()
                        .into_iter()
                        .find(|n| {
                            n.visible
                                && n.text
                                    .as_deref()
                                    .is_some_and(|t| t.contains(target_title))
                        })
                        .and_then(|n| node_effective_screen_rect(h.window(), n.id))
                        .map(|r| {
                            (
                                r.origin.x.0 + r.size.width.0 * 0.5,
                                r.origin.y.0 + r.size.height.0 * 0.5,
                            )
                        })
                        .expect("scanner target card");
                    h.double_click(card_pos.0, card_pos.1);
                    h.pump_until(Duration::from_secs(5), |harness| {
                        let w = pm_widget(harness, &bl_pane);
                        w.event_detail().is_some_and(|d| &d.event == target_ev)
                            && w.subpanel()
                                .and_then(|s| s.outcomes())
                                .and_then(|o| o.first_bar_and_row())
                                .is_some()
                    });
                    h.pump_frame(16.6);
                    let (_, out_row0) = pm_widget(h, &bl_pane)
                        .subpanel()
                        .and_then(|s| s.outcomes())
                        .and_then(|o| o.first_bar_and_row())
                        .expect("outcomes row 0");
                    let out_r = h.visual_rect_of(out_row0);
                    h.click(
                        out_r.origin.x.0 + out_r.size.width.0 * 0.5,
                        out_r.origin.y.0 + out_r.size.height.0 * 0.5,
                    );
                    h.pump_until(Duration::from_secs(5), |harness| {
                        pm_widget(harness, &bl_pane).detail_host_mode() == DetailHostMode::DockRight
                    });
                    h.click_text("Order Book");
                    h.pump_until(Duration::from_secs(5), |harness| {
                        let w = pm_widget(harness, &bl_pane);
                        w.event_detail().is_some_and(|d| &d.event == target_ev)
                            && w.detail_host_mode() == DetailHostMode::DockRight
                            && bl_hub.series_waiting_count() >= 1
                            && bl_hub.book_waiting_count() >= 1
                            && harness
                                .headless
                                .inspect_scene(harness.win)
                                .is_some_and(|s| s.brand_loader_count == 2)
                    });
                    let _ = h.pump_frame(16.6);
                    assert_eq!(
                        h.headless
                            .inspect_scene(h.win)
                            .expect("loading scene")
                            .brand_loader_count,
                        2
                    );
                    assert!(h.window().has_active_animations());
                    bl_hub.release_loading_gates(&series_tx, &book_tx);
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !bl_hub.all_gated_done()
                        || !pm_widget(h, &bl_pane).has_pending_service_events()
                    {
                        if Instant::now() >= deadline {
                            break;
                        }
                        std::thread::yield_now();
                    }
                    assert!(bl_hub.all_gated_done());
                    std::thread::sleep(Duration::from_millis(2));
                },
                |h| {
                    let out = h.pump_frame(16.6);
                    assert!(
                        out.did_paint,
                        "pm_brand_loader_enter_exit_transition_frame_us expected did_paint, got {out:?}"
                    );
                    assert_eq!(
                        h.headless
                            .inspect_scene(h.win)
                            .expect("ready scene")
                            .brand_loader_count,
                        0
                    );
                    let w = pm_widget(h, &bl_pane);
                    assert!(w.viewport().has_data);
                    assert!(!w.book_snapshot().bids.is_empty());
                },
            )
        },
    );
    bl_h.pump_until_idle(25);
    assert_eq!(
        pm_widget(&bl_h, &bl_pane).detail_panel_mounts() - bl_mounts0,
        0
    );
    assert_eq!(pm_widget(&bl_h, &bl_pane).subpanel_mounts() - bl_sub0, 0);
    assert_eq!(
        bl_h.headless
            .inspect_scene(bl_h.win)
            .expect("settled scene")
            .brand_loader_count,
        0
    );
    assert!(!bl_h.window().has_active_animations());
    for _ in 0..10 {
        let idle = bl_h.pump_frame(16.6);
        assert!(
            !idle.did_layout && !idle.did_paint && !idle.motion_only_update,
            "BrandLoader exit must leave zero idle animations, got {idle:?}"
        );
    }
    drop(bl_h);

    suite.finish();
}
