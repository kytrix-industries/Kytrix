use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use kytrix_model::{
    domains::{
        CalendarDate, CryptoFearAndGreedSeries, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot,
    },
    memory::InMemoryKytrixHub,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint,
        Ticker, TimeFrame,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, LONGBRIDGE_US, OKX_SPOT, VenueId, VenueMask,
        VenueRoute,
    },
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use ui::runtime::types::Dispatcher;

use crate::{
    analytics::MS_PER_DAY,
    config::{FearAndGreedConfig, SentimentMarket},
    model::FearAndGreedError,
    service::*,
};

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn entitled(enabled: bool) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: enabled,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

fn spot_listing(route: VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    ListingInfo {
        key: ListingKey::new(route, symbol),
        instrument: Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
        status: ListingStatus::Trading,
        description: Some(SmolStr::new(format!("{base}/{quote}"))),
        native_symbol: SmolStr::new(symbol),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
    }
}

fn day_candle(day: i32, close: i64) -> Candle {
    Candle {
        open_time: UnixMillis::new(i64::from(day) * MS_PER_DAY).expect("ts"),
        open: Decimal::new(close, 0),
        high: Decimal::new(close, 0),
        low: Decimal::new(close, 0),
        close: Decimal::new(close, 0),
        volume: Decimal::ONE,
        quote_volume: Decimal::ZERO,
        is_closed: true,
    }
}

#[test]
fn aligned_price_cache_lru_and_generation_invalidation() {
    let mut cache = AlignedPriceCache::default();
    assert!(cache.is_empty());

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let epoch_days: Vec<i32> = (20_400..=20_500).collect();
    for idx in 0..=PRICE_CACHE_CAPACITY {
        let sym = format!("SYM{idx}-USDT");
        let listing = ListingKey::new(route.clone(), sym.as_str());
        let page = vec![day_candle(20_490, 100), day_candle(20_500, 110)];
        let aligned = cache.merge_page(
            SentimentMarket::Crypto,
            &listing,
            1,
            &epoch_days,
            &page,
            false,
        );
        assert_eq!(aligned.earliest_candle_day, Some(20_490));
        if idx == 1 {
            let first = ListingKey::new(route.clone(), "SYM0-USDT");
            assert!(matches!(
                cache.lookup(
                    SentimentMarket::Crypto,
                    &first,
                    1,
                    epoch_days.len(),
                    20_500,
                    20_495
                ),
                PriceCacheLookup::FullHit(_)
            ));
            assert!(matches!(
                cache.lookup(SentimentMarket::Crypto, &first, 1, epoch_days.len(), 20_500, 20_400),
                PriceCacheLookup::PartialHit {
                    earliest_open_time_ms: Some(ms),
                    ..
                } if ms == 20_490 * MS_PER_DAY
            ));
        }
    }

    assert_eq!(cache.len(), PRICE_CACHE_CAPACITY);
    let promoted = ListingKey::new(route.clone(), "SYM0-USDT");
    assert!(matches!(
        cache.lookup(
            SentimentMarket::Crypto,
            &promoted,
            1,
            epoch_days.len(),
            20_500,
            20_490
        ),
        PriceCacheLookup::FullHit(_)
    ));
    let evicted = ListingKey::new(route, "SYM1-USDT");
    assert!(matches!(
        cache.lookup(
            SentimentMarket::Crypto,
            &evicted,
            1,
            epoch_days.len(),
            20_500,
            20_490
        ),
        PriceCacheLookup::Miss
    ));

    let older_page = vec![day_candle(20_450, 95)];
    let _ = cache.merge_page(
        SentimentMarket::Crypto,
        &promoted,
        1,
        &epoch_days,
        &older_page,
        true,
    );
    assert!(matches!(
        cache.lookup(
            SentimentMarket::Crypto,
            &promoted,
            1,
            epoch_days.len(),
            20_500,
            20_000
        ),
        PriceCacheLookup::FullHit(_)
    ));

    cache.retain_catalog_generation(2);
    assert!(cache.is_empty());
}

#[test]
fn overlay_listing_resolution_covers_all_states_and_cross_market() {
    let hub = Arc::new(InMemoryMarketHub::new());
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let btc_usdc = spot_listing(binance_spot.clone(), "BTC", "USDC", "BTC/USDC");
    let btc_usdt = spot_listing(binance_spot.clone(), "BTC", "USDT", "BTC/USDT");
    let eth_usdt = spot_listing(binance_spot.clone(), "ETH", "USDT", "ETH/USDT");
    let okx_btc = spot_listing(okx_spot, "BTC", "USDT", "BTC/USDT");
    let spy = spot_listing(lb_us.clone(), "SPY", "USD", "SPY/USD");
    let spy_alt = spot_listing(lb_us.clone(), "SPY", "USD", "SPY/USD#ALT");
    let mut no_candles = spot_listing(binance_spot, "SOL", "USDT", "SOL/USDT");
    no_candles.capabilities = CapabilitySet::EMPTY;
    let mut expired = spot_listing(lb_us, "QQQ", "USD", "QQQ/USD");
    expired.status = ListingStatus::Expired;

    let catalog_gen = hub.set_catalog(
        Vec::new(),
        vec![
            eth_usdt.clone(),
            btc_usdc,
            btc_usdt.clone(),
            okx_btc.clone(),
            spy.clone(),
            no_candles.clone(),
            expired.clone(),
        ],
    );
    let reader: Arc<dyn CatalogReader> = hub.clone();
    assert_eq!(catalog_generation_of(Some(&reader)), catalog_gen);
    assert_eq!(catalog_generation_of(None), 0);

    let lookup = |v: VenueId| (hub.venue_state(v), hub.needs_credentials(v));

    hub.state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, None, lookup),
        OverlayResolution::NeedsConnect(VenueId::Binance)
    );
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::NeedsCredentials(VenueId::Longbridge)
    );

    hub.state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, false);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::NeedsConnect(VenueId::Longbridge)
    );

    hub.set_venue_state(VenueId::Okx, VenueLoadState::Loading);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, None, lookup),
        OverlayResolution::Connecting(VenueId::Okx)
    );

    hub.set_venue_state(VenueId::Longbridge, VenueLoadState::Loading);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::Connecting(VenueId::Longbridge)
    );

    hub.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    hub.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    let catalog = hub.snapshot();

    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, Some(&catalog), lookup),
        OverlayResolution::Ready(btc_usdt.key.clone())
    );
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, Some(&catalog), lookup),
        OverlayResolution::Ready(spy.key.clone())
    );

    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&spy.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Ready(spy.key.clone())
    );
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::UsStocks,
            Some(&eth_usdt.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Ready(eth_usdt.key.clone())
    );

    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&no_candles.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Unavailable
    );
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::UsStocks,
            Some(&expired.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Unavailable
    );

    hub.set_venue_state(VenueId::Okx, VenueLoadState::Unloaded);
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&okx_btc.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::NeedsConnect(VenueId::Okx)
    );
    hub.set_venue_state(VenueId::Okx, VenueLoadState::Loading);
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&okx_btc.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Connecting(VenueId::Okx)
    );

    hub.set_venue_state(
        VenueId::Longbridge,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    hub.state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::UsStocks,
            Some(&spy.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::NeedsCredentials(VenueId::Longbridge)
    );

    hub.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    hub.set_catalog(Vec::new(), vec![spy_alt.clone()]);
    let alt_catalog = hub.snapshot();
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, Some(&alt_catalog), lookup),
        OverlayResolution::Ready(spy_alt.key)
    );
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::Unavailable
    );

    hub.set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    hub.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, Some(&alt_catalog), lookup),
        OverlayResolution::Unavailable
    );

    assert!(!format_listing_key(&btc_usdt.key).is_empty());

    let mut cfg = FearAndGreedConfig::default();
    assert_eq!(referenced_overlay_venues(&cfg), VenueMask::EMPTY);

    cfg.show_price_overlay = true;
    assert_eq!(
        referenced_overlay_venues(&cfg),
        VenueMask::single(VenueId::Binance)
    );

    cfg.active_market = SentimentMarket::UsStocks;
    assert_eq!(
        referenced_overlay_venues(&cfg),
        VenueMask::single(VenueId::Longbridge)
    );

    cfg.set_overlay_symbol(SentimentMarket::UsStocks, Some(okx_btc.key));
    assert_eq!(
        referenced_overlay_venues(&cfg),
        VenueMask::single(VenueId::Okx)
    );
}

#[test]
fn stream_service_and_price_overlay_service_deliver_events() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let kytrix = Arc::new(InMemoryKytrixHub::new());
        kytrix.set_entitlements(Some(entitled(false)));
        let ts = UnixMillis::new(1_780_000_000_000).expect("ts");
        kytrix.state.write().fear_and_greed = Ok(Some(ModelFearAndGreedSnapshot {
            crypto: Some(CryptoFearAndGreedSeries {
                current_score_bps: 6500,
                history: vec![FearAndGreedHistoryPoint {
                    date: CalendarDate {
                        year: 2026,
                        month: 5,
                        day: 1,
                    },
                    score_bps: 6500,
                }],
                updated_at_ms: ts,
            }),
            us_stocks: None,
            updated_at_ms: ts,
        }));

        let mut stream_svc =
            FearAndGreedStreamService::new(kytrix.clone(), handle.clone(), Dispatcher::new());
        stream_svc.start();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_denied = false;
        while Instant::now() < deadline && !saw_denied {
            for ev in stream_svc.drain_events() {
                if matches!(
                    ev,
                    FearAndGreedStreamEvent::Failed(FearAndGreedError::EntitlementRequired)
                ) {
                    saw_denied = true;
                }
            }
            if !saw_denied {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_denied);

        kytrix.set_entitlements(Some(entitled(true)));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_loaded = false;
        while Instant::now() < deadline && !saw_loaded {
            for ev in stream_svc.drain_events() {
                if matches!(ev, FearAndGreedStreamEvent::Loaded(_)) {
                    saw_loaded = true;
                }
            }
            if !saw_loaded {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_loaded);
        stream_svc.shutdown();

        let market = Arc::new(InMemoryMarketHub::new());
        let listing = ListingKey::new(
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            "BTCUSDT",
        );
        market.state.write().candles.insert(
            listing.clone(),
            Ok(vec![Candle {
                open_time: UnixMillis::new(20_500 * MS_PER_DAY).expect("ts"),
                open: Decimal::new(90_000, 0),
                high: Decimal::new(91_000, 0),
                low: Decimal::new(89_000, 0),
                close: Decimal::new(90_500, 0),
                volume: Decimal::ONE,
                quote_volume: Decimal::ZERO,
                is_closed: true,
            }]),
        );

        let mut price_svc = PriceOverlayService::new(market.clone(), handle, Dispatcher::new());
        let req_gen = price_svc.fetch_candles_range(
            SentimentMarket::Crypto,
            listing.clone(),
            1,
            20_500,
            20_502 * MS_PER_DAY,
        );
        assert_eq!(price_svc.active_generation(), req_gen);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut total_candles = 0_usize;
        let mut saw_done = false;
        while Instant::now() < deadline && !saw_done {
            for ev in price_svc.drain_events() {
                if let PriceOverlayEvent::Page {
                    request_gen,
                    candles,
                    done,
                    exhausted,
                    ..
                } = ev
                {
                    assert_eq!(request_gen, req_gen);
                    total_candles += candles.len();
                    if done {
                        assert_eq!(total_candles, 1);
                        assert!(exhausted);
                        saw_done = true;
                    }
                }
            }
            if !saw_done {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_done);

        market.state.write().candles.insert(
            listing.clone(),
            Err(MarketError::VenueNotLoaded(VenueId::Binance)),
        );
        let err_gen = price_svc.fetch_candles_range(
            SentimentMarket::Crypto,
            listing,
            1,
            20_500,
            20_502 * MS_PER_DAY,
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_fail = false;
        while Instant::now() < deadline && !saw_fail {
            for ev in price_svc.drain_events() {
                if let PriceOverlayEvent::Failed {
                    request_gen, error, ..
                } = ev
                {
                    assert_eq!(request_gen, err_gen);
                    assert_eq!(error, MarketError::VenueNotLoaded(VenueId::Binance));
                    saw_fail = true;
                }
            }
            if !saw_fail {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_fail);
        price_svc.shutdown();
    });
}

#[derive(Clone)]
enum MockListingBehavior {
    Paginated {
        candles: Vec<Candle>,
        page_size: usize,
        fail_after_pages: Option<usize>,
        delay: Duration,
    },
    NonAdvancing {
        candle: Candle,
    },
}

struct MockPaginatedState {
    behaviors: HashMap<ListingKey, MockListingBehavior>,
    call_counts: HashMap<ListingKey, usize>,
    queries: Vec<CandleQuery>,
}

struct MockPaginatedMarketData {
    inner: InMemoryMarketHub,
    state: Mutex<MockPaginatedState>,
}

impl MockPaginatedMarketData {
    fn new() -> Self {
        Self {
            inner: InMemoryMarketHub::new(),
            state: Mutex::new(MockPaginatedState {
                behaviors: HashMap::new(),
                call_counts: HashMap::new(),
                queries: Vec::new(),
            }),
        }
    }

    fn set_behavior(&self, listing: ListingKey, behavior: MockListingBehavior) {
        let mut guard = self.state.lock().expect("mock lock");
        guard.behaviors.insert(listing.clone(), behavior);
        guard.call_counts.insert(listing, 0);
    }

    fn recorded_queries(&self) -> Vec<CandleQuery> {
        self.state.lock().expect("mock lock").queries.clone()
    }
}

impl MarketDataSource for MockPaginatedMarketData {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        let (behavior, call_idx) = {
            let mut guard = self.state.lock().expect("mock lock");
            guard.queries.push(query.clone());
            let count = guard.call_counts.entry(query.listing.clone()).or_insert(0);
            let idx = *count;
            *count += 1;
            let behavior = guard.behaviors.get(&query.listing).cloned();
            (behavior, idx)
        };
        Box::pin(async move {
            let Some(behavior) = behavior else {
                return Ok(Vec::new());
            };
            match behavior {
                MockListingBehavior::Paginated {
                    candles,
                    page_size,
                    fail_after_pages,
                    delay,
                } => {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    if let Some(fail_at) = fail_after_pages
                        && call_idx >= fail_at
                    {
                        return Err(MarketError::Timeout);
                    }
                    let end_ms = query.end.map_or(i64::MAX, |ts| ts.as_i64());
                    let mut eligible: Vec<Candle> = candles
                        .into_iter()
                        .filter(|c| c.open_time.as_i64() <= end_ms)
                        .collect();
                    eligible.sort_by_key(|c| c.open_time);
                    let start = eligible.len().saturating_sub(page_size.max(1));
                    Ok(eligible[start..].to_vec())
                }
                MockListingBehavior::NonAdvancing { candle } => Ok(vec![candle]),
            }
        })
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
        self.inner.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.inner.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.inner.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.inner.subscribe_prediction_order_book(event, legs, leg)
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
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        self.inner.subscribe_prediction_trades(event, legs, leg)
    }
}

async fn collect_until_done(svc: &mut PriceOverlayService, req_gen: u64) -> Vec<PriceOverlayEvent> {
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let batch = svc.drain_events();
        let mut finished = false;
        for ev in batch {
            let matches_gen = match &ev {
                PriceOverlayEvent::Page {
                    request_gen, done, ..
                } => {
                    if *request_gen == req_gen && *done {
                        finished = true;
                    }
                    *request_gen == req_gen
                }
                PriceOverlayEvent::Failed { request_gen, .. } => {
                    if *request_gen == req_gen {
                        finished = true;
                    }
                    *request_gen == req_gen
                }
            };
            if matches_gen {
                events.push(ev);
            }
        }
        if finished {
            return events;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for request_gen {req_gen}");
}

#[test]
fn price_overlay_service_paginates_backwards_and_handles_edge_cases() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let mock = Arc::new(MockPaginatedMarketData::new());
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        let btc = ListingKey::new(route.clone(), "BTCUSDT");
        let eth = ListingKey::new(route.clone(), "ETHUSDT");
        let sol = ListingKey::new(route.clone(), "SOLUSDT");
        let stuck = ListingKey::new(route.clone(), "STUCKUSDT");
        let epoch_zero = ListingKey::new(route.clone(), "ZEROUSDT");
        let partial_err = ListingKey::new(route, "PARTIALUSDT");

        let candles_450: Vec<Candle> = (20_051..=20_500)
            .map(|d| day_candle(d, 50_000 + i64::from(d - 20_051)))
            .collect();
        mock.set_behavior(
            btc.clone(),
            MockListingBehavior::Paginated {
                candles: candles_450.clone(),
                page_size: 100,
                fail_after_pages: None,
                delay: Duration::ZERO,
            },
        );

        let epoch_days: Vec<i32> = (20_000..=20_500).collect();
        let mut cache = AlignedPriceCache::default();
        let mut svc = PriceOverlayService::new(mock.clone(), handle, Dispatcher::new());

        let gen_btc = svc.fetch_candles_range(
            SentimentMarket::Crypto,
            btc.clone(),
            1,
            20_135,
            20_500 * MS_PER_DAY,
        );
        let events = collect_until_done(&mut svc, gen_btc).await;
        assert_eq!(events.len(), 4);

        for (idx, ev) in events.into_iter().enumerate() {
            let PriceOverlayEvent::Page {
                candles,
                done,
                exhausted,
                ..
            } = ev
            else {
                panic!("expected Page event");
            };
            assert!(!exhausted);
            let aligned = cache.merge_page(
                SentimentMarket::Crypto,
                &btc,
                1,
                &epoch_days,
                &candles,
                exhausted,
            );
            assert!(aligned.valid_count >= (idx + 1) * 100);
            if idx < 3 {
                assert!(!done);
                assert!(matches!(
                    cache.lookup(
                        SentimentMarket::Crypto,
                        &btc,
                        1,
                        epoch_days.len(),
                        20_500,
                        20_135
                    ),
                    PriceCacheLookup::PartialHit { .. }
                ));
            } else {
                assert!(done);
                assert!(matches!(
                    cache.lookup(
                        SentimentMarket::Crypto,
                        &btc,
                        1,
                        epoch_days.len(),
                        20_500,
                        20_135
                    ),
                    PriceCacheLookup::FullHit(_)
                ));
            }
        }

        let short_candles: Vec<Candle> = (20_350..=20_500).map(|d| day_candle(d, 150)).collect();
        mock.set_behavior(
            sol.clone(),
            MockListingBehavior::Paginated {
                candles: short_candles,
                page_size: 100,
                fail_after_pages: None,
                delay: Duration::ZERO,
            },
        );
        let gen_sol = svc.fetch_candles_range(
            SentimentMarket::Crypto,
            sol.clone(),
            1,
            20_000,
            20_500 * MS_PER_DAY,
        );
        let sol_events = collect_until_done(&mut svc, gen_sol).await;
        assert_eq!(sol_events.len(), 3);
        for ev in sol_events {
            let PriceOverlayEvent::Page {
                candles, exhausted, ..
            } = ev
            else {
                panic!("expected Page event");
            };
            cache.merge_page(
                SentimentMarket::Crypto,
                &sol,
                1,
                &epoch_days,
                &candles,
                exhausted,
            );
        }
        assert!(matches!(
            cache.lookup(
                SentimentMarket::Crypto,
                &sol,
                1,
                epoch_days.len(),
                20_500,
                20_000
            ),
            PriceCacheLookup::FullHit(_)
        ));

        mock.set_behavior(
            stuck.clone(),
            MockListingBehavior::NonAdvancing {
                candle: day_candle(20_490, 99),
            },
        );
        let gen_stuck = svc.fetch_candles_range(
            SentimentMarket::Crypto,
            stuck.clone(),
            1,
            20_000,
            20_500 * MS_PER_DAY,
        );
        let stuck_events = collect_until_done(&mut svc, gen_stuck).await;
        assert_eq!(stuck_events.len(), 2);
        assert!(matches!(
            &stuck_events[1],
            PriceOverlayEvent::Page {
                candles,
                done: true,
                exhausted: true,
                ..
            } if candles.is_empty()
        ));

        let gen_neg = svc.fetch_candles_range(SentimentMarket::Crypto, btc.clone(), 1, 20_000, -5);
        let neg_events = collect_until_done(&mut svc, gen_neg).await;
        assert_eq!(neg_events.len(), 1);
        assert!(matches!(
            &neg_events[0],
            PriceOverlayEvent::Page {
                candles,
                done: true,
                exhausted: true,
                ..
            } if candles.is_empty()
        ));

        mock.set_behavior(
            epoch_zero.clone(),
            MockListingBehavior::Paginated {
                candles: vec![day_candle(0, 10)],
                page_size: 100,
                fail_after_pages: None,
                delay: Duration::ZERO,
            },
        );
        let gen_zero = svc.fetch_candles_range(SentimentMarket::Crypto, epoch_zero, 1, -100, 1000);
        let zero_events = collect_until_done(&mut svc, gen_zero).await;
        assert_eq!(zero_events.len(), 2);
        assert!(matches!(
            &zero_events[1],
            PriceOverlayEvent::Page {
                candles,
                done: true,
                exhausted: true,
                ..
            } if candles.is_empty()
        ));

        mock.set_behavior(
            partial_err.clone(),
            MockListingBehavior::Paginated {
                candles: candles_450.clone(),
                page_size: 100,
                fail_after_pages: Some(2),
                delay: Duration::ZERO,
            },
        );
        let gen_partial = svc.fetch_candles_range(
            SentimentMarket::Crypto,
            partial_err.clone(),
            1,
            20_000,
            20_500 * MS_PER_DAY,
        );
        let partial_events = collect_until_done(&mut svc, gen_partial).await;
        assert_eq!(partial_events.len(), 3);
        for ev in partial_events {
            let PriceOverlayEvent::Page {
                candles, exhausted, ..
            } = ev
            else {
                panic!("mid-pagination error must emit done Page, not Failed");
            };
            cache.merge_page(
                SentimentMarket::Crypto,
                &partial_err,
                1,
                &epoch_days,
                &candles,
                exhausted,
            );
        }
        assert!(matches!(
            cache.lookup(
                SentimentMarket::Crypto,
                &partial_err,
                1,
                epoch_days.len(),
                20_500,
                20_350
            ),
            PriceCacheLookup::FullHit(_)
        ));
        assert!(matches!(
            cache.lookup(
                SentimentMarket::Crypto,
                &partial_err,
                1,
                epoch_days.len(),
                20_500,
                20_000
            ),
            PriceCacheLookup::PartialHit { .. }
        ));

        mock.set_behavior(
            btc.clone(),
            MockListingBehavior::Paginated {
                candles: candles_450.clone(),
                page_size: 100,
                fail_after_pages: None,
                delay: Duration::from_millis(30),
            },
        );
        mock.set_behavior(
            eth.clone(),
            MockListingBehavior::Paginated {
                candles: candles_450,
                page_size: 100,
                fail_after_pages: None,
                delay: Duration::ZERO,
            },
        );
        let old_gen =
            svc.fetch_candles_range(SentimentMarket::Crypto, btc, 1, 20_100, 20_500 * MS_PER_DAY);
        let new_gen =
            svc.fetch_candles_range(SentimentMarket::Crypto, eth, 1, 20_450, 20_500 * MS_PER_DAY);
        let new_events = collect_until_done(&mut svc, new_gen).await;
        assert_eq!(new_events.len(), 1);
        for ev in svc.drain_events() {
            let req_gen = match ev {
                PriceOverlayEvent::Page { request_gen, .. }
                | PriceOverlayEvent::Failed { request_gen, .. } => request_gen,
            };
            assert_ne!(req_gen, old_gen);
        }

        for q in mock.recorded_queries() {
            assert!(q.start.is_none());
            assert!(q.end.is_some());
            assert_eq!(q.limit, PRICE_PAGE_LIMIT);
        }
        svc.shutdown();
    });
}
