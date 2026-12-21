use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use data_core::{
    download::BoxFuture,
    stream::{DataStream, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use parking_lot::RwLock;
use smol_str::SmolStr;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    calendar::{CalendarSourceTier, MarketCalendarState, test_default_calendar},
    domains::{
        CalendarDate, CryptoEtfSnapshot, DEFAULT_CALENDAR_HISTORY_LIMIT, EconomicCalendarDetail,
        EconomicCalendarRange, EconomicCalendarSnapshot, FearAndGreedSnapshot,
        MAX_CALENDAR_HISTORY_LIMIT, MAX_CALENDAR_RANGE_DAYS, MarketIndexEvent,
        MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog, NewsEvent,
        PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate, WalletChain, WalletSelection,
        WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XSelectionStatus, XUserProfile,
        compare_calendar_events, compare_wallet_selections,
    },
    error::{KytrixError, MutationOutcome},
    ports::{
        KytrixAuthService, KytrixDataSource, LoginCompletion, MarketCalendarSource, MediaStore,
    },
    session::{
        AccountIdentity, AuthSessionState, LinkedIdentity, LoginFlowStarted, OAuthProvider,
        PlanCode, SessionEntitlements,
    },
};

pub struct InMemoryKytrixState {
    pub portal_url: SmolStr,
    pub etf: Result<Option<CryptoEtfSnapshot>, KytrixError>,
    pub market_indices_catalog: Result<Option<MarketIndicesCatalog>, KytrixError>,
    pub calendar: Result<Option<EconomicCalendarSnapshot>, KytrixError>,
    pub calendar_ranges:
        AHashMap<(CalendarDate, CalendarDate), Result<EconomicCalendarRange, KytrixError>>,
    pub calendar_details: AHashMap<SmolStr, Result<EconomicCalendarDetail, KytrixError>>,
    pub calendar_range_calls: Vec<(CalendarDate, CalendarDate)>,
    pub calendar_detail_calls: Vec<(SmolStr, Option<SmolStr>, Option<u16>)>,
    pub fear_and_greed: Result<Option<FearAndGreedSnapshot>, KytrixError>,
    pub pizza: Result<Option<PentagonPizzaIndexSnapshot>, KytrixError>,
    pub eth_selections: Result<Vec<WalletSelection>, KytrixError>,
    pub sol_selections: Result<Vec<WalletSelection>, KytrixError>,
    pub x_selections: Result<Vec<XSelection>, KytrixError>,
    pub x_search: Result<Vec<XUserProfile>, KytrixError>,
    pub x_posts: Result<XPostsBatch, KytrixError>,
    pub media: AHashMap<SmolStr, Bytes>,
    pub index_intraday: AHashMap<SmolStr, MarketIndexIntradaySeries>,
    pub index_quotes: AHashMap<SmolStr, MarketIndexQuote>,
    pub etf_producers: Vec<StreamProducer<CryptoEtfSnapshot>>,
    pub market_indices_catalog_producers: Vec<StreamProducer<MarketIndicesCatalog>>,
    pub calendar_producers: Vec<StreamProducer<EconomicCalendarSnapshot>>,
    pub fear_and_greed_producers: Vec<StreamProducer<FearAndGreedSnapshot>>,
    pub pizza_producers: Vec<StreamProducer<PentagonPizzaIndexSnapshot>>,
    pub news_producers: Vec<StreamProducer<NewsEvent>>,
    pub index_producers: Vec<StreamProducer<MarketIndexEvent>>,
    pub shipping_producers: Vec<StreamProducer<ShippingUpdate>>,
    pub eth_producers: Vec<StreamProducer<WalletTransfer>>,
    pub sol_producers: Vec<StreamProducer<WalletTransfer>>,
    pub x_producers: Vec<StreamProducer<XFeedEvent>>,
}

impl Default for InMemoryKytrixState {
    fn default() -> Self {
        Self {
            portal_url: SmolStr::new_static("https://account.kytrix.xyz"),
            etf: Ok(None),
            market_indices_catalog: Ok(None),
            calendar: Ok(None),
            calendar_ranges: AHashMap::new(),
            calendar_details: AHashMap::new(),
            calendar_range_calls: Vec::new(),
            calendar_detail_calls: Vec::new(),
            fear_and_greed: Ok(None),
            pizza: Ok(None),
            eth_selections: Ok(Vec::new()),
            sol_selections: Ok(Vec::new()),
            x_selections: Ok(Vec::new()),
            x_search: Ok(Vec::new()),
            x_posts: Ok(XPostsBatch::default()),
            media: AHashMap::new(),
            index_intraday: AHashMap::new(),
            index_quotes: AHashMap::new(),
            etf_producers: Vec::new(),
            market_indices_catalog_producers: Vec::new(),
            calendar_producers: Vec::new(),
            fear_and_greed_producers: Vec::new(),
            pizza_producers: Vec::new(),
            news_producers: Vec::new(),
            index_producers: Vec::new(),
            shipping_producers: Vec::new(),
            eth_producers: Vec::new(),
            sol_producers: Vec::new(),
            x_producers: Vec::new(),
        }
    }
}

pub struct InMemoryKytrixHub {
    portal_url: SmolStr,
    session_tx: watch::Sender<AuthSessionState>,
    entitlements_tx: watch::Sender<Option<SessionEntitlements>>,
    calendar_tx: watch::Sender<Arc<MarketCalendarState>>,
    calendar_refresh_calls: AtomicUsize,
    pub state: RwLock<InMemoryKytrixState>,
}

impl Default for InMemoryKytrixHub {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryKytrixHub {
    pub fn new() -> Self {
        let (session_tx, _) = watch::channel(AuthSessionState::SignedOut);
        let (entitlements_tx, _) = watch::channel(None);
        let (calendar_tx, _) = watch::channel(Arc::new(MarketCalendarState {
            calendar: test_default_calendar(),
            generation: 1,
            source_tier: CalendarSourceTier::EmbeddedBaseline,
            syncing: false,
            last_synced_at_ms: None,
            last_error: None,
        }));
        Self {
            portal_url: SmolStr::new_static("https://account.kytrix.xyz"),
            session_tx,
            entitlements_tx,
            calendar_tx,
            calendar_refresh_calls: AtomicUsize::new(0),
            state: RwLock::new(InMemoryKytrixState::default()),
        }
    }

    pub fn set_session(&self, state: AuthSessionState) {
        let _ = self.session_tx.send_replace(state);
    }

    pub fn set_entitlements(&self, entitlements: Option<SessionEntitlements>) {
        let _ = self.entitlements_tx.send_replace(entitlements);
    }

    pub fn set_market_calendar(&self, mut state: MarketCalendarState) {
        let current = self.calendar_tx.borrow();
        let next_generation = if !Arc::ptr_eq(&current.calendar, &state.calendar) {
            if state.generation > current.generation {
                state.generation
            } else {
                current.generation + 1
            }
        } else {
            current.generation
        };
        drop(current);
        state.generation = next_generation;
        let _ = self.calendar_tx.send_replace(Arc::new(state));
    }

    pub fn calendar_refresh_calls(&self) -> usize {
        self.calendar_refresh_calls.load(Ordering::Acquire)
    }

    pub fn publish_market_index_quote(&self, quote: MarketIndexQuote) {
        let mut st = self.state.write();
        st.index_quotes.insert(quote.code.clone(), quote.clone());
        let event = MarketIndexEvent::Quote(quote);
        st.index_producers.retain(|producer| {
            !producer.is_closed() && {
                let _ = producer.try_push(event.clone());
                true
            }
        });
    }

    pub fn publish_market_index_intraday(&self, series: MarketIndexIntradaySeries) {
        let mut st = self.state.write();
        st.index_intraday
            .insert(series.code.clone(), series.clone());
        let event = MarketIndexEvent::Intraday(series);
        st.index_producers.retain(|producer| {
            !producer.is_closed() && {
                let _ = producer.try_push(event.clone());
                true
            }
        });
    }
}

impl KytrixAuthService for InMemoryKytrixHub {
    fn session_state(&self) -> AuthSessionState {
        self.session_tx.borrow().clone()
    }

    fn subscribe_session(&self) -> watch::Receiver<AuthSessionState> {
        self.session_tx.subscribe()
    }

    fn account_portal_url(&self) -> &str {
        self.portal_url.as_str()
    }

    fn start_browser_login(
        &self,
    ) -> BoxFuture<'_, Result<(LoginFlowStarted, LoginCompletion), KytrixError>> {
        let url = SmolStr::new(format!("{}/login", self.portal_url));
        let identity = AccountIdentity {
            user_id: SmolStr::new_static("00000000-0000-0000-0000-000000000001"),
            display_name: SmolStr::new_static("Kytrix Test User"),
            plan: PlanCode::Pro,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::Google,
                display_handle: Some(SmolStr::new_static("user@example.com")),
            }],
        };
        let tx = self.session_tx.clone();
        Box::pin(async move {
            let started = LoginFlowStarted { authorize_url: url };
            let completion: BoxFuture<'static, Result<AccountIdentity, KytrixError>> =
                Box::pin(async move {
                    let _ = tx.send_replace(AuthSessionState::SignedIn(identity.clone()));
                    Ok(identity)
                });
            Ok((started, completion))
        })
    }

    fn cancel_pending_login(&self) {}

    fn restore_session(&self) -> BoxFuture<'_, Result<AuthSessionState, KytrixError>> {
        let current = self.session_tx.borrow().clone();
        Box::pin(async move { Ok(current) })
    }

    fn dashboard_handoff_url(&self) -> BoxFuture<'_, Result<SmolStr, KytrixError>> {
        let url = SmolStr::new(format!("{}/account#test", self.portal_url));
        Box::pin(async move { Ok(url) })
    }

    fn sign_out(&self) -> BoxFuture<'_, Result<(), KytrixError>> {
        let _ = self.session_tx.send_replace(AuthSessionState::SignedOut);
        Box::pin(async { Ok(()) })
    }
}

fn subscribe_snapshot_stream<T: Clone>(
    slot: &Result<Option<T>, KytrixError>,
    producers: &mut Vec<StreamProducer<T>>,
) -> Result<DataStream<T>, KytrixError> {
    let initial = slot.as_ref().map_err(Clone::clone)?;
    let (prod, stream) = data_stream_channel(64);
    if let Some(snapshot) = initial {
        let _ = prod.try_push(snapshot.clone());
    }
    producers.push(prod);
    Ok(stream)
}

impl KytrixDataSource for InMemoryKytrixHub {
    fn account_portal_url(&self) -> &str {
        self.portal_url.as_str()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.entitlements_tx.subscribe()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            etf, etf_producers, ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(etf, etf_producers);
        Box::pin(async move { res })
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            market_indices_catalog,
            market_indices_catalog_producers,
            ..
        } = &mut *st;
        let res =
            subscribe_snapshot_stream(market_indices_catalog, market_indices_catalog_producers);
        Box::pin(async move { res })
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            calendar,
            calendar_producers,
            ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(calendar, calendar_producers);
        Box::pin(async move { res })
    }

    fn fetch_economic_calendar_range(
        &self,
        from: CalendarDate,
        to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        let res = (|| {
            let mut st = self.state.write();
            st.calendar_range_calls.push((from, to));
            if !from.is_valid() {
                return Err(KytrixError::InvalidArgument {
                    reason: SmolStr::new_static("invalid calendar range start date"),
                });
            }
            if !to.is_valid() {
                return Err(KytrixError::InvalidArgument {
                    reason: SmolStr::new_static("invalid calendar range end date"),
                });
            }
            if from > to {
                return Err(KytrixError::InvalidArgument {
                    reason: SmolStr::new_static("calendar range start must not exceed end"),
                });
            }
            if from
                .days_until(to)
                .is_none_or(|days| days > MAX_CALENDAR_RANGE_DAYS)
            {
                return Err(KytrixError::InvalidArgument {
                    reason: SmolStr::new_static("calendar range exceeds maximum 93 days"),
                });
            }
            if let Some(entry) = st.calendar_ranges.get(&(from, to)) {
                return entry.clone();
            }
            match &st.calendar {
                Err(err) => Err(err.clone()),
                Ok(Some(snapshot)) => {
                    let mut events: Vec<_> = snapshot
                        .events
                        .iter()
                        .filter(|ev| ev.date >= from && ev.date <= to)
                        .cloned()
                        .collect();
                    events.sort_by(compare_calendar_events);
                    Ok(EconomicCalendarRange {
                        from,
                        to,
                        events,
                        fetched_at_ms: snapshot.updated_at_ms,
                    })
                }
                Ok(None) => Ok(EconomicCalendarRange {
                    from,
                    to,
                    events: Vec::new(),
                    fetched_at_ms: UnixMillis::ZERO,
                }),
            }
        })();
        Box::pin(async move { res })
    }

    fn fetch_economic_calendar_detail(
        &self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        let res = (|| {
            let mut st = self.state.write();
            st.calendar_detail_calls
                .push((event_id.clone(), series_id.clone(), history_limit));
            let trimmed_event_id = event_id.trim();
            if trimmed_event_id.is_empty()
                || trimmed_event_id.len() > 128
                || trimmed_event_id.chars().any(char::is_control)
            {
                return Err(KytrixError::InvalidArgument {
                    reason: SmolStr::new_static("invalid calendar event_id"),
                });
            }
            let trimmed_series_id = match &series_id {
                Some(raw) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 128
                        || trimmed.chars().any(char::is_control)
                    {
                        return Err(KytrixError::InvalidArgument {
                            reason: SmolStr::new_static("invalid calendar series_id"),
                        });
                    }
                    Some(trimmed)
                }
                None => None,
            };
            if let Some(limit) = history_limit
                && (limit == 0 || limit > MAX_CALENDAR_HISTORY_LIMIT)
            {
                return Err(KytrixError::InvalidArgument {
                    reason: SmolStr::new_static("invalid calendar history_limit"),
                });
            }
            let found = st
                .calendar_details
                .get(trimmed_event_id)
                .or_else(|| trimmed_series_id.and_then(|sid| st.calendar_details.get(sid)))
                .cloned();
            match found {
                Some(Ok(mut detail)) => {
                    let cap = usize::from(history_limit.unwrap_or(DEFAULT_CALENDAR_HISTORY_LIMIT));
                    detail.history.truncate(cap);
                    Ok(detail)
                }
                Some(Err(err)) => Err(err),
                None => Err(KytrixError::NotFound),
            }
        })();
        Box::pin(async move { res })
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            fear_and_greed,
            fear_and_greed_producers,
            ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(fear_and_greed, fear_and_greed_producers);
        Box::pin(async move { res })
    }

    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>> {
        let mut st = self.state.write();
        let InMemoryKytrixState {
            pizza,
            pizza_producers,
            ..
        } = &mut *st;
        let res = subscribe_snapshot_stream(pizza, pizza_producers);
        Box::pin(async move { res })
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().news_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        let mut st = self.state.write();
        let (prod, stream) = data_stream_channel(2048);
        let mut seen = AHashSet::with_capacity(codes.len());
        for code in codes {
            if !seen.insert(code.clone()) {
                continue;
            }
            if let Some(series) = st.index_intraday.get(&code) {
                let _ = prod.try_push(MarketIndexEvent::Intraday(series.clone()));
            }
            if let Some(quote) = st.index_quotes.get(&code) {
                let _ = prod.try_push(MarketIndexEvent::Quote(quote.clone()));
            }
        }
        st.index_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn subscribe_shipping_chokepoint(
        &self,
        _area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().shipping_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        let res = match chain {
            WalletChain::Ethereum => self.state.read().eth_selections.clone(),
            WalletChain::Solana => self.state.read().sol_selections.clone(),
        };
        Box::pin(async move { res })
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        let item = WalletSelection {
            address: address.clone(),
            created_at_ms: UnixMillis::new(1_700_000_000_000).unwrap_or(UnixMillis::ZERO),
        };
        let mut st = self.state.write();
        let target = match chain {
            WalletChain::Ethereum => &mut st.eth_selections,
            WalletChain::Solana => &mut st.sol_selections,
        };
        let outcome = match target {
            Ok(list) => {
                if !list.iter().any(|s| s.address == address) {
                    list.push(item);
                    list.sort_by(compare_wallet_selections);
                }
                list.clone()
            }
            Err(_) => vec![item],
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        let mut st = self.state.write();
        let target = match chain {
            WalletChain::Ethereum => &mut st.eth_selections,
            WalletChain::Solana => &mut st.sol_selections,
        };
        let outcome = match target {
            Ok(list) => {
                list.retain(|s| s.address != address);
                list.clone()
            }
            Err(_) => Vec::new(),
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        match chain {
            WalletChain::Ethereum => self.state.write().eth_producers.push(prod),
            WalletChain::Solana => self.state.write().sol_producers.push(prod),
        }
        Box::pin(async move { Ok(stream) })
    }

    fn search_x_users(
        &self,
        _query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
        let res = self.state.read().x_search.clone();
        Box::pin(async move { res })
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        let res = self.state.read().x_selections.clone();
        Box::pin(async move { res })
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        let now = UnixMillis::new(1_700_000_000_000).unwrap_or(UnixMillis::ZERO);
        let item = XSelection {
            x_user_id,
            status: XSelectionStatus::Pending,
            created_at_ms: now,
            updated_at_ms: now,
            profile: None,
        };
        let mut st = self.state.write();
        let outcome = match &mut st.x_selections {
            Ok(list) => {
                if !list.iter().any(|s| s.x_user_id == x_user_id) {
                    list.push(item);
                }
                list.clone()
            }
            Err(_) => vec![item],
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        let mut st = self.state.write();
        let outcome = match &mut st.x_selections {
            Ok(list) => {
                list.retain(|s| s.x_user_id != x_user_id);
                list.clone()
            }
            Err(_) => Vec::new(),
        };
        Box::pin(async move { MutationOutcome::Confirmed(outcome) })
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        let res = self.state.read().x_posts.clone().map(|mut batch| {
            if let Some(uid) = x_user_id {
                batch.posts.retain(|p| p.content.x_user_id == uid);
            }
            if let Some(lim) = limit {
                batch.posts.truncate(usize::from(lim));
            }
            batch
        });
        Box::pin(async move { res })
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        let (prod, stream) = data_stream_channel(64);
        self.state.write().x_producers.push(prod);
        Box::pin(async move { Ok(stream) })
    }
}

impl MediaStore for InMemoryKytrixHub {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        _bypass_cache: bool,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        let res = self
            .state
            .read()
            .media
            .get(url)
            .cloned()
            .ok_or(KytrixError::NotFound);
        Box::pin(async move { res })
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        self.state.write().media.remove(url);
        Box::pin(async {})
    }
}

impl MarketCalendarSource for InMemoryKytrixHub {
    fn current(&self) -> Arc<MarketCalendarState> {
        Arc::clone(&self.calendar_tx.borrow())
    }

    fn subscribe(&self) -> watch::Receiver<Arc<MarketCalendarState>> {
        self.calendar_tx.subscribe()
    }

    fn refresh_now(&self) {
        self.calendar_refresh_calls.fetch_add(1, Ordering::AcqRel);
    }
}
