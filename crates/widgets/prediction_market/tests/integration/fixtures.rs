use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::{DataStream, PushOutcome, StreamProducer, data_stream_channel},
    time::UnixMillis,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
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
        PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLeg,
        PredictionLegRef, PredictionMarket, PredictionMarketRef, PredictionMarketStatus,
        PredictionOptionSummary, PredictionOracleStatus, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange, PredictionSeries,
        PredictionTrade,
    },
    venue::{HYPERLIQUID_CORE_PERP, KALSHI_PREDICT, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use platform_audio::api::{AudioOutputBackend, MemoryAudioBackend};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::{oneshot, watch};
use ui::{
    headless::{DomDumpNode, HeadlessBackend, dump_dom_nodes, node_effective_screen_rect},
    math::{LogicalSize, px},
    tree::NodeId,
};
use widget::{
    headless::harness::WidgetHarness,
    instrument_tabs::InstrumentTabsConfig,
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_prediction_market::{
    clock::{ManualPredictionClock, PredictionClock},
    config::PredictionMarketTabConfig,
    widget::{PREDICTION_MARKET_SOUND_CUES, PredictionMarketWidget, WIDGET_ID},
};

pub const BASE_NOW_MS: i64 = 1_750_000_000_000;

pub fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("valid decimal")
}

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

#[derive(Clone, Debug, Default)]
pub struct RpcCountersSnapshot {
    pub events: u64,
    pub event_detail: u64,
    pub series: u64,
    pub book: u64,
    pub trades: u64,
    pub series_subs: u64,
    pub book_subs: u64,
    pub trades_subs: u64,
}

type EventsGateEntry = (
    Option<VenueId>,
    oneshot::Receiver<Result<PredictionEventsPage, MarketError>>,
);
type SeriesGateEntry = (
    Option<PredictionRange>,
    oneshot::Receiver<Result<Vec<PredictionSeries>, MarketError>>,
);
type TranslatorBatchGate = (
    oneshot::Sender<Vec<(SmolStr, String)>>,
    oneshot::Receiver<Result<Vec<(SmolStr, String)>, SmolStr>>,
);

pub struct MockPredictionHub {
    pub inner: InMemoryMarketHub,
    events_rpcs: AtomicU64,
    event_detail_rpcs: AtomicU64,
    series_rpcs: AtomicU64,
    book_rpcs: AtomicU64,
    trades_rpcs: AtomicU64,
    series_subs: AtomicU64,
    book_subs: AtomicU64,
    trades_subs: AtomicU64,
    range_series: RwLock<
        AHashMap<(PredictionEventRef, PredictionRange), Result<Vec<PredictionSeries>, MarketError>>,
    >,
    events_gates: Mutex<VecDeque<EventsGateEntry>>,
    event_detail_gates:
        Mutex<VecDeque<oneshot::Receiver<Result<PredictionEventDetail, MarketError>>>>,
    series_gates: Mutex<VecDeque<SeriesGateEntry>>,
    book_gates: Mutex<VecDeque<oneshot::Receiver<Result<PredictionOrderBook, MarketError>>>>,
    trades_gates: Mutex<VecDeque<oneshot::Receiver<Result<Vec<PredictionTrade>, MarketError>>>>,
    series_script: Mutex<VecDeque<(u64, Result<Vec<PredictionSeries>, MarketError>)>>,
    book_script: Mutex<VecDeque<(u64, Result<PredictionOrderBook, MarketError>)>>,
    series_producers: Mutex<Vec<StreamProducer<Vec<PredictionSeries>>>>,
    book_producers: Mutex<Vec<StreamProducer<Vec<PredictionOrderBookUpdate>>>>,
    trades_producers: Mutex<Vec<StreamProducer<Vec<PredictionTrade>>>>,
}

impl MockPredictionHub {
    pub fn new() -> Arc<Self> {
        let inner = InMemoryMarketHub::new();
        inner.set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
        Arc::new(Self {
            inner,
            events_rpcs: AtomicU64::new(0),
            event_detail_rpcs: AtomicU64::new(0),
            series_rpcs: AtomicU64::new(0),
            book_rpcs: AtomicU64::new(0),
            trades_rpcs: AtomicU64::new(0),
            series_subs: AtomicU64::new(0),
            book_subs: AtomicU64::new(0),
            trades_subs: AtomicU64::new(0),
            range_series: RwLock::new(AHashMap::new()),
            events_gates: Mutex::new(VecDeque::new()),
            event_detail_gates: Mutex::new(VecDeque::new()),
            series_gates: Mutex::new(VecDeque::new()),
            book_gates: Mutex::new(VecDeque::new()),
            trades_gates: Mutex::new(VecDeque::new()),
            series_script: Mutex::new(VecDeque::new()),
            book_script: Mutex::new(VecDeque::new()),
            series_producers: Mutex::new(Vec::new()),
            book_producers: Mutex::new(Vec::new()),
            trades_producers: Mutex::new(Vec::new()),
        })
    }

    pub fn rpc_counts(&self) -> RpcCountersSnapshot {
        RpcCountersSnapshot {
            events: self.events_rpcs.load(Ordering::Acquire),
            event_detail: self.event_detail_rpcs.load(Ordering::Acquire),
            series: self.series_rpcs.load(Ordering::Acquire),
            book: self.book_rpcs.load(Ordering::Acquire),
            trades: self.trades_rpcs.load(Ordering::Acquire),
            series_subs: self.series_subs.load(Ordering::Acquire),
            book_subs: self.book_subs.load(Ordering::Acquire),
            trades_subs: self.trades_subs.load(Ordering::Acquire),
        }
    }

    pub fn set_venue_state(&self, venue: VenueId, state: VenueLoadState) {
        self.inner.set_venue_state(venue, state);
    }

    pub fn set_venue_loaded(&self, venue: VenueId, loaded: bool) {
        self.inner.set_venue_state(
            venue,
            if loaded {
                VenueLoadState::Loaded
            } else {
                VenueLoadState::Unloaded
            },
        );
    }

    pub fn set_venue_needs_credentials(&self, venue: VenueId, needs: bool) {
        self.inner
            .state
            .write()
            .credentials_needed
            .insert(venue, needs);
    }

    pub fn set_scanner_page(&self, venue: VenueId, page: PredictionEventsPage) {
        self.inner
            .state
            .write()
            .prediction_pages
            .insert(venue, Ok(page));
    }

    pub fn set_event_detail(&self, detail: PredictionEventDetail) {
        let ev = detail.event.clone();
        self.inner
            .state
            .write()
            .prediction_details
            .insert(ev, Ok(detail));
    }

    pub fn gate_events_response(
        &self,
        venue: Option<VenueId>,
    ) -> oneshot::Sender<Result<PredictionEventsPage, MarketError>> {
        let (tx, rx) = oneshot::channel();
        self.events_gates
            .lock()
            .expect("events_gates")
            .push_back((venue, rx));
        tx
    }

    pub fn gate_event_detail_response(
        &self,
    ) -> oneshot::Sender<Result<PredictionEventDetail, MarketError>> {
        let (tx, rx) = oneshot::channel();
        self.event_detail_gates
            .lock()
            .expect("event_detail_gates")
            .push_back(rx);
        tx
    }

    pub fn gate_series_response(
        &self,
        range: Option<PredictionRange>,
    ) -> oneshot::Sender<Result<Vec<PredictionSeries>, MarketError>> {
        let (tx, rx) = oneshot::channel();
        self.series_gates
            .lock()
            .expect("series_gates")
            .push_back((range, rx));
        tx
    }

    pub fn gate_book_response(&self) -> oneshot::Sender<Result<PredictionOrderBook, MarketError>> {
        let (tx, rx) = oneshot::channel();
        self.book_gates.lock().expect("book_gates").push_back(rx);
        tx
    }

    pub fn gate_trades_response(
        &self,
    ) -> oneshot::Sender<Result<Vec<PredictionTrade>, MarketError>> {
        let (tx, rx) = oneshot::channel();
        self.trades_gates
            .lock()
            .expect("trades_gates")
            .push_back(rx);
        tx
    }

    pub fn set_series_default(&self, event: PredictionEventRef, series: Vec<PredictionSeries>) {
        self.inner
            .state
            .write()
            .prediction_series
            .insert(event, Ok(series));
    }

    pub fn set_series_for_range(
        &self,
        event: PredictionEventRef,
        range: PredictionRange,
        result: Result<Vec<PredictionSeries>, MarketError>,
    ) {
        self.range_series
            .write()
            .expect("range_series lock")
            .insert((event, range), result);
    }

    pub fn set_book(
        &self,
        leg: PredictionLegRef,
        result: Result<PredictionOrderBook, MarketError>,
    ) {
        self.inner
            .state
            .write()
            .prediction_books
            .insert(leg, result);
    }

    pub fn set_trades(
        &self,
        leg: PredictionLegRef,
        result: Result<Vec<PredictionTrade>, MarketError>,
    ) {
        self.inner
            .state
            .write()
            .prediction_trades
            .insert(leg, result);
    }

    pub fn queue_series_response(
        &self,
        delay_ms: u64,
        result: Result<Vec<PredictionSeries>, MarketError>,
    ) {
        self.series_script
            .lock()
            .expect("series_script")
            .push_back((delay_ms, result));
    }

    pub fn queue_book_response(
        &self,
        delay_ms: u64,
        result: Result<PredictionOrderBook, MarketError>,
    ) {
        self.book_script
            .lock()
            .expect("book_script")
            .push_back((delay_ms, result));
    }

    pub fn active_series_streams(&self) -> usize {
        let mut guard = self.series_producers.lock().expect("series_producers");
        guard.retain(|p| !p.is_closed());
        guard.len()
    }

    pub fn active_book_streams(&self) -> usize {
        let mut guard = self.book_producers.lock().expect("book_producers");
        guard.retain(|p| !p.is_closed());
        guard.len()
    }

    pub fn active_trades_streams(&self) -> usize {
        let mut guard = self.trades_producers.lock().expect("trades_producers");
        guard.retain(|p| !p.is_closed());
        guard.len()
    }

    pub fn push_series_live(&self, batch: Vec<PredictionSeries>) -> usize {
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

    pub fn push_book_live(&self, updates: Vec<PredictionOrderBookUpdate>) -> usize {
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

    pub fn push_trades_live(&self, trades: Vec<PredictionTrade>) -> usize {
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

    pub fn inject_series_gap(&self) -> usize {
        let mut guard = self.series_producers.lock().expect("series_producers");
        guard.retain(|p| !p.is_closed());
        for prod in guard.iter() {
            prod.mark_gap();
        }
        guard.len()
    }

    pub fn inject_book_gap(&self) -> usize {
        let mut guard = self.book_producers.lock().expect("book_producers");
        guard.retain(|p| !p.is_closed());
        for prod in guard.iter() {
            prod.mark_gap();
        }
        guard.len()
    }

    pub fn inject_trades_gap(&self) -> usize {
        let mut guard = self.trades_producers.lock().expect("trades_producers");
        guard.retain(|p| !p.is_closed());
        for prod in guard.iter() {
            prod.mark_gap();
        }
        guard.len()
    }

    pub fn inject_series_eof(&self) -> usize {
        let mut guard = self.series_producers.lock().expect("series_producers");
        guard.retain(|p| !p.is_closed());
        let n = guard.len();
        guard.clear();
        n
    }

    pub fn inject_book_eof(&self) -> usize {
        let mut guard = self.book_producers.lock().expect("book_producers");
        guard.retain(|p| !p.is_closed());
        let n = guard.len();
        guard.clear();
        n
    }

    pub fn inject_trades_eof(&self) -> usize {
        let mut guard = self.trades_producers.lock().expect("trades_producers");
        guard.retain(|p| !p.is_closed());
        let n = guard.len();
        guard.clear();
        n
    }
}

impl VenueDirectory for MockPredictionHub {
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

impl CatalogReader for MockPredictionHub {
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

impl MarketDataSource for MockPredictionHub {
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
        self.events_rpcs.fetch_add(1, Ordering::AcqRel);
        let gated = {
            let mut q = self.events_gates.lock().expect("events_gates");
            q.iter()
                .position(|(v, _)| v.is_none() || *v == Some(query.venue))
                .and_then(|idx| q.remove(idx))
                .map(|(_, rx)| rx)
        };
        if let Some(rx) = gated {
            return Box::pin(async move { rx.await.unwrap_or(Err(MarketError::Timeout)) });
        }
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.event_detail_rpcs.fetch_add(1, Ordering::AcqRel);
        let gated = self
            .event_detail_gates
            .lock()
            .expect("event_detail_gates")
            .pop_front();
        if let Some(rx) = gated {
            return Box::pin(async move { rx.await.unwrap_or(Err(MarketError::Timeout)) });
        }
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.series_rpcs.fetch_add(1, Ordering::AcqRel);
        let gated = {
            let mut q = self.series_gates.lock().expect("series_gates");
            q.iter()
                .position(|(r, _)| r.is_none() || *r == Some(range))
                .and_then(|idx| q.remove(idx))
                .map(|(_, rx)| rx)
        };
        if let Some(rx) = gated {
            return Box::pin(async move {
                let res = rx.await.unwrap_or(Err(MarketError::Timeout));
                res.map(|mut items| {
                    if !legs.is_empty() {
                        items.retain(|s| legs.contains(&s.leg));
                    }
                    items
                })
            });
        }
        let scripted = self
            .series_script
            .lock()
            .expect("series_script")
            .pop_front();
        if let Some((delay_ms, res)) = scripted {
            return Box::pin(async move {
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                res.map(|mut items| {
                    if !legs.is_empty() {
                        items.retain(|s| legs.contains(&s.leg));
                    }
                    items
                })
            });
        }
        let range_hit = self
            .range_series
            .read()
            .expect("range_series")
            .get(&(event.clone(), range))
            .cloned();
        if let Some(res) = range_hit {
            return Box::pin(async move {
                res.map(|mut items| {
                    if !legs.is_empty() {
                        items.retain(|s| legs.contains(&s.leg));
                    }
                    items
                })
            });
        }
        self.inner.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.series_subs.fetch_add(1, Ordering::AcqRel);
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
        self.book_rpcs.fetch_add(1, Ordering::AcqRel);
        let gated = self.book_gates.lock().expect("book_gates").pop_front();
        if let Some(rx) = gated {
            return Box::pin(async move { rx.await.unwrap_or(Err(MarketError::Timeout)) });
        }
        let scripted = self.book_script.lock().expect("book_script").pop_front();
        if let Some((delay_ms, res)) = scripted {
            return Box::pin(async move {
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                res
            });
        }
        self.inner.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.book_subs.fetch_add(1, Ordering::AcqRel);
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
        self.trades_rpcs.fetch_add(1, Ordering::AcqRel);
        let gated = self.trades_gates.lock().expect("trades_gates").pop_front();
        if let Some(rx) = gated {
            return Box::pin(async move { rx.await.unwrap_or(Err(MarketError::Timeout)) });
        }
        self.inner.prediction_trades(event, legs, leg, limit)
    }

    fn subscribe_prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        self.trades_subs.fetch_add(1, Ordering::AcqRel);
        let (prod, stream) = data_stream_channel(128);
        {
            let mut guard = self.trades_producers.lock().expect("trades_producers");
            guard.retain(|p| !p.is_closed());
            guard.push(prod);
        }
        Box::pin(async move { Ok(stream) })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MockTranslatorMode {
    Ready,
    Standby,
    Loading,
    ModelUnset,
    ModelFileMissing,
    LoadFailed,
    Unavailable,
    Failed(SmolStr),
}

pub struct MockTranslator {
    mode: RwLock<MockTranslatorMode>,
    ensure_next: Mutex<Option<MockTranslatorMode>>,
    status_tx: watch::Sender<LocalTranslationStatus>,
    calls: AtomicU64,
    ensure_loaded_calls: AtomicU64,
    items_translated: AtomicU64,
    recorded_batches: Mutex<Vec<Vec<SmolStr>>>,
    batch_gates: Mutex<VecDeque<TranslatorBatchGate>>,
}

impl MockTranslator {
    pub fn new(mode: MockTranslatorMode) -> Arc<Self> {
        let st = mode_to_status(&mode);
        let (status_tx, _) = watch::channel(st);
        Arc::new(Self {
            mode: RwLock::new(mode),
            ensure_next: Mutex::new(None),
            status_tx,
            calls: AtomicU64::new(0),
            ensure_loaded_calls: AtomicU64::new(0),
            items_translated: AtomicU64::new(0),
            recorded_batches: Mutex::new(Vec::new()),
            batch_gates: Mutex::new(VecDeque::new()),
        })
    }

    pub fn set_mode(&self, next: MockTranslatorMode) {
        let st = mode_to_status(&next);
        *self.mode.write().expect("mode lock") = next;
        let _ = self.status_tx.send_replace(st);
    }

    pub fn call_count(&self) -> u64 {
        self.calls.load(Ordering::Acquire)
    }

    pub fn ensure_model_loaded_calls(&self) -> u64 {
        self.ensure_loaded_calls.load(Ordering::Acquire)
    }

    pub fn translated_items(&self) -> u64 {
        self.items_translated.load(Ordering::Acquire)
    }

    pub fn recorded_batches(&self) -> Vec<Vec<SmolStr>> {
        self.recorded_batches
            .lock()
            .expect("recorded_batches")
            .clone()
    }

    pub fn gate_next_batch(
        &self,
    ) -> (
        oneshot::Receiver<Vec<(SmolStr, String)>>,
        oneshot::Sender<Result<Vec<(SmolStr, String)>, SmolStr>>,
    ) {
        let (items_tx, items_rx) = oneshot::channel();
        let (res_tx, res_rx) = oneshot::channel();
        self.batch_gates
            .lock()
            .expect("batch_gates")
            .push_back((items_tx, res_rx));
        (items_rx, res_tx)
    }
}

fn mode_to_status(mode: &MockTranslatorMode) -> LocalTranslationStatus {
    match mode {
        MockTranslatorMode::Ready | MockTranslatorMode::Failed(_) => LocalTranslationStatus::Ready,
        MockTranslatorMode::Standby => LocalTranslationStatus::Standby,
        MockTranslatorMode::Loading => LocalTranslationStatus::Loading,
        MockTranslatorMode::ModelUnset => LocalTranslationStatus::ModelUnset,
        MockTranslatorMode::ModelFileMissing => LocalTranslationStatus::ModelFileMissing,
        MockTranslatorMode::LoadFailed => LocalTranslationStatus::Failed,
        MockTranslatorMode::Unavailable => LocalTranslationStatus::Unavailable,
    }
}

impl LocalTranslator for MockTranslator {
    fn is_build_supported(&self) -> bool {
        !matches!(
            *self.mode.read().expect("mode"),
            MockTranslatorMode::Unavailable
        )
    }

    fn is_model_loaded(&self) -> bool {
        matches!(
            *self.mode.read().expect("mode"),
            MockTranslatorMode::Ready | MockTranslatorMode::Failed(_)
        )
    }

    fn translate_batch<'a>(
        &'a self,
        _target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        let keys: Vec<SmolStr> = items.iter().map(|(k, _)| k.clone()).collect();
        self.recorded_batches
            .lock()
            .expect("recorded_batches")
            .push(keys);
        let gated = self.batch_gates.lock().expect("batch_gates").pop_front();
        if let Some((items_tx, res_rx)) = gated {
            return Box::pin(async move {
                let _ = items_tx.send(items);
                match res_rx.await {
                    Ok(Ok(out)) => {
                        self.items_translated
                            .fetch_add(out.len() as u64, Ordering::AcqRel);
                        Ok(out)
                    }
                    Ok(Err(err)) => Err(err),
                    Err(_) => Err(SmolStr::new_static("batch gate closed")),
                }
            });
        }
        let mode = self.mode.read().expect("mode").clone();
        let count = items.len() as u64;
        Box::pin(async move {
            match mode {
                MockTranslatorMode::Ready => {
                    self.items_translated.fetch_add(count, Ordering::AcqRel);
                    Ok(items
                        .into_iter()
                        .map(|(k, v)| (k, format!("译:{v}")))
                        .collect())
                }
                MockTranslatorMode::Failed(err) => Err(err),
                MockTranslatorMode::Standby => Err(SmolStr::new_static("model standby")),
                MockTranslatorMode::Loading => Err(SmolStr::new_static("model loading")),
                MockTranslatorMode::ModelUnset => Err(SmolStr::new_static("model not configured")),
                MockTranslatorMode::ModelFileMissing => {
                    Err(SmolStr::new_static("model file missing"))
                }
                MockTranslatorMode::LoadFailed => Err(SmolStr::new_static("model load failed")),
                MockTranslatorMode::Unavailable => Err(SmolStr::new_static("unavailable")),
            }
        })
    }
}

impl LocalTranslationService for MockTranslator {
    fn status(&self) -> LocalTranslationStatus {
        mode_to_status(&self.mode.read().expect("mode"))
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.status_tx.subscribe()
    }

    fn ensure_model_loaded(&self) -> LocalTranslationStatus {
        self.ensure_loaded_calls.fetch_add(1, Ordering::AcqRel);
        if let Some(next) = self.ensure_next.lock().expect("ensure_next lock").take() {
            let st = mode_to_status(&next);
            *self.mode.write().expect("mode lock") = next;
            let _ = self.status_tx.send_replace(st);
            return st;
        }
        let mut guard = self.mode.write().expect("mode lock");
        if *guard == MockTranslatorMode::Standby {
            *guard = MockTranslatorMode::Loading;
            let _ = self.status_tx.send_replace(LocalTranslationStatus::Loading);
            return LocalTranslationStatus::Loading;
        }
        mode_to_status(&guard)
    }
}

pub fn node_is_descendant_of(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

pub fn all_visible_brand_loaders(window: &ui::app::Window) -> Vec<DomDumpNode> {
    dump_dom_nodes(window)
        .into_iter()
        .filter(|n| {
            n.visible
                && n.kind == "BrandLoader"
                && node_effective_screen_rect(window, n.id)
                    .is_some_and(|r| r.size.width.0 > 1.0 && r.size.height.0 > 1.0)
        })
        .collect()
}

pub fn visible_brand_loaders_in(window: &ui::app::Window, ancestor: NodeId) -> Vec<DomDumpNode> {
    all_visible_brand_loaders(window)
        .into_iter()
        .filter(|n| node_is_descendant_of(window, n.id, ancestor))
        .collect()
}

pub fn assert_pure_brand_loader_in(
    window: &ui::app::Window,
    ancestor: NodeId,
    expected_px: f32,
    context: &str,
) {
    let loaders = visible_brand_loaders_in(window, ancestor);
    assert_eq!(
        loaders.len(),
        1,
        "{context}: expected exactly 1 visible BrandLoader({expected_px}px), got {loaders:?}"
    );
    let r = node_effective_screen_rect(window, loaders[0].id).expect("loader rect");
    assert!(
        (r.size.width.0 - expected_px).abs() <= 0.6 && (r.size.height.0 - expected_px).abs() <= 0.6,
        "{context}: BrandLoader size ({:.2}x{:.2}) != {expected_px:.1}x{expected_px:.1}",
        r.size.width.0,
        r.size.height.0
    );
}

pub fn make_test_audio() -> Arc<AudioHub> {
    let backend = Arc::new(MemoryAudioBackend::default());
    let routes = PREDICTION_MARKET_SOUND_CUES
        .iter()
        .map(|c| {
            (
                c.cue_id,
                CueRoute {
                    preset_idx: preset_index(c.default_preset).expect("valid preset"),
                    priority: c.priority,
                },
            )
        })
        .collect();
    Arc::new(
        AudioHub::new(
            backend as Arc<dyn AudioOutputBackend>,
            routes,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub")
        .with_cue_recording(),
    )
}

pub fn make_scanner_cards(count: usize, now_ms: i64) -> Vec<PredictionEventCard> {
    let cats = [
        ("macro", "Macro"),
        ("crypto", "Crypto"),
        ("politics", "Politics"),
        ("sports", "Sports"),
    ];
    let venues = [
        (VenueId::Polymarket, POLYMARKET_PREDICT),
        (VenueId::Kalshi, KALSHI_PREDICT),
        (VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
    ];
    (0..count)
        .map(|i| {
            let (venue, scope) = venues[i % venues.len()];
            let (cat_k, cat_l) = cats[i % cats.len()];
            let event_id = if venue == VenueId::Hyperliquid {
                format_smolstr!("q:hl-ev-{i:03}")
            } else {
                format_smolstr!("ev-{i:03}")
            };
            let prob = if i % 9 == 0 {
                0.88
            } else {
                (0.12 + ((i * 19) % 75) as f64 * 0.01).clamp(0.05, 0.95)
            };
            let spread = 0.01 + ((i % 7) as f64) * 0.005;
            let best_bid = (prob - spread * 0.5).max(0.01);
            let best_ask = (prob + spread * 0.5).min(0.99);
            let chg = (((i as i64 % 11) - 5) as f64) * 0.012;
            let end_days = ((i % 45) + 2) as i64;
            PredictionEventCard {
                event: PredictionEventRef {
                    route: VenueRoute::new_static(venue, scope),
                    event_id,
                },
                title: format_smolstr!("Scan Market #{i:03} {cat_l} Event"),
                category: PredictionCategory {
                    key: SmolStr::new_static(cat_k),
                    label: SmolStr::new_static(cat_l),
                },
                tags: vec![SmolStr::new_static(cat_k)],
                oracle_status: if i % 25 == 24 {
                    PredictionOracleStatus::Proposed
                } else {
                    PredictionOracleStatus::Active
                },
                options: vec![
                    PredictionOptionSummary {
                        label: SmolStr::new_static("Yes"),
                        probability: Some(dec(prob)),
                        change_24h: Some(dec(chg)),
                    },
                    PredictionOptionSummary {
                        label: SmolStr::new_static("No"),
                        probability: Some(dec((1.0 - prob).max(0.01))),
                        change_24h: Some(dec(-chg)),
                    },
                ],
                volume: Some(Decimal::new((100_000 + (count - i) * 15_000) as i64, 0)),
                volume_24h: Some(Decimal::new((5_000 + ((i * 73) % 500) * 1_000) as i64, 0)),
                change_24h: Some(dec(chg)),
                best_bid: Some(dec(best_bid)),
                best_ask: Some(dec(best_ask)),
                spread: Some(dec(spread)),
                liquidity: Some(Decimal::new((20_000 + ((i * 41) % 300) * 1_000) as i64, 0)),
                open_interest: Some(Decimal::new((50_000 + ((i * 29) % 400) * 1_000) as i64, 0)),
                end_time: Some(ts(now_ms + end_days * 86_400_000)),
            }
        })
        .collect()
}

pub fn make_long_markdown(prefix: &str, min_chars: usize) -> SmolStr {
    let mut s = format!("## {prefix} Resolution Rules\n\n");
    let mut para = 1usize;
    while s.len() < min_chars {
        s.push_str(&format!(
            "- **Clause {para}**: Settlement follows the official published reading on the designated resolution source at the scheduled UTC cut-off window without discretionary overrides.\n"
        ));
        para += 1;
    }
    SmolStr::new(s)
}

pub fn make_multi_outcome_event(
    route: VenueRoute,
    event_id: &str,
    title: &str,
    outcome_specs: &[(&str, &str, f64, &str)],
    mutually_exclusive: Option<bool>,
    oracle_status: PredictionOracleStatus,
    now_ms: i64,
) -> PredictionEventDetail {
    let ev = PredictionEventRef {
        route,
        event_id: SmolStr::new(event_id),
    };
    let mut markets = Vec::with_capacity(outcome_specs.len());
    for (idx, &(mid, label, prob, grp)) in outcome_specs.iter().enumerate() {
        let mref = PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new(mid),
        };
        let yes_leg = PredictionLegRef {
            market: mref.clone(),
            leg_id: SmolStr::new_static("yes"),
        };
        let no_leg = PredictionLegRef {
            market: mref.clone(),
            leg_id: SmolStr::new_static("no"),
        };
        let bid = (prob - 0.01).max(0.01);
        let ask = (prob + 0.01).min(0.99);
        markets.push(PredictionMarket {
            market: mref,
            label: SmolStr::new(label),
            group_key: SmolStr::new(grp),
            group_label: SmolStr::new(grp),
            status: if oracle_status == PredictionOracleStatus::Resolved {
                PredictionMarketStatus::Resolved
            } else {
                PredictionMarketStatus::Open
            },
            oracle_status,
            resolved_outcome: (oracle_status == PredictionOracleStatus::Resolved)
                .then(|| SmolStr::new_static("Yes")),
            headline: idx == 0,
            volume: Some(Decimal::new(1_500_000 - (idx as i64) * 50_000, 0)),
            volume_24h: Some(Decimal::new(280_000 - (idx as i64) * 15_000, 0)),
            liquidity: Some(Decimal::new(120_000, 0)),
            open_interest: Some(Decimal::new(400_000, 0)),
            change_24h: Some(dec(if idx % 2 == 0 { 0.025 } else { -0.018 })),
            best_bid: Some(dec(bid)),
            best_ask: Some(dec(ask)),
            tick_size: Some(Decimal::new(1, 2)),
            close_time: Some(ts(now_ms + 5 * 86_400_000)),
            end_time: Some(ts(now_ms + 7 * 86_400_000)),
            description: Some(make_long_markdown(label, 1_600)),
            condition_id: Some(format_smolstr!("0xcond_{mid}")),
            legs: vec![
                PredictionLeg {
                    leg: yes_leg.clone(),
                    label: SmolStr::new_static("Yes"),
                    probability: Some(dec(prob)),
                },
                PredictionLeg {
                    leg: no_leg,
                    label: SmolStr::new_static("No"),
                    probability: Some(dec((1.0 - prob).max(0.01))),
                },
            ],
            default_leg: Some(yes_leg),
        });
    }
    PredictionEventDetail {
        event: ev,
        title: SmolStr::new(title),
        description: Some(make_long_markdown(title, 3_100)),
        resolution_source: Some(SmolStr::new_static("Official Clearing Authority")),
        external_url: Some(format_smolstr!("https://polymarket.com/event/{event_id}")),
        oracle_status,
        tags: vec![SmolStr::new_static("macro")],
        mutually_exclusive,
        volume: Some(Decimal::new(6_500_000, 0)),
        volume_24h: Some(Decimal::new(920_000, 0)),
        liquidity: Some(Decimal::new(640_000, 0)),
        open_interest: Some(Decimal::new(1_800_000, 0)),
        close_time: Some(ts(now_ms + 5 * 86_400_000)),
        end_time: Some(ts(now_ms + 7 * 86_400_000)),
        markets,
    }
}

pub fn make_three_leg_event(event_id: &str, now_ms: i64) -> PredictionEventDetail {
    let ev = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new(event_id),
    };
    let mref = PredictionMarketRef {
        event: ev.clone(),
        market_id: SmolStr::new_static("match-final"),
    };
    let win_leg = PredictionLegRef {
        market: mref.clone(),
        leg_id: SmolStr::new_static("win"),
    };
    let draw_leg = PredictionLegRef {
        market: mref.clone(),
        leg_id: SmolStr::new_static("draw"),
    };
    let lose_leg = PredictionLegRef {
        market: mref.clone(),
        leg_id: SmolStr::new_static("lose"),
    };
    PredictionEventDetail {
        event: ev,
        title: SmolStr::new_static("Cup Final 90-Min Result"),
        description: Some(SmolStr::new_static("Three-way match result in regulation.")),
        resolution_source: Some(SmolStr::new_static("FIFA Official")),
        external_url: Some(format_smolstr!("https://polymarket.com/event/{event_id}")),
        oracle_status: PredictionOracleStatus::Active,
        tags: vec![SmolStr::new_static("sports")],
        mutually_exclusive: Some(true),
        volume: Some(Decimal::new(3_000_000, 0)),
        volume_24h: Some(Decimal::new(410_000, 0)),
        liquidity: Some(Decimal::new(220_000, 0)),
        open_interest: Some(Decimal::new(700_000, 0)),
        close_time: Some(ts(now_ms + 2 * 86_400_000)),
        end_time: Some(ts(now_ms + 3 * 86_400_000)),
        markets: vec![PredictionMarket {
            market: mref,
            label: SmolStr::new_static("Match Result"),
            group_key: SmolStr::new_static("sports"),
            group_label: SmolStr::new_static("Sports"),
            status: PredictionMarketStatus::Open,
            oracle_status: PredictionOracleStatus::Active,
            resolved_outcome: None,
            headline: true,
            volume: Some(Decimal::new(3_000_000, 0)),
            volume_24h: Some(Decimal::new(410_000, 0)),
            liquidity: Some(Decimal::new(220_000, 0)),
            open_interest: Some(Decimal::new(700_000, 0)),
            change_24h: Some(dec(0.03)),
            best_bid: Some(dec(0.47)),
            best_ask: Some(dec(0.49)),
            tick_size: Some(Decimal::new(1, 2)),
            close_time: Some(ts(now_ms + 2 * 86_400_000)),
            end_time: Some(ts(now_ms + 3 * 86_400_000)),
            description: Some(SmolStr::new_static("Settles to Win, Draw, or Lose.")),
            condition_id: Some(SmolStr::new_static("0xthreeway")),
            legs: vec![
                PredictionLeg {
                    leg: win_leg.clone(),
                    label: SmolStr::new_static("Win"),
                    probability: Some(dec(0.48)),
                },
                PredictionLeg {
                    leg: draw_leg,
                    label: SmolStr::new_static("Draw"),
                    probability: Some(dec(0.28)),
                },
                PredictionLeg {
                    leg: lose_leg,
                    label: SmolStr::new_static("Lose"),
                    probability: Some(dec(0.28)),
                },
            ],
            default_leg: Some(win_leg),
        }],
    }
}

pub fn make_threshold_ladder_event(event_id: &str, now_ms: i64) -> PredictionEventDetail {
    make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id,
        "BTC Price Above Target by Year End?",
        &[
            ("s-80k", "> $80K", 0.88, "btc"),
            ("s-90k", "> $90K", 0.74, "btc"),
            ("s-100k", "> $100K", 0.56, "btc"),
            ("s-110k", "> $110K", 0.38, "btc"),
            ("s-120k", "> $120K", 0.21, "btc"),
            ("s-130k", "> $130K", 0.09, "btc"),
        ],
        Some(false),
        PredictionOracleStatus::Active,
        now_ms,
    )
}

pub fn make_kalshi_ohlcv_event(event_id: &str, now_ms: i64) -> PredictionEventDetail {
    make_multi_outcome_event(
        VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT),
        event_id,
        "Kalshi CPI Above 3.0%?",
        &[("cpi-30", "CPI > 3.0%", 0.58, "cpi")],
        Some(true),
        PredictionOracleStatus::Active,
        now_ms,
    )
}

pub fn make_series_for_range(
    legs: &[PredictionLegRef],
    range: PredictionRange,
    count: usize,
    now_ms: i64,
    with_candles: bool,
) -> Vec<PredictionSeries> {
    let step_ms: i64 = match range {
        PredictionRange::Hour1 => 60_000,
        PredictionRange::Hour6 => 5 * 60_000,
        PredictionRange::Day1 => 15 * 60_000,
        PredictionRange::Week1 => 3_600_000,
        PredictionRange::Month1 => 4 * 3_600_000,
        PredictionRange::All => 12 * 3_600_000,
    };
    let n = count.max(1);
    let start_ms = now_ms - ((n as i64) - 1) * step_ms;
    legs.iter()
        .enumerate()
        .map(|(k, leg)| {
            let base_p = (0.18 + (k as f64) * 0.11).clamp(0.08, 0.88);
            let mut points = Vec::with_capacity(n);
            let mut candles = if with_candles {
                Vec::with_capacity(n)
            } else {
                Vec::new()
            };
            for i in 0..n {
                let t = start_ms + (i as i64) * step_ms;
                let wave = ((i as f64) * 0.23 + (k as f64) * 0.7).sin() * 0.06;
                let p = (base_p + wave).clamp(0.04, 0.96);
                points.push(PredictionPricePoint {
                    timestamp: ts(t),
                    probability: dec(p),
                });
                if with_candles {
                    let o = (p - 0.01).clamp(0.02, 0.98);
                    let h = (p + 0.02).clamp(0.02, 0.99);
                    let l = (p - 0.02).clamp(0.01, 0.98);
                    candles.push(PredictionCandle {
                        timestamp: ts(t),
                        open: dec(o),
                        high: dec(h),
                        low: dec(l),
                        close: dec(p),
                        volume: Decimal::new(500 + ((i * 37) % 1_500) as i64, 0),
                        open_interest: Some(Decimal::new(10_000, 0)),
                    });
                }
            }
            PredictionSeries {
                leg: leg.clone(),
                points,
                candles,
            }
        })
        .collect()
}

pub fn make_book(
    leg: PredictionLegRef,
    levels: usize,
    tick_size: Decimal,
    now_ms: i64,
) -> PredictionOrderBook {
    let mut bids = Vec::with_capacity(levels);
    let mut asks = Vec::with_capacity(levels);
    let mid = Decimal::new(50, 2);
    for i in 1..=levels {
        let off = tick_size.saturating_mul(Decimal::from(i as u64));
        let bp = mid - off;
        let ap = mid + off;
        let qty = Decimal::new(2_500 + ((i * 310) % 8_000) as i64, 0);
        if bp > Decimal::ZERO {
            bids.push(OrderBookLevel {
                price: bp,
                quantity: qty,
            });
        }
        if ap < Decimal::ONE {
            asks.push(OrderBookLevel {
                price: ap,
                quantity: qty,
            });
        }
    }
    PredictionOrderBook {
        leg,
        tick_size,
        bids,
        asks,
        last_trade_price: Some(mid),
        timestamp: ts(now_ms),
    }
}

pub fn make_trades(
    leg: &PredictionLegRef,
    count: usize,
    now_ms: i64,
    whale_every: usize,
) -> Vec<PredictionTrade> {
    (0..count)
        .map(|i| {
            let is_whale = whale_every > 0 && i % whale_every == 0;
            let price = if i % 2 == 0 { 0.52 } else { 0.48 };
            let notional = if is_whale { 15_000.0 } else { 420.0 };
            let size = notional / price;
            PredictionTrade {
                trade_id: format_smolstr!("tr-{now_ms}-{i}"),
                leg: leg.clone(),
                price: dec(price),
                size: dec(size),
                notional: dec(notional),
                side: if i % 2 == 0 {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                timestamp: ts(now_ms - ((count - i) as i64) * 1_000),
            }
        })
        .collect()
}

pub fn event_selection(event: &PredictionEventRef) -> InstrumentSelection {
    InstrumentSelection::new(ListingKey::new(event.route.clone(), event.event_id.clone()))
}

pub fn mount_single_pane(
    config: InstrumentTabsConfig<PredictionMarketTabConfig>,
    hub: Arc<MockPredictionHub>,
    clock: Arc<ManualPredictionClock>,
    translator: Option<Arc<MockTranslator>>,
    audio: Option<Arc<AudioHub>>,
    size: LogicalSize,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register prediction market widget");
    let encoded = VersionedWidgetConfig::encode(&config).expect("encode config");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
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
            name: SmolStr::new_static("PM"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_clone = Arc::clone(&hub);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        size,
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.venue_states.sync_from_directory(hub_clone.as_ref());
            services.insert::<dyn PredictionClock>(clock as Arc<dyn PredictionClock>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_clone) as Arc<dyn MarketDataSource>,
            );
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_clone) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(hub_clone as Arc<dyn VenueDirectory>);
            if let Some(tr) = translator {
                services
                    .insert::<dyn LocalTranslationService>(tr as Arc<dyn LocalTranslationService>);
            }
            if let Some(aud) = audio {
                services.insert::<AudioHub>(aud);
            }
        },
    )
}

pub fn mount_follow_pair(
    left_cfg: InstrumentTabsConfig<PredictionMarketTabConfig>,
    right_cfg: InstrumentTabsConfig<PredictionMarketTabConfig>,
    hub: Arc<MockPredictionHub>,
    clock: Arc<ManualPredictionClock>,
) -> (WidgetHarness, PaneId, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register prediction market widget");
    let left_id = PaneId::generate();
    let right_id = PaneId::generate();
    let left_pane = PaneSpec {
        id: left_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(VersionedWidgetConfig::encode(&left_cfg).expect("encode left")),
        },
        follow_group: Some(FollowGroup::GROUP_1),
    };
    let right_pane = PaneSpec {
        id: right_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(VersionedWidgetConfig::encode(&right_cfg).expect("encode right")),
        },
        follow_group: Some(FollowGroup::GROUP_1),
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PM-Follow"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane { pane: left_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: right_pane }),
            },
        }],
        widget_defaults: Default::default(),
    };
    let hub_clone = Arc::clone(&hub);
    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.venue_states.sync_from_directory(hub_clone.as_ref());
            services.insert::<dyn PredictionClock>(clock as Arc<dyn PredictionClock>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_clone) as Arc<dyn MarketDataSource>,
            );
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_clone) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(hub_clone as Arc<dyn VenueDirectory>);
        },
    );
    (harness, left_id, right_id)
}

pub fn pm_widget<'a>(h: &'a WidgetHarness, pane: &PaneId) -> &'a PredictionMarketWidget {
    h.manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(pane)
        .expect("prediction market widget mounted")
}

pub fn wait_scanner_ready(h: &mut WidgetHarness, min_rows: usize) {
    h.pump_until(Duration::from_secs(3), |harness| {
        pm_widget(harness, &harness.primary_pane)
            .scanner()
            .visible_len()
            >= min_rows
    });
    h.pump_until_idle(30);
}

pub fn wait_monitor_ready(h: &mut WidgetHarness) {
    h.pump_until(Duration::from_secs(3), |harness| {
        let w = pm_widget(harness, &harness.primary_pane);
        w.event_detail().is_some() && !w.series().visible_legs().is_empty() && w.viewport().has_data
    });
    h.pump_until_idle(30);
}
