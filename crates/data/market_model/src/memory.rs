use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ahash::{AHashMap, AHashSet};
use arc_swap::ArcSwap;
use data_core::{
    address::EvmAddress,
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use parking_lot::{Mutex, RwLock};
use smol_str::SmolStr;
use tokio::sync::watch;

use crate::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidBorrowLendUserState, HyperliquidDelegation, HyperliquidDelegatorReward,
        HyperliquidDelegatorSummary, HyperliquidFundingEvent, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidPage, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidSubAccount,
        HyperliquidTwapSliceFill, HyperliquidUserAbstraction, HyperliquidUserFees,
        HyperliquidUserFill, HyperliquidUserRole, HyperliquidVaultDetails, HyperliquidVaultEquity,
        HyperliquidWalletUpdate,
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
        PredictionLegRef, PredictionOracleStatus, PredictionOrderBook, PredictionOrderBookUpdate,
        PredictionRange, PredictionSeries, PredictionTrade, sort_prediction_event_cards,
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
    pub twap_states: HyperliquidChannelCount,
    pub user_twap_history: HyperliquidChannelCount,
}

fn push_live_producer<T>(list: &mut Vec<StreamProducer<T>>, prod: StreamProducer<T>) {
    list.retain(|p| !p.is_closed());
    list.push(prod);
}

fn push_hl_producer(
    list: &mut Vec<StreamProducer<HyperliquidWalletUpdate>>,
    created: &mut usize,
    prod: StreamProducer<HyperliquidWalletUpdate>,
) {
    list.retain(|p| !p.is_closed());
    list.push(prod);
    *created += 1;
}

fn count_producers(
    list: &[StreamProducer<HyperliquidWalletUpdate>],
    created: usize,
) -> HyperliquidChannelCount {
    HyperliquidChannelCount {
        created,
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
        AHashMap<EvmAddress, Result<HyperliquidPage<HyperliquidHistoricalOrder>, MarketError>>,
    pub hl_user_fills:
        AHashMap<EvmAddress, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>>,
    pub hl_user_ledger:
        AHashMap<EvmAddress, Result<HyperliquidPage<HyperliquidLedgerEvent>, MarketError>>,
    pub hl_portfolios: AHashMap<EvmAddress, Result<HyperliquidPortfolio, MarketError>>,
    pub hl_fundings:
        AHashMap<EvmAddress, Result<HyperliquidPage<HyperliquidFundingEvent>, MarketError>>,
    pub hl_vault_equities: AHashMap<EvmAddress, Result<Vec<HyperliquidVaultEquity>, MarketError>>,
    pub hl_twap_fills: AHashMap<EvmAddress, Result<Vec<HyperliquidTwapSliceFill>, MarketError>>,
    pub hl_user_abstractions: AHashMap<EvmAddress, Result<HyperliquidUserAbstraction, MarketError>>,
    pub hl_borrow_lend_states:
        AHashMap<EvmAddress, Result<HyperliquidBorrowLendUserState, MarketError>>,
    pub hl_delegator_summaries:
        AHashMap<EvmAddress, Result<HyperliquidDelegatorSummary, MarketError>>,
    pub hl_delegations: AHashMap<EvmAddress, Result<Vec<HyperliquidDelegation>, MarketError>>,
    pub hl_delegator_rewards:
        AHashMap<EvmAddress, Result<Vec<HyperliquidDelegatorReward>, MarketError>>,
    pub hl_vault_details:
        AHashMap<EvmAddress, Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>>,
    pub hl_sub_accounts: AHashMap<EvmAddress, Result<Vec<HyperliquidSubAccount>, MarketError>>,
    pub hl_user_roles: AHashMap<EvmAddress, Result<HyperliquidUserRole, MarketError>>,
    pub hl_user_fees: AHashMap<EvmAddress, Result<HyperliquidUserFees, MarketError>>,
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
    pub hl_twap_states_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    pub hl_user_twap_history_producers: Vec<StreamProducer<HyperliquidWalletUpdate>>,
    hl_fast_ctx_created: usize,
    hl_clearinghouse_created: usize,
    hl_spot_created: usize,
    hl_open_orders_created: usize,
    hl_user_fills_created: usize,
    hl_user_ledger_created: usize,
    hl_user_fundings_created: usize,
    hl_user_twap_slice_fills_created: usize,
    hl_twap_states_created: usize,
    hl_user_twap_history_created: usize,
}

impl InMemoryMarketState {
    pub fn hl_sub_counts(&self) -> HyperliquidSubCounts {
        HyperliquidSubCounts {
            fast_ctx: count_producers(&self.hl_fast_ctx_producers, self.hl_fast_ctx_created),
            clearinghouse: count_producers(
                &self.hl_clearinghouse_producers,
                self.hl_clearinghouse_created,
            ),
            spot: count_producers(&self.hl_spot_producers, self.hl_spot_created),
            open_orders: count_producers(
                &self.hl_open_orders_producers,
                self.hl_open_orders_created,
            ),
            user_fills: count_producers(&self.hl_user_fills_producers, self.hl_user_fills_created),
            user_ledger: count_producers(
                &self.hl_user_ledger_producers,
                self.hl_user_ledger_created,
            ),
            user_fundings: count_producers(
                &self.hl_user_fundings_producers,
                self.hl_user_fundings_created,
            ),
            user_twap_slice_fills: count_producers(
                &self.hl_user_twap_slice_fills_producers,
                self.hl_user_twap_slice_fills_created,
            ),
            twap_states: count_producers(
                &self.hl_twap_states_producers,
                self.hl_twap_states_created,
            ),
            user_twap_history: count_producers(
                &self.hl_user_twap_history_producers,
                self.hl_user_twap_history_created,
            ),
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
            hl_user_abstractions: AHashMap::new(),
            hl_borrow_lend_states: AHashMap::new(),
            hl_delegator_summaries: AHashMap::new(),
            hl_delegations: AHashMap::new(),
            hl_delegator_rewards: AHashMap::new(),
            hl_vault_details: AHashMap::new(),
            hl_sub_accounts: AHashMap::new(),
            hl_user_roles: AHashMap::new(),
            hl_user_fees: AHashMap::new(),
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
            hl_twap_states_producers: Vec::new(),
            hl_user_twap_history_producers: Vec::new(),
            hl_fast_ctx_created: 0,
            hl_clearinghouse_created: 0,
            hl_spot_created: 0,
            hl_open_orders_created: 0,
            hl_user_fills_created: 0,
            hl_user_ledger_created: 0,
            hl_user_fundings_created: 0,
            hl_user_twap_slice_fills_created: 0,
            hl_twap_states_created: 0,
            hl_user_twap_history_created: 0,
        }
    }
}

pub struct InMemoryMarketHub {
    lifecycle_lock: Mutex<()>,
    catalog: ArcSwap<CatalogSnapshot>,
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
            lifecycle_lock: Mutex::new(()),
            catalog: ArcSwap::from_pointee(CatalogSnapshot::new(1, Vec::new(), Vec::new())),
            gen_tx,
            states_tx,
            probe_idle_requests: AtomicUsize::new(0),
            state: RwLock::new(InMemoryMarketState::default()),
        }
    }

    pub fn set_catalog(&self, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> u64 {
        let _guard = self.lifecycle_lock.lock();
        let cur = self.catalog.load();
        let next_gen = cur.generation() + 1;
        self.catalog
            .store(Arc::new(CatalogSnapshot::new(next_gen, scopes, listings)));
        let _ = self.gen_tx.send_replace(next_gen);
        next_gen
    }

    fn update_venue_state_locked(&self, venue: VenueId, load_state: VenueLoadState) {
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

    pub fn set_venue_state(&self, venue: VenueId, load_state: VenueLoadState) {
        let _guard = self.lifecycle_lock.lock();
        self.update_venue_state_locked(venue, load_state);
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
            let _guard = self.lifecycle_lock.lock();
            let (outcome, fixture, needs_creds) = {
                let mut st = self.state.write();
                st.load_calls.push(venue);
                (
                    st.load_outcomes.get(&venue).cloned(),
                    st.load_catalog_fixtures.get(&venue).cloned(),
                    st.credentials_needed.get(&venue).copied().unwrap_or(false),
                )
            };
            if outcome.is_none() && needs_creds {
                return Err(MarketError::CredentialsRequired(venue));
            }
            self.update_venue_state_locked(venue, VenueLoadState::Loading);
            if let Some(Err(err)) = outcome {
                self.update_venue_state_locked(venue, VenueLoadState::Failed(err.clone()));
                return Err(err);
            }
            let cur = self.catalog.load();
            let next_gen = cur.generation() + 1;
            let (scopes, listings) = match fixture {
                Some((fixture_scopes, fixture_listings)) => {
                    let mut scopes: Vec<ScopeDescriptor> = cur
                        .scopes()
                        .iter()
                        .filter(|s| s.route.venue != venue)
                        .cloned()
                        .collect();
                    scopes.extend(fixture_scopes);
                    let mut listings: Vec<ListingInfo> = cur
                        .listings()
                        .iter()
                        .filter(|l| l.key.route.venue != venue)
                        .cloned()
                        .collect();
                    listings.extend(fixture_listings);
                    (scopes, listings)
                }
                None => (cur.scopes().to_vec(), cur.listings().to_vec()),
            };
            self.catalog
                .store(Arc::new(CatalogSnapshot::new(next_gen, scopes, listings)));
            let _ = self.gen_tx.send_replace(next_gen);
            self.update_venue_state_locked(venue, VenueLoadState::Loaded);
            Ok(())
        })
    }

    fn cancel_load(&self, venue: VenueId) {
        let _guard = self.lifecycle_lock.lock();
        self.state.write().cancel_load_calls.push(venue);
        self.update_venue_state_locked(venue, VenueLoadState::Unloaded);
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _guard = self.lifecycle_lock.lock();
            let clears_catalog = {
                let mut st = self.state.write();
                st.disconnect_calls.push(venue);
                st.disconnect_clears_catalog
            };
            if clears_catalog {
                let cur = self.catalog.load();
                let scopes = cur
                    .scopes()
                    .iter()
                    .filter(|s| s.route.venue != venue)
                    .cloned()
                    .collect();
                let listings = cur
                    .listings()
                    .iter()
                    .filter(|l| l.key.route.venue != venue)
                    .cloned()
                    .collect();
                let next_gen = cur.generation() + 1;
                self.catalog
                    .store(Arc::new(CatalogSnapshot::new(next_gen, scopes, listings)));
                let _ = self.gen_tx.send_replace(next_gen);
            }
            self.update_venue_state_locked(venue, VenueLoadState::Unloaded);
        })
    }

    fn probe_idle_venues(&self) {
        self.probe_idle_requests.fetch_add(1, Ordering::AcqRel);
    }
}

impl CatalogReader for InMemoryMarketHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.catalog.load_full()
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

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

impl MarketDataSource for InMemoryMarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .candles
                .get(&query.listing)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if let Some(start) = query.start {
                    items.retain(|c| c.open_time >= start);
                }
                if let Some(end) = query.end {
                    items.retain(|c| c.open_time <= end);
                }
                if query.limit > 0 && items.len() > query.limit {
                    items.truncate(query.limit);
                }
                items
            })
        })
    }

    fn subscribe_candles(
        &self,
        _listing: ListingKey,
        _timeframe: TimeFrame,
        _adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().candle_producers, prod);
            Ok(stream)
        })
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .order_books
                .get(&listing)
                .cloned()
                .unwrap_or_else(|| Err(MarketError::listing_not_found(listing)));
            res.map(|mut book| {
                if depth > 0 {
                    let cap = usize::from(depth);
                    book.bids.truncate(cap);
                    book.asks.truncate(cap);
                }
                book
            })
        })
    }

    fn subscribe_order_book(
        &self,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().book_producers, prod);
            Ok(stream)
        })
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .trades
                .get(&listing)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if limit > 0 && items.len() > limit {
                    items.truncate(limit);
                }
                items
            })
        })
    }

    fn subscribe_trades(
        &self,
        _listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().trade_producers, prod);
            Ok(stream)
        })
    }

    fn subscribe_force_orders(
        &self,
        _route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().force_order_producers, prod);
            Ok(stream)
        })
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .tickers
                .get(&listing)
                .cloned()
                .unwrap_or_else(|| Err(MarketError::listing_not_found(listing)))
        })
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .all_tickers
                .get(&route)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn all_perp_snapshots(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .all_perp_snapshots
                .get(&route)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn batch_equity_snapshots(
        &self,
        listings: Vec<ListingKey>,
    ) -> BoxFuture<'_, Result<Vec<EquitySnapshot>, MarketError>> {
        Box::pin(async move {
            let Some(first) = listings.first() else {
                return Ok(Vec::new());
            };
            let route = first.route.clone();
            if listings.iter().skip(1).any(|key| key.route != route) {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static(
                        "batch equity snapshots require listings from a single route",
                    ),
                });
            }
            let stored = self.state.read().equity_snapshots.get(&route).cloned();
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
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().ticker_producers, prod);
            Ok(stream)
        })
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .open_interest
                .get(&query.listing)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if query.limit > 0 && items.len() > query.limit {
                    items.truncate(query.limit);
                }
                items
            })
        })
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .top_trader_account_ratio
                .get(&query.listing)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if query.limit > 0 && items.len() > query.limit {
                    items.truncate(query.limit);
                }
                items
            })
        })
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .top_trader_position_ratio
                .get(&query.listing)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if query.limit > 0 && items.len() > query.limit {
                    items.truncate(query.limit);
                }
                items
            })
        })
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .long_short_account_ratio
                .get(&query.listing)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if query.limit > 0 && items.len() > query.limit {
                    items.truncate(query.limit);
                }
                items
            })
        })
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .taker_volume
                .get(&query.listing)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if query.limit > 0 && items.len() > query.limit {
                    items.truncate(query.limit);
                }
                items
            })
        })
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        Box::pin(async move {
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
            res.map(|mut page| {
                if let Some(ref cat) = query.category {
                    page.events.retain(|ev| {
                        ev.category.key.eq_ignore_ascii_case(cat.as_str())
                            || ev.category.label.eq_ignore_ascii_case(cat.as_str())
                    });
                }
                if let Some(ref search) = query.search {
                    let needle = search.trim();
                    if !needle.is_empty() {
                        page.events.retain(|ev| {
                            contains_ascii_case_insensitive(ev.title.as_str(), needle)
                                || contains_ascii_case_insensitive(
                                    ev.event.event_id.as_str(),
                                    needle,
                                )
                                || ev.options.iter().any(|opt| {
                                    contains_ascii_case_insensitive(opt.label.as_str(), needle)
                                })
                                || ev.tags.iter().any(|tag| {
                                    contains_ascii_case_insensitive(tag.as_str(), needle)
                                })
                        });
                    }
                }
                sort_prediction_event_cards(
                    &mut page.events,
                    query.sort,
                    UnixMillis::now().as_i64(),
                );
                if query.page_size > 0 && page.events.len() > query.page_size {
                    page.events.truncate(query.page_size);
                }
                page
            })
        })
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .prediction_details
                .get(&event)
                .cloned()
                .unwrap_or_else(|| {
                    Ok(PredictionEventDetail {
                        event,
                        title: SmolStr::new_static(""),
                        description: None,
                        resolution_source: None,
                        external_url: None,
                        oracle_status: PredictionOracleStatus::Active,
                        tags: Vec::new(),
                        mutually_exclusive: None,
                        volume: None,
                        volume_24h: None,
                        liquidity: None,
                        open_interest: None,
                        close_time: None,
                        end_time: None,
                        markets: Vec::new(),
                    })
                })
        })
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        _range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .prediction_series
                .get(&event)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if !legs.is_empty() {
                    items.retain(|s| legs.contains(&s.leg));
                }
                items
            })
        })
    }

    fn subscribe_prediction_series(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().pred_series_producers, prod);
            Ok(stream)
        })
    }

    fn prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .prediction_books
                .get(&leg)
                .cloned()
                .unwrap_or(Err(MarketError::NoOrderBook))
        })
    }

    fn subscribe_prediction_order_book(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().pred_book_producers, prod);
            Ok(stream)
        })
    }

    fn prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .prediction_trades
                .get(&leg)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()));
            res.map(|mut items| {
                if limit > 0 && items.len() > limit {
                    items.truncate(limit);
                }
                items
            })
        })
    }

    fn subscribe_prediction_trades(
        &self,
        _event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        _leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            push_live_producer(&mut self.state.write().pred_trade_producers, prod);
            Ok(stream)
        })
    }
}

impl HyperliquidWalletSource for InMemoryMarketHub {
    fn spot_state(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_spot_states
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidSpotState::default()))
        })
    }

    fn perpetual_state(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_perp_states
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidPerpetualState::default()))
        })
    }

    fn spot_pairs(
        &self,
        _route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        Box::pin(async move { Ok(self.state.read().hl_spot_pairs.clone()) })
    }

    fn open_orders(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_open_orders
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn historical_orders(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidHistoricalOrder>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_historical_orders
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidPage::default()))
        })
    }

    fn user_fills(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        _aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_user_fills
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidPage::default()))
        })
    }

    fn user_fills_by_time(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .hl_user_fills
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidPage::default()));
            res.map(|mut page| {
                page.items
                    .retain(|f| f.timestamp >= start && f.timestamp <= end);
                page
            })
        })
    }

    fn user_ledger(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: Option<UnixMillis>,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidLedgerEvent>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .hl_user_ledger
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidPage::default()));
            res.map(|mut page| {
                page.items
                    .retain(|e| e.timestamp >= start && end.is_none_or(|hi| e.timestamp <= hi));
                page
            })
        })
    }

    fn user_portfolio(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPortfolio, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_portfolios
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidPortfolio::default()))
        })
    }

    fn user_funding(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidFundingEvent>, MarketError>> {
        Box::pin(async move {
            let res = self
                .state
                .read()
                .hl_fundings
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidPage::default()));
            res.map(|mut page| {
                page.items
                    .retain(|e| e.timestamp >= start && e.timestamp <= end);
                page
            })
        })
    }

    fn user_vault_equities(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidVaultEquity>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_vault_equities
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn user_twap_slice_fills(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidTwapSliceFill>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_twap_fills
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn user_abstraction(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserAbstraction, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_user_abstractions
                .get(&address)
                .cloned()
                .unwrap_or(Ok(HyperliquidUserAbstraction::Default))
        })
    }

    fn borrow_lend_user_state(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidBorrowLendUserState, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_borrow_lend_states
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidBorrowLendUserState::default()))
        })
    }

    fn delegator_summary(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidDelegatorSummary, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_delegator_summaries
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidDelegatorSummary::default()))
        })
    }

    fn delegations(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegation>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_delegations
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn delegator_rewards(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegatorReward>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_delegator_rewards
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn vault_details(
        &self,
        _route: VenueRoute,
        vault_address: EvmAddress,
    ) -> BoxFuture<'_, Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_vault_details
                .get(&vault_address)
                .cloned()
                .unwrap_or(Ok(None))
        })
    }

    fn sub_accounts(
        &self,
        _routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSubAccount>, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_sub_accounts
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new()))
        })
    }

    fn user_role(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserRole, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_user_roles
                .get(&address)
                .cloned()
                .unwrap_or(Ok(HyperliquidUserRole::User))
        })
    }

    fn user_fees(
        &self,
        _route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserFees, MarketError>> {
        Box::pin(async move {
            self.state
                .read()
                .hl_user_fees
                .get(&address)
                .cloned()
                .unwrap_or_else(|| Ok(HyperliquidUserFees::default()))
        })
    }

    fn subscribe_clearinghouse_state(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_clearinghouse_producers,
                hl_clearinghouse_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_clearinghouse_producers, hl_clearinghouse_created, prod);
            Ok(stream)
        })
    }

    fn subscribe_spot_state(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_spot_producers,
                hl_spot_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_spot_producers, hl_spot_created, prod);
            Ok(stream)
        })
    }

    fn subscribe_open_orders(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_open_orders_producers,
                hl_open_orders_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_open_orders_producers, hl_open_orders_created, prod);
            Ok(stream)
        })
    }

    fn subscribe_user_fills(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_user_fills_producers,
                hl_user_fills_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_user_fills_producers, hl_user_fills_created, prod);
            Ok(stream)
        })
    }

    fn subscribe_user_ledger(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_user_ledger_producers,
                hl_user_ledger_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_user_ledger_producers, hl_user_ledger_created, prod);
            Ok(stream)
        })
    }

    fn subscribe_user_fundings(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_user_fundings_producers,
                hl_user_fundings_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_user_fundings_producers, hl_user_fundings_created, prod);
            Ok(stream)
        })
    }

    fn subscribe_user_twap_slice_fills(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_user_twap_slice_fills_producers,
                hl_user_twap_slice_fills_created,
                ..
            } = &mut *st;
            push_hl_producer(
                hl_user_twap_slice_fills_producers,
                hl_user_twap_slice_fills_created,
                prod,
            );
            Ok(stream)
        })
    }

    fn subscribe_twap_states(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_twap_states_producers,
                hl_twap_states_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_twap_states_producers, hl_twap_states_created, prod);
            Ok(stream)
        })
    }

    fn subscribe_user_twap_history(
        &self,
        _routes: Vec<VenueRoute>,
        _address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_user_twap_history_producers,
                hl_user_twap_history_created,
                ..
            } = &mut *st;
            push_hl_producer(
                hl_user_twap_history_producers,
                hl_user_twap_history_created,
                prod,
            );
            Ok(stream)
        })
    }

    fn subscribe_fast_contexts(
        &self,
        _routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            let (prod, stream) = data_stream_channel(64);
            let mut st = self.state.write();
            let InMemoryMarketState {
                hl_fast_ctx_producers,
                hl_fast_ctx_created,
                ..
            } = &mut *st;
            push_hl_producer(hl_fast_ctx_producers, hl_fast_ctx_created, prod);
            Ok(stream)
        })
    }
}
