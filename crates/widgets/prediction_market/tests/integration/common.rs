use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute, SoundCueId},
};
use data_core::{
    decimal::{Decimal, parse_decimal},
    download::{BoxFuture, LocalTranslator},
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
use platform_audio::api::MemoryAudioBackend;
use smol_str::SmolStr;
use ui::{
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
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
    config::PredictionMarketTabConfig,
    widget::{PredictionMarketWidget, WIDGET_SOUND_CUES},
};

pub fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

pub fn polymarket_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT)
}

pub fn make_event_ref(event_id: &str) -> PredictionEventRef {
    PredictionEventRef {
        route: polymarket_route(),
        event_id: SmolStr::new(event_id),
    }
}

pub fn make_selection(event_id: &str) -> InstrumentSelection {
    InstrumentSelection::new(ListingKey::new(polymarket_route(), SmolStr::new(event_id)))
}

pub fn make_multi_outcome_event(event_id: &str, count: usize) -> PredictionEventDetail {
    let ev_ref = make_event_ref(event_id);
    let mut markets = Vec::with_capacity(count);
    let base_prob = (0.96 / (count.max(1) as f64)).clamp(0.02, 0.90);
    for i in 0..count {
        let m_id = SmolStr::from(format!("mkt-{i}"));
        let m_ref = PredictionMarketRef {
            event: ev_ref.clone(),
            market_id: m_id,
        };
        let yes_leg = PredictionLegRef {
            market: m_ref.clone(),
            leg_id: SmolStr::from(format!("yes-{i}")),
        };
        let no_leg = PredictionLegRef {
            market: m_ref.clone(),
            leg_id: SmolStr::from(format!("no-{i}")),
        };
        let p_yes = (base_prob + (i as f64) * 0.004).clamp(0.01, 0.95);
        let p_no = (1.0 - p_yes).clamp(0.01, 0.99);
        markets.push(PredictionMarket {
            market: m_ref,
            label: SmolStr::from(format!("Outcome {i}")),
            group_key: SmolStr::new_static("main"),
            group_label: SmolStr::new_static("Main"),
            open: true,
            status: PredictionMarketStatus::Open,
            resolved_outcome: None,
            headline: i == 0,
            volume: Some(dec(50_000.0 + (i as f64) * 1_500.0)),
            volume_24h: Some(dec(12_000.0 + (i as f64) * 400.0)),
            liquidity: Some(dec(8_500.0 + (i as f64) * 200.0)),
            end_time: Some(UnixMillis::new(1_900_000_000_000).unwrap()),
            description: Some(SmolStr::new_static(
                "Resolves Yes if condition is satisfied.",
            )),
            condition_id: Some(SmolStr::from(format!("cond-{i}"))),
            legs: vec![
                PredictionLeg {
                    leg: yes_leg.clone(),
                    label: SmolStr::new_static("Yes"),
                    probability: Some(dec(p_yes)),
                },
                PredictionLeg {
                    leg: no_leg,
                    label: SmolStr::new_static("No"),
                    probability: Some(dec(p_no)),
                },
            ],
            default_leg: Some(yes_leg),
        });
    }
    PredictionEventDetail {
        event: ev_ref,
        title: SmolStr::from(format!("Mock Event {event_id}")),
        description: Some(SmolStr::new_static("Official resolution rules body.")),
        resolution_source: Some(SmolStr::new_static("Official Wire")),
        mutually_exclusive: Some(count > 1),
        volume: Some(dec(850_000.0)),
        volume_24h: Some(dec(120_000.0)),
        liquidity: Some(dec(95_000.0)),
        end_time: Some(UnixMillis::new(1_900_000_000_000).unwrap()),
        markets,
    }
}

pub fn make_series_for_legs(
    legs: &[PredictionLegRef],
    points_per_leg: usize,
    start_ms: i64,
    step_ms: i64,
) -> Vec<PredictionSeries> {
    legs.iter()
        .enumerate()
        .map(|(idx, leg)| {
            let mut pts = Vec::with_capacity(points_per_leg);
            let base = 0.20 + (idx as f64 % 8.0) * 0.08;
            for i in 0..points_per_leg {
                let p = (base + ((i as f64) * 0.15 + idx as f64).sin() * 0.09).clamp(0.02, 0.98);
                pts.push(PredictionPricePoint {
                    timestamp: UnixMillis::new(start_ms + (i as i64) * step_ms).unwrap(),
                    probability: dec(p),
                });
            }
            PredictionSeries {
                leg: leg.clone(),
                points: pts,
            }
        })
        .collect()
}

pub fn make_book(leg: PredictionLegRef, levels: usize) -> PredictionOrderBook {
    let mut bids = Vec::with_capacity(levels);
    let mut asks = Vec::with_capacity(levels);
    for i in 0..levels {
        let bp = (0.49 - (i as f64) * 0.005).clamp(0.01, 0.49);
        let ap = (0.51 + (i as f64) * 0.005).clamp(0.51, 0.99);
        bids.push(OrderBookLevel {
            price: dec(bp),
            quantity: dec(100.0 + (i as f64) * 25.0),
        });
        asks.push(OrderBookLevel {
            price: dec(ap),
            quantity: dec(120.0 + (i as f64) * 20.0),
        });
    }
    PredictionOrderBook {
        leg,
        tick_size: dec(0.001),
        bids,
        asks,
        last_trade_price: Some(dec(0.50)),
        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
    }
}

pub fn make_trade(
    id: &str,
    leg: PredictionLegRef,
    price: f64,
    size: f64,
    side: TradeSide,
    ts_ms: i64,
) -> PredictionTrade {
    PredictionTrade {
        trade_id: SmolStr::new(id),
        leg,
        price: dec(price),
        size: dec(size),
        notional: dec(price * size),
        side,
        timestamp: UnixMillis::new(ts_ms).unwrap(),
    }
}

pub struct MockPredictionSource {
    pub event: Mutex<PredictionEventDetail>,
    pub series_requests: Mutex<Vec<Vec<PredictionLegRef>>>,
    pub points_per_leg: AtomicUsize,
    series_producers: Mutex<VecDeque<StreamProducer<Vec<PredictionSeries>>>>,
    book_producers: Mutex<VecDeque<StreamProducer<Vec<PredictionOrderBookUpdate>>>>,
    trade_producers: Mutex<VecDeque<StreamProducer<Vec<PredictionTrade>>>>,
}

impl MockPredictionSource {
    pub fn new(event: PredictionEventDetail, points_per_leg: usize) -> Arc<Self> {
        Arc::new(Self {
            event: Mutex::new(event),
            series_requests: Mutex::new(Vec::new()),
            points_per_leg: AtomicUsize::new(points_per_leg),
            series_producers: Mutex::new(VecDeque::new()),
            book_producers: Mutex::new(VecDeque::new()),
            trade_producers: Mutex::new(VecDeque::new()),
        })
    }

    pub fn push_series_live(&self, batch: Vec<PredictionSeries>) {
        let mut guard = self.series_producers.lock().unwrap();
        guard.retain(|p| !p.is_closed());
        for prod in guard.iter() {
            let _ = prod.try_push(batch.clone());
        }
    }

    pub fn has_live_trade_subscriber(&self) -> bool {
        let mut guard = self.trade_producers.lock().unwrap();
        guard.retain(|p| !p.is_closed());
        !guard.is_empty()
    }

    pub fn push_trades_live(&self, batch: Vec<PredictionTrade>) {
        let mut guard = self.trade_producers.lock().unwrap();
        guard.retain(|p| !p.is_closed());
        for prod in guard.iter() {
            let _ = prod.try_push(batch.clone());
        }
    }
}

impl MarketDataSource for MockPredictionSource {
    fn candles(&self, _query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn subscribe_candles(
        &self,
        _listing: ListingKey,
        _tf: market_model::market::TimeFrame,
        _adj: market_model::market::Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn order_book(
        &self,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async { Err(MarketError::NoOrderBook) })
    }
    fn subscribe_order_book(
        &self,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn trades(
        &self,
        _listing: ListingKey,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn subscribe_trades(
        &self,
        _listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn subscribe_force_orders(
        &self,
        _route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn ticker(&self, _listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn all_tickers(&self, _route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn subscribe_ticker(
        &self,
        _listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async { Err(MarketError::Cancelled) })
    }
    fn open_interest(
        &self,
        _query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn top_trader_account_ratio(
        &self,
        _query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn top_trader_position_ratio(
        &self,
        _query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn long_short_account_ratio(
        &self,
        _query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn taker_volume(
        &self,
        _query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn prediction_events(
        &self,
        _query: PredictionEventsQuery,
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
        _event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        let ev = self.event.lock().unwrap().clone();
        Box::pin(async move { Ok(ev) })
    }
    fn prediction_series(
        &self,
        _event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        _range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.series_requests.lock().unwrap().push(legs.clone());
        let n = self.points_per_leg.load(Ordering::Acquire);
        let res = make_series_for_legs(&legs, n, 1_700_000_000_000, 60_000);
        Box::pin(async move { Ok(res) })
    }
    fn subscribe_prediction_series(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        let (prod, stream) = data_stream_channel(32);
        self.series_producers.lock().unwrap().push_back(prod);
        Box::pin(async move { Ok(stream) })
    }
    fn prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        let book = make_book(leg, 25);
        Box::pin(async move { Ok(book) })
    }
    fn subscribe_prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        let (prod, stream) = data_stream_channel(32);
        self.book_producers.lock().unwrap().push_back(prod);
        Box::pin(async move { Ok(stream) })
    }
    fn prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        let list = vec![
            make_trade(
                "t-1",
                leg.clone(),
                0.52,
                100.0,
                TradeSide::Buy,
                1_700_000_001_000,
            ),
            make_trade("t-2", leg, 0.49, 2500.0, TradeSide::Sell, 1_700_000_002_000),
        ];
        Box::pin(async move { Ok(list) })
    }
    fn subscribe_prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        let (prod, stream) = data_stream_channel(32);
        self.trade_producers.lock().unwrap().push_back(prod);
        Box::pin(async move { Ok(stream) })
    }
}

pub struct MockTranslator;

impl LocalTranslator for MockTranslator {
    fn is_build_supported(&self) -> bool {
        true
    }
    fn is_model_loaded(&self) -> bool {
        true
    }
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        Box::pin(async move {
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[{target_language}] {v}")))
                .collect())
        })
    }
}

pub fn make_recording_audio_hub() -> Arc<AudioHub> {
    let cues: Vec<(SoundCueId, CueRoute)> = WIDGET_SOUND_CUES
        .iter()
        .map(|desc| {
            (
                desc.cue_id,
                CueRoute {
                    preset_idx: preset_index(desc.default_preset).expect("valid preset"),
                    priority: desc.priority,
                },
            )
        })
        .collect();
    Arc::new(
        AudioHub::new(
            Arc::new(MemoryAudioBackend::default()),
            cues,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub")
        .with_cue_recording(),
    )
}

pub fn mount_prediction_harness(
    source: Arc<MockPredictionSource>,
    audio: Option<Arc<AudioHub>>,
    tab_cfg: PredictionMarketTabConfig,
    selection: Option<InstrumentSelection>,
    size: (f32, f32),
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register prediction market");
    let config = match selection {
        Some(sel) => InstrumentTabsConfig::single_with_config(Some(sel), tab_cfg),
        None => InstrumentTabsConfig::single_with_config(None, tab_cfg),
    };
    let encoded = VersionedWidgetConfig::encode(&config).expect("encode config");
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
            name: SmolStr::new_static("Test"),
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
        move |_rt, services, host| {
            let src: Arc<dyn MarketDataSource> = source;
            services.insert(src);
            let tr: Arc<dyn LocalTranslator> = Arc::new(MockTranslator);
            services.insert(tr);
            if let Some(hub) = audio {
                services.insert(hub);
            }
            host.venue_states
                .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
        },
    )
}
