use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ahash::{AHashMap, AHashSet};
use data_core::{
    address::EvmAddress,
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use parking_lot::RwLock;
use smol_str::SmolStr;
use tokio::sync::watch;

use crate::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidFundingEvent, HyperliquidHistoricalOrder, HyperliquidLedgerEvent,
        HyperliquidOpenOrder, HyperliquidPerpetualState, HyperliquidPortfolio, HyperliquidSpotPair,
        HyperliquidSpotState, HyperliquidTwapSliceFill, HyperliquidUserFill,
        HyperliquidVaultEquity, HyperliquidWalletUpdate,
    },
    instrument::{CatalogSnapshot, ListingInfo, ListingKey},
    market::{
        Adjustment, Candle, CandleQuery, EquitySnapshot, ForceOrder, LongShortRatioPoint,
        MarketTrade, OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot,
        StatsQuery, TakerVolumePoint, Ticker, TimeFrame,
    },
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{ScopeDescriptor, VenueId, VenueRoute},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidChannelCount {
    pub created: usize,
    pub active: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidSubCounts {
    pub fast_ctx: HyperliquidChannelCount,
    pub clearinghouse: HyperliquidChannelCount,
    pub spot: HyperliquidChannelCount,
    pub open_orders: HyperliquidChannelCount,
    pub user_fills: HyperliquidChannelCount,
    pub user_ledger: HyperliquidChannelCount,
    pub user_fundings: HyperliquidChannelCount,
    pub user_twap_slice_fills: HyperliquidChannelCount,
}

fn count_producers(list: &[StreamProducer<HyperliquidWalletUpdate>]) -> HyperliquidChannelCount {
    HyperliquidChannelCount {
        created: list.len(),
        active: list.iter().filter(|p| !p.is_closed()).count(),
    }
}

pub struct InMemoryMarketState {
    pub venue_states: AHashMap<VenueId, VenueLoadState>,
    pub credentials_needed: AHashMap<VenueId, bool>,
    pub load_outcomes: AHashMap<VenueId, Result<(), MarketError>>,
    pub load_catalog_fixtures: AHashMap<VenueId, (Vec<ScopeDescriptor>, Vec<ListingInfo>)>,
    pub load_calls: Vec<VenueId>,
    pub cancel_load_calls: Vec<VenueId>,
    pub disconnect_calls: Vec<VenueId>,
    pub disconnect_clears_catalog: bool,
    pub timeframes: AHashMap<VenueRoute, Vec<TimeFrame>>,
    pub adjustments: AHashMap<VenueRoute, Vec<Adjustment>>,
    pub order_book_depths: AHashMap<VenueRoute, u16>,
    pub candles: AHashMap<ListingKey, Result<Vec<Candle>, MarketError>>,
    pub order_books: AHashMap<ListingKey, Result<OrderBookSnapshot, MarketError>>,
    pub trades: AHashMap<ListingKey, Result<Vec<MarketTrade>, MarketError>>,
    pub tickers: AHashMap<ListingKey, Result<Ticker, MarketError>>,
    pub all_tickers: AHashMap<VenueRoute, Result<Vec<Ticker>, MarketError>>,
    pub all_perp_snapshots: AHashMap<VenueRoute, Result<Vec<PerpMarketSnapshot>, MarketError>>,
    pub equity_snapshots: AHashMap<VenueRoute, Result<Vec<EquitySnapshot>, MarketError>>,
    pub open_interest: AHashMap<ListingKey, Result<Vec<OpenInterestPoint>, MarketError>>,
    pub top_trader_account_ratio:
        AHashMap<ListingKey, Result<Vec<LongShortRatioPoint>, MarketError>>,
    pub top_trader_position_ratio:
        AHashMap<ListingKey, Result<Vec<LongShortRatioPoint>, MarketError>>,
    pub long_short_account_ratio:
        AHashMap<ListingKey, Result<Vec<LongShortRatioPoint>, MarketError>>,
    pub taker_volume: AHashMap<ListingKey, Result<Vec<TakerVolumePoint>, MarketError>>,
    pub prediction_pages: AHashMap<VenueId, Result<PredictionEventsPage, MarketError>>,
    pub prediction_details:
        AHashMap<PredictionEventRef, Result<PredictionEventDetail, MarketError>>,
    pub prediction_series: AHashMap<PredictionEventRef, Result<Vec<PredictionSeries>, MarketError>>,
    pub prediction_books: AHashMap<PredictionLegRef, Result<PredictionOrderBook, MarketError>>,
    pub prediction_trades: AHashMap<PredictionLegRef, Result<Vec<PredictionTrade>, MarketError>>,
    pub hl_spot_states: AHashMap<EvmAddress, Result<HyperliquidSpotState, MarketError>>,
    pub hl_perp_states: AHashMap<EvmAddress, Result<HyperliquidPerpetualState, MarketError>>,
    pub hl_spot_pairs: Vec<HyperliquidSpotPair>,
    pub hl_open_orders: AHashMap<EvmAddress, Result<Vec<HyperliquidOpenOrder>, MarketError>>,
    pub hl_historical_orders:
        AHashMap<EvmAddress, Result<Vec<HyperliquidHistoricalOrder>, MarketError>>,
    pub hl_user_fills: AHashMap<EvmAddress, Result<Vec<HyperliquidUserFill>, MarketError>>,
    pub hl_user_ledger: AHashMap<EvmAddress, Result<Vec<HyperliquidLedgerEvent>, MarketError>>,
    pub hl_portfolios: AHashMap<EvmAddress, Result<HyperliquidPortfolio, MarketError>>,
    pub hl_fundings: AHashMap<EvmAddress, Result<Vec<HyperliquidFundingEvent>, MarketError>>,
    pub hl_vault_equities: AHashMap<EvmAddress, Result<Vec<HyperliquidVaultEquity>, MarketError>>,
    pub hl_twap_fills: AHashMap<EvmAddress, Result<Vec<HyperliquidTwapSliceFill>, MarketError>>,
    pub candle_producers: Vec<StreamProducer<Candle>>,
    pub book_producers: Vec<StreamProducer<OrderBookUpdate>>,
    pub trade_producers: Vec<StreamProducer<MarketTrade>>,
    pub force_order_producers: Vec<StreamProducer<ForceOrder>>,
    pub ticker_producers: Vec<StreamProducer<Ticker>>,
    pub pred_series_producers: Vec<StreamProducer<Vec<PredictionSeries>>>,
    pub pred_book_producers: Vec<StreamProducer<Vec<PredictionOrderBookUpdate>>>,
    pub pred_trade_producers: Vec<StreamProducer<Vec<PredictionTrade>>>,
    pub hl_fast_ctx_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_clearinghouse_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_spot_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_open_orders_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_user_fills_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_user_ledger_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_user_fundings_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_user_twap_slice_fills_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
}

impl InMemoryMarketState {
    pub fn hl_sub_counts(&self) -> HyperliquidSubCounts {
        HyperliquidSubCounts {
            fast_ctx: count_producers(&self.hl_fast_ctx_producers),
            clearinghouse: count_producers(&self.hl_clearinghouse_producers),
            spot: count_producers(&self.hl_spot_producers),
            open_orders: count_producers(&self.hl_open_orders_producers),
            user_fills: count_producers(&self.hl_user_fills_producers),
            user_ledger: count_producers(&self.hl_user_ledger_producers),
            user_fundings: count_producers(&self.hl_user_fundings_producers),
            user_twap_slice_fills: count_producers(&self.hl_user_twap_slice_fills_producers),
        }
    }
}

impl Default for InMemoryMarketState {
    fn default() -> Self {
        Self {
            venue_states: AHashMap::new(),
            credentials_needed: AHashMap::new(),
            load_outcomes: AHashMap::new(),
            load_catalog_fixtures: AHashMap::new(),
            load_calls: Vec::new(),
            cancel_load_calls: Vec::new(),
            disconnect_calls: Vec::new(),
            disconnect_clears_catalog: true,
            timeframes: AHashMap::new(),
            adjustments: AHashMap::new(),
            order_book_depths: AHashMap::new(),
            candles: AHashMap::new(),
            order_books: AHashMap::new(),
            trades: AHashMap::new(),
            tickers: AHashMap::new(),
            all_tickers: AHashMap::new(),
            all_perp_snapshots: AHashMap::new(),
            equity_snapshots: AHashMap::new(),
            open_interest: AHashMap::new(),
            top_trader_account_ratio: AHashMap::new(),
            top_trader_position_ratio: AHashMap::new(),
            long_short_account_ratio: AHashMap::new(),
            taker_volume: AHashMap::new(),
            prediction_pages: AHashMap::new(),
            prediction_details: AHashMap::new(),
            prediction_series: AHashMap::new(),
            prediction_books: AHashMap::new(),
            prediction_trades: AHashMap::new(),
            hl_spot_states: AHashMap::new(),
            hl_perp_states: AHashMap::new(),
            hl_spot_pairs: Vec::new(),
            hl_open_orders: AHashMap::new(),
            hl_historical_orders: AHashMap::new(),
            hl_user_fills: AHashMap::new(),
            hl_user_ledger: AHashMap::new(),
            hl_portfolios: AHashMap::new(),
            hl_fundings: AHashMap::new(),
            hl_vault_equities: AHashMap::new(),
            hl_twap_fills: AHashMap::new(),
            candle_producers: Vec::new(),
            book_producers: Vec::new(),
            trade_producers: Vec::new(),
            force_order_producers: Vec::new(),
            ticker_producers: Vec::new(),
            pred_series_producers: Vec::new(),
            pred_book_producers: Vec::new(),
            pred_trade_producers: Vec::new(),
            hl_fast_ctx_producers: Vec::new(),
            hl_clearinghouse_producers: Vec::new(),
            hl_spot_producers: Vec::new(),
            hl_open_orders_producers: Vec::new(),
            hl_user_fills_producers: Vec::new(),
            hl_user_ledger_producers: Vec::new(),
            hl_user_fundings_producers: Vec::new(),
            hl_user_twap_slice_fills_producers: Vec::new(),
        }
    }
}

pub struct InMemoryMarketHub {
    catalog: RwLock<Arc<CatalogSnapshot>>,
    gen_tx: watch::Sender<u64>,
    states_tx: watch::Sender<Arc<[(VenueId, VenueLoadState)]>>,
    probe_idle_requests: AtomicUsize,
    pub state: RwLock<InMemoryMarketState>,
}

impl Default for InMemoryMarketHub {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryMarketHub {
    pub fn new() -> Self {
        let initial_states: Arc<[(VenueId, VenueLoadState)]> = VenueId::ALL
            .iter()
            .map(|&v| (v, VenueLoadState::Unloaded))
            .collect();
        let (gen_tx, _) = watch::channel(1u64);
        let (states_tx, _) = watch::channel(initial_states);
        Self {
            catalog: RwLock::new(Arc::new(CatalogSnapshot::new(1, Vec::new(), Vec::new()))),
            gen_tx,
            states_tx,
            probe_idle_requests: AtomicUsize::new(0),
            state: RwLock::new(InMemoryMarketState::default()),
        }
    }

    pub fn set_catalog(&self, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> u64 {
        let mut guard = self.catalog.write();
        let next_gen = guard.generation() + 1;
        *guard = Arc::new(CatalogSnapshot::new(next_gen, scopes, listings));
        let _ = self.gen_tx.send_replace(next_gen);
        next_gen
    }

    pub fn set_venue_state(&self, venue: VenueId, load_state: VenueLoadState) {
        let mut st = self.state.write();
        st.venue_states.insert(venue, load_state);
        let snap: Arc<[(VenueId, VenueLoadState)]> = VenueId::ALL
            .iter()
            .map(|&v| {
                (
                    v,
                    st.venue_states
                        .get(&v)
                        .cloned()
                        .unwrap_or(VenueLoadState::Unloaded),
                )
            })
            .collect();
        let _ = self.states_tx.send_replace(snap);
    }

    pub fn set_venue_load_result(&self, venue: VenueId, result: Result<(), MarketError>) {
        self.state.write().load_outcomes.insert(venue, result);
    }

    pub fn set_venue_load_fixture(
        &self,
        venue: VenueId,
        scopes: Vec<ScopeDescriptor>,
        listings: Vec<ListingInfo>,
    ) {
        self.state
            .write()
            .load_catalog_fixtures
            .insert(venue, (scopes, listings));
    }

    pub fn take_load_calls(&self) -> Vec<VenueId> {
        std::mem::take(&mut self.state.write().load_calls)
    }

    pub fn take_disconnect_calls(&self) -> Vec<VenueId> {
        std::mem::take(&mut self.state.write().disconnect_calls)
    }

    pub fn probe_idle_request_count(&self) -> usize {
        self.probe_idle_requests.load(Ordering::Acquire)
    }

    pub fn hl_sub_counts(&self) -> HyperliquidSubCounts {
        self.state.read().hl_sub_counts()
    }
}

impl VenueDirectory for InMemoryMarketHub {
    fn venues(&self) -> Vec<VenueId> {
        VenueId::ALL.to_vec()
    }

    fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.state
            .read()
            .venue_states
            .get(&venue)
            .cloned()
            .unwrap_or(VenueLoadState::Unloaded)
    }

    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
        self.states_tx.subscribe()
    }

    fn needs_credentials(&self, venue: VenueId) -> bool {
        self.state
            .read()
            .credentials_needed
            .get(&venue)
            .copied()
            .unwrap_or(false)
    }

    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>> {
        Box::pin(async move {
            let (outcome, fixture) = {
                let mut st = self.state.write();
                st.load_calls.push(venue);
                (
                    st.load_outcomes.get(&venue).cloned(),
                    st.load_catalog_fixtures.get(&venue).cloned(),
                )
            };
            match outcome {
                Some(Err(err)) => {
                    self.set_venue_state(venue, VenueLoadState::Failed(err.clone()));
                    return Err(err);
                }
                None if self.needs_credentials(venue) => {
                    return Err(MarketError::CredentialsRequired(venue));
                }
                _ => {}
            }
            {
                let mut guard = self.catalog.write();
                let next_gen = guard.generation() + 1;
                let (scopes, listings) = match fixture {
                    Some((fixture_scopes, fixture_listings)) => {
                        let mut scopes: Vec<ScopeDescriptor> = guard
                            .scopes()
                            .iter()
                            .filter(|s| s.route.venue != venue)
                            .cloned()
                            .collect();
                        scopes.extend(fixture_scopes);
                        let mut listings: Vec<ListingInfo> = guard
                            .listings()
                            .iter()
                            .filter(|l| l.key.route.venue != venue)
                            .cloned()
                            .collect();
                        listings.extend(fixture_listings);
                        (scopes, listings)
                    }
                    None => (guard.scopes().to_vec(), guard.listings().to_vec()),
                };
                *guard = Arc::new(CatalogSnapshot::new(next_gen, scopes, listings));
                let _ = self.gen_tx.send_replace(next_gen);
            }
            self.set_venue_state(venue, VenueLoadState::Loaded);
            Ok(())
        })
    }

    fn cancel_load(&self, venue: VenueId) {
        self.state.write().cancel_load_calls.push(venue);
        self.set_venue_state(venue, VenueLoadState::Unloaded);
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let clears_catalog = {
                let mut st = self.state.write();
                st.disconnect_calls.push(venue);
                st.disconnect_clears_catalog
            };
            if clears_catalog {
                let mut guard = self.catalog.write();
                let scopes = guard
                    .scopes()
                    .iter()
                    .filter(|s| s.route.venue != venue)
                    .cloned()
                    .collect();
                let listings = guard
                    .listings()
                    .iter()
                    .filter(|l| l.key.route.venue != venue)
                    .cloned()
                    .collect();
                let next_gen = guard.generation() + 1;
                *guard = Arc::new(CatalogSnapshot::new(next_gen, scopes, listings));
                let _ = self.gen_tx.send_replace(next_gen);
            }
            self.set_venue_state(venue, VenueLoadState::Unloaded);
        })
    }

    fn probe_idle_venues(&self) {
        self.probe_idle_requests.fetch_add(1, Ordering::AcqRel);
    }
}

impl CatalogReader for InMemoryMarketHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        Arc::clone(&self.catalog.read())
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Ok(self
            .state
            .read()
            .timeframes
            .get(route)
            .cloned()
            .unwrap_or_else(|| vec![TimeFrame::Minute1, TimeFrame::Hour1, TimeFrame::Day1]))
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(self
            .state
            .read()
            .adjustments
            .get(route)
            .cloned()
            .unwrap_or_else(|| vec![Adjustment::None]))
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(self
            .state
            .read()
            .order_book_depths
            .get(route)
            .copied()
            .unwrap_or(100))
    }
}

impl MarketDataSource for InMemoryMarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        let res = self
            .state
            .read()
            .candles
            .get(&query.listing)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn subscribe_candles(
        &self,
        _listing: ListingKey,
        _timeframe: TimeFrame,
        _adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().candle_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn order_book(
        &self,
        listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        let res = self
            .state
            .read()
            .order_books
            .get(&listing)
            .cloned()
            .unwrap_or(Err(MarketError::ListingNotFound(listing)));
        Box::pin(async move { res })
    }

    fn subscribe_order_book(
        &self,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().book_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn trades(
        &self,
        listing: ListingKey,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        let res = self
            .state
            .read()
            .trades
            .get(&listing)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn subscribe_trades(
        &self,
        _listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().trade_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_force_orders(
        &self,
        _route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().force_order_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        let res = self
            .state
            .read()
            .tickers
            .get(&listing)
            .cloned()
            .unwrap_or(Err(MarketError::ListingNotFound(listing)));
        Box::pin(async move { res })
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        let res = self
            .state
            .read()
            .all_tickers
            .get(&route)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn all_perp_snapshots(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        let res = self
            .state
            .read()
            .all_perp_snapshots
            .get(&route)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn batch_equity_snapshots(
        &self,
        listings: Vec<ListingKey>,
    ) -> BoxFuture<'_, Result<Vec<EquitySnapshot>, MarketError>> {
        let Some(first) = listings.first() else {
            return Box::pin(async { Ok(Vec::new()) });
        };
        let route = first.route.clone();
        if listings.iter().skip(1).any(|key| key.route != route) {
            return Box::pin(async {
                Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static(
                        "batch equity snapshots require listings from a single route",
                    ),
                })
            });
        }
        let stored = self.state.read().equity_snapshots.get(&route).cloned();
        Box::pin(async move {
            match stored {
                Some(Ok(items)) => {
                    let wanted: AHashSet<ListingKey> = listings.into_iter().collect();
                    Ok(items
                        .into_iter()
                        .filter(|item| wanted.contains(&item.listing))
                        .collect())
                }
                Some(Err(err)) => Err(err),
                None => Ok(Vec::new()),
            }
        })
    }

    fn subscribe_ticker(
        &self,
        _listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().ticker_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        let res = self
            .state
            .read()
            .open_interest
            .get(&query.listing)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        let res = self
            .state
            .read()
            .top_trader_account_ratio
            .get(&query.listing)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        let res = self
            .state
            .read()
            .top_trader_position_ratio
            .get(&query.listing)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        let res = self
            .state
            .read()
            .long_short_account_ratio
            .get(&query.listing)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        let res = self
            .state
            .read()
            .taker_volume
            .get(&query.listing)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        let res = self
            .state
            .read()
            .prediction_pages
            .get(&query.venue)
            .cloned()
            .unwrap_or_else(|| {
                Ok(PredictionEventsPage {
                    events: Vec::new(),
                    categories: Vec::new(),
                    next_cursor: None,
                })
            });
        Box::pin(async move { res })
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        let res = self
            .state
            .read()
            .prediction_details
            .get(&event)
            .cloned()
            .unwrap_or_else(|| {
                Ok(PredictionEventDetail {
                    event,
                    title: smol_str::SmolStr::new_static(""),
                    description: None,
                    resolution_source: None,
                    mutually_exclusive: None,
                    volume: None,
                    volume_24h: None,
                    liquidity: None,
                    end_time: None,
                    markets: Vec::new(),
                })
            });
        Box::pin(async move { res })
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        let res = self
            .state
            .read()
            .prediction_series
            .get(&event)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn subscribe_prediction_series(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().pred_series_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        let res = self
            .state
            .read()
            .prediction_books
            .get(&leg)
            .cloned()
            .unwrap_or(Err(MarketError::NoOrderBook));
        Box::pin(async move { res })
    }

    fn subscribe_prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().pred_book_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        let res = self
            .state
            .read()
            .prediction_trades
            .get(&leg)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn subscribe_prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().pred_trade_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }
}

impl HyperliquidWalletSource for InMemoryMarketHub {
    fn spot_state(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>> {
        let res = self
            .state
            .read()
            .hl_spot_states
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(HyperliquidSpotState::default()));
        Box::pin(async move { res })
    }

    fn perpetual_state(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>> {
        let res = self
            .state
            .read()
            .hl_perp_states
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(HyperliquidPerpetualState::default()));
        Box::pin(async move { res })
    }

    fn spot_pairs(
        &self,
        _route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        let res = self.state.read().hl_spot_pairs.clone();
        Box::pin(async move { Ok(res) })
    }

    fn open_orders(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_open_orders
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn historical_orders(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidHistoricalOrder>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_historical_orders
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn user_fills(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_user_fills
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn user_fills_by_time(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _start: UnixMillis,
        _end: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidUserFill>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_user_fills
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn user_ledger(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _start: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidLedgerEvent>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_user_ledger
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn user_portfolio(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPortfolio, MarketError>> {
        let res = self
            .state
            .read()
            .hl_portfolios
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(HyperliquidPortfolio::default()));
        Box::pin(async move { res })
    }

    fn user_funding(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _start: UnixMillis,
        _end: UnixMillis,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidFundingEvent>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_fundings
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn user_vault_equities(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidVaultEquity>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_vault_equities
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn user_twap_slice_fills(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidTwapSliceFill>, MarketError>> {
        let res = self
            .state
            .read()
            .hl_twap_fills
            .get(&address)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { res })
    }

    fn subscribe_clearinghouse_state(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().hl_clearinghouse_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_spot_state(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().hl_spot_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_open_orders(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().hl_open_orders_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_user_fills(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().hl_user_fills_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_user_ledger(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().hl_user_ledger_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_user_fundings(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().hl_user_fundings_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_user_twap_slice_fills(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state
            .write()
            .hl_user_twap_slice_fills_producers
            .push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_fast_contexts(
        &self,
        _routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().hl_fast_ctx_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }
}
