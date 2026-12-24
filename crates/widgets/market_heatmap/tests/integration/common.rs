use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
};
use kytrix_model::{
    calendar::{
        CalendarCoverage, CalendarSourceTier, CompiledMarketCalendar,
        MARKET_CALENDAR_SCHEMA_VERSION, MarketCalendarDocument, MarketCalendarEntry,
        MarketCalendarState, MarketGroup, MarketSessionKind, SessionWindow, WeeklySchedule,
    },
    ports::MarketCalendarSource,
};
use market_model::{
    error::MarketError,
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, EquitySnapshot, EquityTradeStatus, ExtendedHoursQuote,
        ForceOrder, LongShortRatioPoint, MarketTrade, OpenInterestPoint, OrderBookSnapshot,
        OrderBookUpdate, PerpMarketSnapshot, StatsQuery, TakerVolumePoint, Ticker, TimeFrame,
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
        HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use parking_lot::{Mutex, RwLock};
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    finance::treemap::{TILE_PAD_X, TILE_PAD_Y},
    headless::{DomDumpNode, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, px},
    text::shaper::TextShaper,
};
use widget::{
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument, decode_or_default,
    },
    registry::WidgetRegistry,
    services::ServiceMap,
};
use widget_market_heatmap::{
    config::MarketHeatmapConfig, model::HeatmapTiming, us_universe::us_equity_route,
    widget::MarketHeatmapWidget,
};

pub const ALL_TICKERS_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

pub const PERP_SNAP_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::PerpSnapshots);

pub const US_EQUITY_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Tickers)
    .with(CapabilityId::BatchEquitySnapshots);

pub const HIP3_SCOPE: &str = "perp-dex/xyz";

pub struct FakeMarketCalendar {
    state: RwLock<Arc<MarketCalendarState>>,
    tx: watch::Sender<Arc<MarketCalendarState>>,
}

impl FakeMarketCalendar {
    fn build_state(generation: u64, session: MarketSessionKind) -> Arc<MarketCalendarState> {
        let day_windows = if session == MarketSessionKind::Closed {
            Vec::new()
        } else {
            vec![SessionWindow {
                kind: session,
                start_min: 0,
                end_min: 1440,
            }]
        };
        let doc = MarketCalendarDocument {
            schema_version: MARKET_CALENDAR_SCHEMA_VERSION,
            generated_at_ms: 1_735_689_600_000,
            coverage: CalendarCoverage {
                from: SmolStr::new_static("2020-01-01"),
                to: SmolStr::new_static("2035-12-31"),
            },
            markets: vec![MarketCalendarEntry {
                mic: SmolStr::new_static("XNAS"),
                group: MarketGroup::Americas,
                timezone: SmolStr::new_static("America/New_York"),
                schedule: WeeklySchedule {
                    mon: day_windows.clone(),
                    tue: day_windows.clone(),
                    wed: day_windows.clone(),
                    thu: day_windows.clone(),
                    fri: day_windows.clone(),
                    sat: day_windows.clone(),
                    sun: day_windows,
                },
                overrides: Vec::new(),
            }],
        };
        let compiled = Arc::new(
            CompiledMarketCalendar::compile(generation, doc).expect("fake XNAS calendar compiles"),
        );
        Arc::new(MarketCalendarState {
            calendar: compiled,
            generation,
            source_tier: CalendarSourceTier::EmbeddedBaseline,
            syncing: false,
            last_synced_at_ms: None,
            last_error: None,
        })
    }

    pub fn always_open() -> Arc<Self> {
        Self::with_session(MarketSessionKind::Open)
    }

    pub fn always_closed() -> Arc<Self> {
        Self::with_session(MarketSessionKind::Closed)
    }

    pub fn with_session(session: MarketSessionKind) -> Arc<Self> {
        let state = Self::build_state(1, session);
        let (tx, _) = watch::channel(Arc::clone(&state));
        Arc::new(Self {
            state: RwLock::new(state),
            tx,
        })
    }
}

impl MarketCalendarSource for FakeMarketCalendar {
    fn current(&self) -> Arc<MarketCalendarState> {
        Arc::clone(&self.state.read())
    }

    fn subscribe(&self) -> watch::Receiver<Arc<MarketCalendarState>> {
        self.tx.subscribe()
    }

    fn refresh_now(&self) {}
}

pub struct FakeHeatmapRig {
    pub hub: InMemoryMarketHub,
    pub binance_spot: VenueRoute,
    pub binance_perp: VenueRoute,
    pub okx_spot: VenueRoute,
    pub okx_swap: VenueRoute,
    pub hl_spot: VenueRoute,
    pub hl_perp: VenueRoute,
    pub hl_hip3: VenueRoute,
    pub longbridge_us: VenueRoute,
    pub scopes: Mutex<Vec<ScopeDescriptor>>,
    pub listings: Mutex<Vec<ListingInfo>>,
    pub spot_answers: Arc<Mutex<AHashMap<VenueRoute, Result<Vec<Ticker>, MarketError>>>>,
    pub perp_answers:
        Arc<Mutex<AHashMap<VenueRoute, Result<Vec<PerpMarketSnapshot>, MarketError>>>>,
    pub equity_answer: Arc<Mutex<Result<Vec<EquitySnapshot>, MarketError>>>,
    pub spot_fetch_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>>,
    pub perp_fetch_counts: Arc<Mutex<AHashMap<VenueRoute, usize>>>,
    pub equity_fetch_count: Arc<AtomicUsize>,
    pub equity_last_keys: Arc<Mutex<Vec<ListingKey>>>,
}

impl FakeHeatmapRig {
    pub fn new() -> Self {
        Self {
            hub: InMemoryMarketHub::new(),
            binance_spot: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            binance_perp: VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            okx_spot: VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            okx_swap: VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            hl_spot: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
            hl_perp: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            hl_hip3: VenueRoute::new_static(VenueId::Hyperliquid, HIP3_SCOPE),
            longbridge_us: us_equity_route(),
            scopes: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            spot_answers: Arc::new(Mutex::new(AHashMap::new())),
            perp_answers: Arc::new(Mutex::new(AHashMap::new())),
            equity_answer: Arc::new(Mutex::new(Ok(Vec::new()))),
            spot_fetch_counts: Arc::new(Mutex::new(AHashMap::new())),
            perp_fetch_counts: Arc::new(Mutex::new(AHashMap::new())),
            equity_fetch_count: Arc::new(AtomicUsize::new(0)),
            equity_last_keys: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn upsert_venue(
        &self,
        venue: VenueId,
        new_scopes: Vec<ScopeDescriptor>,
        new_listings: Vec<ListingInfo>,
    ) {
        let mut scopes = self.scopes.lock();
        scopes.retain(|s| s.route.venue != venue);
        scopes.extend(new_scopes);
        let mut listings = self.listings.lock();
        listings.retain(|l| l.key.route.venue != venue);
        listings.extend(new_listings);
        self.hub.set_catalog(scopes.clone(), listings.clone());
    }

    pub fn load_binance(&self, spot_entries: Vec<ListingInfo>, perp_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(perp_entries);
        self.upsert_venue(
            VenueId::Binance,
            vec![
                ScopeDescriptor {
                    route: self.binance_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.binance_perp.clone(),
                    capabilities: PERP_SNAP_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    pub fn load_okx(&self, spot_entries: Vec<ListingInfo>, swap_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(swap_entries);
        self.upsert_venue(
            VenueId::Okx,
            vec![
                ScopeDescriptor {
                    route: self.okx_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.okx_swap.clone(),
                    capabilities: PERP_SNAP_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    pub fn load_hyperliquid(&self, spot_entries: Vec<ListingInfo>, perp_entries: Vec<ListingInfo>) {
        let mut combined = spot_entries;
        combined.extend(perp_entries);
        self.upsert_venue(
            VenueId::Hyperliquid,
            vec![
                ScopeDescriptor {
                    route: self.hl_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.hl_perp.clone(),
                    capabilities: PERP_SNAP_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    pub fn load_hyperliquid_with_hip3(
        &self,
        spot_entries: Vec<ListingInfo>,
        perp_entries: Vec<ListingInfo>,
        hip3_entries: Vec<ListingInfo>,
    ) {
        let mut combined = spot_entries;
        combined.extend(perp_entries);
        combined.extend(hip3_entries);
        self.upsert_venue(
            VenueId::Hyperliquid,
            vec![
                ScopeDescriptor {
                    route: self.hl_spot.clone(),
                    capabilities: ALL_TICKERS_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.hl_perp.clone(),
                    capabilities: PERP_SNAP_CAPS,
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: self.hl_hip3.clone(),
                    capabilities: PERP_SNAP_CAPS,
                    has_catalog: true,
                },
            ],
            combined,
        );
    }

    pub fn load_longbridge(&self, equity_entries: Vec<ListingInfo>) {
        self.upsert_venue(
            VenueId::Longbridge,
            vec![ScopeDescriptor {
                route: self.longbridge_us.clone(),
                capabilities: US_EQUITY_CAPS,
                has_catalog: true,
            }],
            equity_entries,
        );
    }

    pub fn set_spot_tickers(&self, route: VenueRoute, tickers: Vec<Ticker>) {
        self.spot_answers.lock().insert(route, Ok(tickers));
    }

    pub fn set_perp_snapshots(&self, route: VenueRoute, snaps: Vec<PerpMarketSnapshot>) {
        self.perp_answers.lock().insert(route, Ok(snaps));
    }

    pub fn set_equity_snapshots(&self, snaps: Vec<EquitySnapshot>) {
        *self.equity_answer.lock() = Ok(snaps);
    }

    pub fn total_spot_fetches(&self) -> usize {
        self.spot_fetch_counts.lock().values().sum()
    }

    pub fn total_perp_fetches(&self) -> usize {
        self.perp_fetch_counts.lock().values().sum()
    }

    pub fn perp_fetches(&self, route: &VenueRoute) -> usize {
        self.perp_fetch_counts
            .lock()
            .get(route)
            .copied()
            .unwrap_or(0)
    }

    pub fn equity_fetches(&self) -> usize {
        self.equity_fetch_count.load(Ordering::Acquire)
    }

    pub fn total_all_fetches(&self) -> usize {
        self.total_spot_fetches() + self.total_perp_fetches() + self.equity_fetches()
    }
}

impl CatalogReader for FakeHeatmapRig {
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

impl MarketDataSource for FakeHeatmapRig {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.hub.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.hub.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.hub.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.hub.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.hub.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.hub.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.hub.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.hub.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        *self
            .spot_fetch_counts
            .lock()
            .entry(route.clone())
            .or_insert(0) += 1;
        let res = self
            .spot_answers
            .lock()
            .get(&route)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn all_perp_snapshots(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        *self
            .perp_fetch_counts
            .lock()
            .entry(route.clone())
            .or_insert(0) += 1;
        let res = self
            .perp_answers
            .lock()
            .get(&route)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn batch_equity_snapshots(
        &self,
        listings: Vec<ListingKey>,
    ) -> BoxFuture<'_, Result<Vec<EquitySnapshot>, MarketError>> {
        self.equity_fetch_count.fetch_add(1, Ordering::AcqRel);
        *self.equity_last_keys.lock() = listings.clone();
        let res = self.equity_answer.lock().clone();
        Box::pin(async move {
            let wanted: ahash::AHashSet<ListingKey> = listings.into_iter().collect();
            res.map(|items| {
                items
                    .into_iter()
                    .filter(|item| wanted.contains(&item.listing))
                    .collect()
            })
        })
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.hub.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.hub.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.hub.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.hub.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.hub.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.hub.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.hub.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.hub.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.hub.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.hub.subscribe_prediction_order_book(event, legs, leg)
    }

    fn prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        self.hub.prediction_trades(event, legs, leg, limit)
    }

    fn subscribe_prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        self.hub.subscribe_prediction_trades(event, legs, leg)
    }
}

pub fn register_rig(services: &ServiceMap, rig: &Arc<FakeHeatmapRig>) {
    services.insert::<dyn CatalogReader>(Arc::clone(rig) as Arc<dyn CatalogReader>);
    services.insert::<dyn MarketDataSource>(Arc::clone(rig) as Arc<dyn MarketDataSource>);
}

pub fn spot_entry(route: &VenueRoute, base: &str, quote: &str, native: &str) -> ListingInfo {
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
        native_symbol: SmolStr::new(native),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 3),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: ALL_TICKERS_CAPS,
    }
}

pub fn perp_entry(
    route: &VenueRoute,
    base: &str,
    quote: &str,
    settle: &str,
    native: &str,
) -> ListingInfo {
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(settle),
    };
    ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(native),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 3),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: PERP_SNAP_CAPS,
    }
}

pub fn us_equity_entry(symbol: &str) -> ListingInfo {
    let route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let instrument = Instrument::Spot {
        base: SmolStr::new(symbol),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::from(format!("{symbol}.US")),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::ONE,
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: US_EQUITY_CAPS,
    }
}

pub fn make_ticker(key: ListingKey, open: &str, last: &str, quote_volume: &str) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id: Some(1),
        open: parse_decimal(open).expect("open"),
        high: None,
        low: None,
        last: parse_decimal(last).expect("last"),
        volume: Decimal::ZERO,
        quote_volume: Some(parse_decimal(quote_volume).expect("quote_volume")),
        mark_price: None,
        index_price: None,
    }
}

pub fn make_ticker_dec(
    key: ListingKey,
    monotonic_id: Option<i64>,
    open: Decimal,
    last: Decimal,
    quote_volume: Option<Decimal>,
) -> Ticker {
    Ticker {
        listing: key,
        timestamp: UnixMillis::ZERO,
        monotonic_id,
        open,
        high: None,
        low: None,
        last,
        volume: Decimal::ZERO,
        quote_volume,
        mark_price: None,
        index_price: None,
    }
}

pub fn make_perp_snap(
    key: ListingKey,
    open: &str,
    last: &str,
    quote_vol: Option<&str>,
    oi_notional: Option<&str>,
    funding_rate: Option<&str>,
    interval_hours: Option<u8>,
) -> PerpMarketSnapshot {
    let last_dec = parse_decimal(last).expect("last");
    PerpMarketSnapshot {
        listing: key,
        timestamp: UnixMillis::ZERO,
        open: parse_decimal(open).expect("open"),
        high: None,
        low: None,
        last: last_dec,
        volume: Decimal::from(100),
        quote_volume: quote_vol.map(|s| parse_decimal(s).expect("qvol")),
        mark_price: Some(last_dec),
        index_price: Some(last_dec),
        funding_rate: funding_rate.map(|s| parse_decimal(s).expect("funding")),
        funding_interval_hours: interval_hours,
        next_funding_time: None,
        open_interest: None,
        open_interest_notional: oi_notional.map(|s| parse_decimal(s).expect("oi")),
    }
}

pub fn make_equity_snap(
    symbol: &str,
    last: &str,
    prev_close: &str,
    turnover: &str,
    market_cap: Option<&str>,
    volume_ratio: Option<&str>,
) -> EquitySnapshot {
    let entry = us_equity_entry(symbol);
    EquitySnapshot {
        listing: entry.key,
        timestamp: UnixMillis::new(1_735_689_600_000).expect("ts"),
        last: parse_decimal(last).expect("last"),
        prev_close: Some(parse_decimal(prev_close).expect("prev_close")),
        open: Some(parse_decimal(prev_close).expect("open")),
        high: None,
        low: None,
        volume: Decimal::from(10_000_000),
        turnover: Some(parse_decimal(turnover).expect("turnover")),
        change_pct: None,
        market_cap: market_cap.map(|s| parse_decimal(s).expect("mcap")),
        volume_ratio: volume_ratio.map(|s| parse_decimal(s).expect("rvol")),
        turnover_rate: None,
        trade_status: EquityTradeStatus::Normal,
        pre_market: None,
        post_market: None,
        overnight: None,
    }
}

pub fn make_ext_quote(ts_ms: i64, last: &str, prev_close: Option<&str>) -> ExtendedHoursQuote {
    ExtendedHoursQuote {
        timestamp: UnixMillis::new(ts_ms).expect("ts"),
        last: parse_decimal(last).expect("last"),
        prev_close: prev_close.map(|s| parse_decimal(s).expect("prev")),
        high: None,
        low: None,
        volume: Decimal::from(100_000),
        turnover: None,
    }
}

pub fn build_multi_market_rig(
    include_hyperliquid: bool,
    include_longbridge: bool,
) -> Arc<FakeHeatmapRig> {
    let rig = Arc::new(FakeHeatmapRig::new());

    let b_btc_u = spot_entry(&rig.binance_spot, "BTC", "USDT", "BTCUSDT");
    let b_btc_c = spot_entry(&rig.binance_spot, "BTC", "USDC", "BTCUSDC");
    let b_eth_u = spot_entry(&rig.binance_spot, "ETH", "USDT", "ETHUSDT");
    let b_sol_u = spot_entry(&rig.binance_spot, "SOL", "USDT", "SOLUSDT");
    let b_doge_u = spot_entry(&rig.binance_spot, "DOGE", "USDT", "DOGEUSDT");
    let b_usdc_u = spot_entry(&rig.binance_spot, "USDC", "USDT", "USDCUSDT");

    let o_btc_u = spot_entry(&rig.okx_spot, "BTC", "USDT", "BTC-USDT");
    let o_eth_u = spot_entry(&rig.okx_spot, "ETH", "USDT", "ETH-USDT");
    let o_sol_u = spot_entry(&rig.okx_spot, "SOL", "USDT", "SOL-USDT");
    let o_ada_u = spot_entry(&rig.okx_spot, "ADA", "USDT", "ADA-USDT");

    let h_btc_c = spot_entry(&rig.hl_spot, "BTC", "USDC", "BTCUSDC");
    let h_hype_c = spot_entry(&rig.hl_spot, "HYPE", "USDC", "HYPEUSDC");

    rig.set_spot_tickers(
        rig.binance_spot.clone(),
        vec![
            make_ticker(b_btc_u.key.clone(), "100", "105", "500000000"),
            make_ticker(b_btc_c.key.clone(), "100", "105", "100000000"),
            make_ticker(b_eth_u.key.clone(), "100", "96", "300000000"),
            make_ticker(b_sol_u.key.clone(), "100", "108", "180000000"),
            make_ticker(b_doge_u.key.clone(), "100", "92", "90000000"),
            make_ticker(b_usdc_u.key.clone(), "1", "1", "250000000"),
        ],
    );
    rig.set_spot_tickers(
        rig.okx_spot.clone(),
        vec![
            make_ticker(o_btc_u.key.clone(), "100", "105", "200000000"),
            make_ticker(o_eth_u.key.clone(), "100", "96", "150000000"),
            make_ticker(o_sol_u.key.clone(), "100", "108", "90000000"),
            make_ticker(o_ada_u.key.clone(), "100", "102", "80000000"),
        ],
    );
    rig.set_spot_tickers(
        rig.hl_spot.clone(),
        vec![
            make_ticker(h_btc_c.key.clone(), "100", "105", "80000000"),
            make_ticker(h_hype_c.key.clone(), "100", "112", "120000000"),
        ],
    );

    let bp_btc = perp_entry(&rig.binance_perp, "BTC", "USDT", "USDT", "BTCUSDT");
    let bp_eth = perp_entry(&rig.binance_perp, "ETH", "USDT", "USDT", "ETHUSDT");
    let bp_sol = perp_entry(&rig.binance_perp, "SOL", "USDT", "USDT", "SOLUSDT");

    let op_btc = perp_entry(&rig.okx_swap, "BTC", "USDT", "USDT", "BTC-USDT-SWAP");
    let op_eth = perp_entry(&rig.okx_swap, "ETH", "USDT", "USDT", "ETH-USDT-SWAP");
    let op_xrp = perp_entry(&rig.okx_swap, "XRP", "USDT", "USDT", "XRP-USDT-SWAP");

    let hp_btc = perp_entry(&rig.hl_perp, "BTC", "USD", "USDC", "BTC-PERP");
    let hp_hype = perp_entry(&rig.hl_perp, "HYPE", "USD", "USDC", "HYPE-PERP");
    let hip3_fake = perp_entry(&rig.hl_hip3, "HIP3ONLY", "USD", "USDC", "HIP3ONLY-PERP");

    rig.set_perp_snapshots(
        rig.binance_perp.clone(),
        vec![
            make_perp_snap(
                bp_btc.key.clone(),
                "100",
                "104",
                Some("900000000"),
                Some("400000000"),
                Some("0.0001"),
                Some(8),
            ),
            make_perp_snap(
                bp_eth.key.clone(),
                "100",
                "97",
                Some("600000000"),
                Some("500000000"),
                Some("-0.0002"),
                Some(8),
            ),
            make_perp_snap(
                bp_sol.key.clone(),
                "100",
                "109",
                Some("350000000"),
                Some("180000000"),
                Some("0.0003"),
                Some(4),
            ),
        ],
    );
    rig.set_perp_snapshots(
        rig.okx_swap.clone(),
        vec![
            make_perp_snap(
                op_btc.key.clone(),
                "100",
                "104",
                Some("400000000"),
                Some("200000000"),
                Some("0.0001"),
                Some(8),
            ),
            make_perp_snap(
                op_eth.key.clone(),
                "100",
                "97",
                Some("250000000"),
                Some("350000000"),
                Some("-0.0001"),
                Some(8),
            ),
            make_perp_snap(
                op_xrp.key.clone(),
                "100",
                "103",
                Some("200000000"),
                Some("120000000"),
                Some("0.00005"),
                Some(8),
            ),
        ],
    );
    rig.set_perp_snapshots(
        rig.hl_perp.clone(),
        vec![
            make_perp_snap(
                hp_btc.key.clone(),
                "100",
                "104",
                Some("250000000"),
                Some("150000000"),
                Some("0.00005"),
                Some(1),
            ),
            make_perp_snap(
                hp_hype.key.clone(),
                "100",
                "110",
                Some("180000000"),
                Some("140000000"),
                Some("0.00008"),
                Some(1),
            ),
        ],
    );
    rig.set_perp_snapshots(
        rig.hl_hip3.clone(),
        vec![make_perp_snap(
            hip3_fake.key.clone(),
            "100",
            "120",
            Some("999000000"),
            Some("999000000"),
            Some("0.001"),
            Some(1),
        )],
    );

    let eq_defs = [
        ("AAPL", "210", "204", "12000000000", "3200000000000", "1.45"),
        ("MSFT", "440", "430", "10000000000", "3100000000000", "1.20"),
        ("NVDA", "145", "138", "22000000000", "3500000000000", "2.60"),
        ("JPM", "215", "220", "4000000000", "620000000000", "0.95"),
        ("BAC", "42", "43", "2800000000", "330000000000", "1.10"),
        ("XOM", "118", "115", "3200000000", "510000000000", "1.30"),
        ("CVX", "158", "160", "2100000000", "290000000000", "0.85"),
        ("LLY", "880", "855", "3600000000", "820000000000", "1.75"),
        ("AMZN", "205", "200", "8500000000", "2150000000000", "1.40"),
        ("SPY", "590", "584", "28000000000", "580000000000", "1.25"),
        ("QQQ", "505", "498", "21000000000", "310000000000", "1.60"),
        ("GLD", "248", "245", "3500000000", "75000000000", "1.80"),
    ];
    let mut eq_listings = Vec::with_capacity(eq_defs.len());
    let mut eq_snaps = Vec::with_capacity(eq_defs.len());
    for (sym, last, prev, turn, mcap, rvol) in eq_defs {
        eq_listings.push(us_equity_entry(sym));
        eq_snaps.push(make_equity_snap(
            sym,
            last,
            prev,
            turn,
            Some(mcap),
            Some(rvol),
        ));
    }
    rig.set_equity_snapshots(eq_snaps);

    rig.load_binance(
        vec![b_btc_u, b_btc_c, b_eth_u, b_sol_u, b_doge_u, b_usdc_u],
        vec![bp_btc, bp_eth, bp_sol],
    );
    rig.load_okx(
        vec![o_btc_u, o_eth_u, o_sol_u, o_ada_u],
        vec![op_btc, op_eth, op_xrp],
    );
    if include_hyperliquid {
        rig.load_hyperliquid_with_hip3(
            vec![h_btc_c, h_hype_c],
            vec![hp_btc, hp_hype],
            vec![hip3_fake],
        );
    }
    if include_longbridge {
        rig.load_longbridge(eq_listings);
    }
    rig
}

pub fn make_heatmap_harness(
    rig: Arc<FakeHeatmapRig>,
    calendar: Option<Arc<dyn MarketCalendarSource>>,
    config: MarketHeatmapConfig,
    size: (f32, f32),
    follow_group: Option<FollowGroup>,
    timing: HeatmapTiming,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketHeatmapWidget>()
        .expect("register market_heatmap");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.market_heatmap"),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("MhmTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, _| {
            register_rig(services, &rig);
            if let Some(cal) = calendar {
                services.insert::<dyn MarketCalendarSource>(cal);
            }
            services.insert(Arc::new(timing));
        },
    )
}

pub fn default_test_timing() -> HeatmapTiming {
    HeatmapTiming {
        refresh_interval_override: Some(Duration::from_secs(60)),
        attempt_timeout: Duration::from_secs(5),
    }
}

pub fn treemap_tile_nodes(harness: &WidgetHarness) -> Vec<DomDumpNode> {
    let Some(group) = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap") else {
        return Vec::new();
    };
    let Some(tiles_layer) = harness.window().children(group.id).into_iter().last() else {
        return Vec::new();
    };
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

pub fn treemap_group_header_nodes(harness: &WidgetHarness) -> Vec<DomDumpNode> {
    let Some(group) = find_node_by_a11y(harness.window(), accesskit::Role::Group, "treemap") else {
        return Vec::new();
    };
    let Some(groups_layer) = harness.window().children(group.id).into_iter().next() else {
        return Vec::new();
    };
    let frame_ids: ahash::AHashSet<ui::tree::NodeId> = harness
        .window()
        .children(groups_layer)
        .into_iter()
        .collect();
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.parent.is_some_and(|p| frame_ids.contains(&p))
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .collect()
}

pub fn count_title_truncation_violations(
    harness: &WidgetHarness,
    shaper: &mut TextShaper,
    require_all_tiles_have_title: bool,
) -> u64 {
    let window = harness.window();
    let mut violations = 0u64;
    for tile in treemap_tile_nodes(harness) {
        let children = window.children(tile.id);
        let Some(&title_node) = children.first() else {
            violations += 1;
            continue;
        };
        let geom = window.node_geometry(title_node);
        let title_visible = geom
            .is_some_and(|g| g.world_rect.size.width.0 > 0.5 && g.world_rect.size.height.0 > 0.5);
        if !title_visible {
            if require_all_tiles_have_title {
                violations += 1;
            }
            continue;
        }
        let Some(content) = window.text_content(title_node) else {
            violations += 1;
            continue;
        };
        if content.text.contains('…') || content.text.contains("...") {
            violations += 1;
        }
        let Some(style) = content.style_override.as_ref() else {
            violations += 1;
            continue;
        };
        let shaped = shaper.shape(&content.text, &[], style, None);
        let avail_w = tile.width - 2.0 * TILE_PAD_X;
        let avail_h = tile.height - 2.0 * TILE_PAD_Y;
        if shaped.width > avail_w + 0.5 || shaped.height > avail_h + 0.5 {
            violations += 1;
        }
    }
    violations
}

pub fn right_click(harness: &mut WidgetHarness, x: f32, y: f32) {
    let pos = LogicalPoint::new(px(x), px(y));
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.pump_frames(2, 16.6);
}

pub fn decode_saved_heatmap_config(harness: &WidgetHarness) -> MarketHeatmapConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find_widget(layout: &WorkspaceLayout) -> Option<MarketHeatmapConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.market_heatmap" =>
                {
                    Some(decode_or_default::<MarketHeatmapConfig>(config.clone()))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => {
                find_widget(head).or_else(|| find_widget(tail))
            }
        }
    }
    find_widget(&entry.layout).expect("market_heatmap pane in saved document")
}
