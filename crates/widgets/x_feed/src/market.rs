use std::{collections::VecDeque, sync::Arc};

use ahash::{AHashMap, AHashSet};
use data_core::stream::StreamEvent;
use market_model::{
    instrument::ListingKey,
    market::{Adjustment, Candle, CandleQuery, EquitySnapshot, Ticker, TimeFrame},
    ports::{CatalogReader, MarketDataSource},
    venue::{VenueId, VenueMask, VenueRoute},
};
use rust_decimal::prelude::ToPrimitive;
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::mpsc};
use ui::{kit::icon::IconName, runtime::types::Dispatcher};
use widget::{async_bridge::StreamScope, services::VenueStateTracker};

use crate::{
    config::XFeedMarketConfig, entities::SpotCatalogIndex, ui_types::VenueConnectionSummary,
};

pub const MAX_LIVE_TICKER_SUBS: usize = 12;
pub const MAX_INFLIGHT_CANDLES: usize = 3;
pub const CANDLE_CACHE_TTL_MS: i64 = 180_000;
pub const CANDLE_FAILURE_BACKOFF_MS: i64 = 30_000;
pub const CANDLE_LIMIT_24H: usize = 48;
pub const CANDLE_BAR_DURATION_MS: i64 = 1_800_000;
pub const MAX_CANDLE_CACHE_ENTRIES: usize = 128;
pub const MAX_QUOTE_CACHE_ENTRIES: usize = 2_048;
pub const HL_CANDLE_MAX_PER_MIN: usize = 12;
pub const HL_CANDLE_WINDOW_MS: i64 = 60_000;
pub const EQUITY_SNAPSHOT_BATCH_LIMIT: usize = 64;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum MarketSlot {
    PrimeCrypto(VenueRoute),
    PrimeEquities(VenueRoute),
    TickerSub(ListingKey),
    CandleFetch(ListingKey),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotQuote {
    pub last: f64,
    pub open_or_prev_close: f64,
    pub change_pct: f64,
    pub timestamp_ms: i64,
    pub version: u64,
}

impl SpotQuote {
    pub fn from_ticker(ticker: &Ticker, version: u64) -> Option<Self> {
        let last = ticker.last.to_f64()?;
        if !(last.is_finite() && last > 0.0) {
            return None;
        }
        let open = ticker
            .open
            .to_f64()
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(last);
        let change_pct = if open > 0.0 {
            let pct = ((last - open) / open) * 100.0;
            if pct.is_finite() { pct } else { 0.0 }
        } else {
            0.0
        };
        Some(Self {
            last,
            open_or_prev_close: open,
            change_pct,
            timestamp_ms: ticker.timestamp.as_i64(),
            version,
        })
    }

    pub fn from_equity_snapshot(snap: &EquitySnapshot, version: u64) -> Option<Self> {
        let last = snap.last.to_f64()?;
        if !(last.is_finite() && last > 0.0) {
            return None;
        }
        let prev = snap
            .prev_close
            .and_then(|d| d.to_f64())
            .filter(|v| v.is_finite() && *v > 0.0)
            .or_else(|| {
                snap.open
                    .and_then(|d| d.to_f64())
                    .filter(|v| v.is_finite() && *v > 0.0)
            })
            .unwrap_or(last);
        let change_pct = snap
            .change_pct
            .and_then(|d| d.to_f64())
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| {
                if prev > 0.0 {
                    let pct = ((last - prev) / prev) * 100.0;
                    if pct.is_finite() { pct } else { 0.0 }
                } else {
                    0.0
                }
            });
        Some(Self {
            last,
            open_or_prev_close: prev,
            change_pct,
            timestamp_ms: snap.timestamp.as_i64(),
            version,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SparklinePoint {
    pub timestamp_ms: i64,
    pub price: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SparklineSeries {
    pub points: Vec<SparklinePoint>,
    pub open_ref: f64,
    pub window_start_ms: i64,
    pub window_end_ms: i64,
    pub fetched_at_ms: i64,
    pub version: u64,
}

impl SparklineSeries {
    pub fn from_candles(candles: &[Candle], fetched_at_ms: i64, version: u64) -> Option<Self> {
        let mut sorted: Vec<&Candle> = candles.iter().collect();
        sorted.sort_unstable_by_key(|c| c.open_time);

        let mut points: Vec<SparklinePoint> = Vec::with_capacity(sorted.len());
        let mut open_ref = 0.0_f64;
        for c in sorted {
            let Some(close) = c.close.to_f64() else {
                continue;
            };
            if !(close.is_finite() && close > 0.0) {
                continue;
            }
            if points.is_empty() {
                open_ref = c
                    .open
                    .to_f64()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(close);
            }
            let ts = c.open_time.as_i64();
            if let Some(last) = points.last_mut()
                && last.timestamp_ms == ts
            {
                last.price = close;
            } else {
                points.push(SparklinePoint {
                    timestamp_ms: ts,
                    price: close,
                });
            }
        }

        if points.is_empty() {
            return None;
        }
        let window_start_ms = points[0].timestamp_ms;
        let last_ts = points[points.len() - 1].timestamp_ms;
        let window_end_ms = last_ts.saturating_add(CANDLE_BAR_DURATION_MS).max(last_ts);
        Some(Self {
            points,
            open_ref,
            window_start_ms,
            window_end_ms,
            fetched_at_ms,
            version,
        })
    }

    pub fn patch_live_price(&mut self, price: f64, timestamp_ms: i64) -> bool {
        if !(price.is_finite() && price > 0.0) || self.points.is_empty() {
            return false;
        }
        let changed = match self.points.last_mut() {
            Some(last) => {
                let diff = (last.price - price).abs() > 1e-12;
                last.price = price;
                if timestamp_ms > self.window_end_ms {
                    self.window_end_ms = timestamp_ms;
                }
                diff
            }
            None => false,
        };
        if changed {
            self.version = self.version.wrapping_add(1).max(1);
        }
        changed
    }

    pub fn is_expired(&self, now_ms: i64) -> bool {
        now_ms.saturating_sub(self.fetched_at_ms) >= CANDLE_CACHE_TTL_MS
    }
}

#[derive(Clone, Debug)]
pub enum MarketStreamMessage {
    AllTickers {
        route: VenueRoute,
        tickers: Vec<Ticker>,
    },
    EquitySnapshots {
        snapshots: Vec<EquitySnapshot>,
    },
    LiveTicker(Ticker),
    CandlesLoaded {
        listing: ListingKey,
        candles: Vec<Candle>,
        fetched_at_ms: i64,
    },
    CandlesFailed {
        listing: ListingKey,
        failed_at_ms: i64,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MarketPollDelta {
    pub quotes_changed: bool,
    pub sparklines_changed: bool,
}

pub struct MarketFeedController {
    scope: StreamScope<MarketSlot>,
    dispatcher: Dispatcher,
    tx: mpsc::UnboundedSender<MarketStreamMessage>,
    rx: mpsc::UnboundedReceiver<MarketStreamMessage>,
    catalog_index: SpotCatalogIndex,
    last_catalog_gen: u64,
    last_venue_gen: u64,
    last_market_cfg: XFeedMarketConfig,
    connected_venues: VenueMask,
    resolution_gen: u64,
    quotes: AHashMap<ListingKey, SpotQuote>,
    quote_order: VecDeque<ListingKey>,
    sparklines: AHashMap<ListingKey, SparklineSeries>,
    sparkline_order: VecDeque<ListingKey>,
    candle_failed_at: AHashMap<ListingKey, i64>,
    primed_crypto_routes: AHashSet<VenueRoute>,
    primed_equity_listings: AHashSet<ListingKey>,
    active_ticker_subs: Vec<ListingKey>,
    inflight_candles: AHashSet<ListingKey>,
    pending_candle_queue: VecDeque<ListingKey>,
    hl_candle_timestamps: VecDeque<i64>,
    version_counter: u64,
    quotes_version: u64,
    sparklines_version: u64,
}

impl MarketFeedController {
    pub fn new(runtime: Handle, dispatcher: Dispatcher) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            scope: StreamScope::new(runtime),
            dispatcher,
            tx,
            rx,
            catalog_index: SpotCatalogIndex::empty(0),
            last_catalog_gen: 0,
            last_venue_gen: 0,
            last_market_cfg: XFeedMarketConfig::default(),
            connected_venues: VenueMask::EMPTY,
            resolution_gen: 0,
            quotes: AHashMap::new(),
            quote_order: VecDeque::new(),
            sparklines: AHashMap::new(),
            sparkline_order: VecDeque::new(),
            candle_failed_at: AHashMap::new(),
            primed_crypto_routes: AHashSet::new(),
            primed_equity_listings: AHashSet::new(),
            active_ticker_subs: Vec::new(),
            inflight_candles: AHashSet::new(),
            pending_candle_queue: VecDeque::new(),
            hl_candle_timestamps: VecDeque::new(),
            version_counter: 1,
            quotes_version: 0,
            sparklines_version: 0,
        }
    }

    pub fn catalog_index(&self) -> &SpotCatalogIndex {
        &self.catalog_index
    }

    pub const fn resolution_gen(&self) -> u64 {
        self.resolution_gen
    }

    pub const fn quotes_version(&self) -> u64 {
        self.quotes_version
    }

    pub const fn sparklines_version(&self) -> u64 {
        self.sparklines_version
    }

    pub const fn connected_venues(&self) -> VenueMask {
        self.connected_venues
    }

    pub fn quote_for(&self, listing: &ListingKey) -> Option<&SpotQuote> {
        self.quotes.get(listing)
    }

    pub fn sparkline_for(&self, listing: &ListingKey) -> Option<&SparklineSeries> {
        self.sparklines.get(listing)
    }

    pub fn active_ticker_sub_count(&self) -> usize {
        self.active_ticker_subs.len()
    }

    pub fn inflight_candle_count(&self) -> usize {
        self.inflight_candles.len()
    }

    pub fn pending_candle_count(&self) -> usize {
        self.pending_candle_queue.len()
    }

    pub fn hl_recent_candle_requests(&self, now_ms: i64) -> usize {
        self.hl_candle_timestamps
            .iter()
            .filter(|&&t| now_ms.saturating_sub(t) < HL_CANDLE_WINDOW_MS)
            .count()
    }

    pub fn venue_summaries(
        &self,
        market_cfg: &XFeedMarketConfig,
    ) -> (Vec<VenueConnectionSummary>, VenueConnectionSummary) {
        let ordered = market_cfg.crypto_spot_priority_deduped();
        let crypto = ordered
            .iter()
            .enumerate()
            .map(|(idx, &cv)| VenueConnectionSummary {
                venue: cv.venue_id(),
                display_name_key: cv.display_name_key(),
                brand_icon: cv.brand_icon(),
                connected: self.connected_venues.contains(cv.venue_id()),
                enabled: true,
                can_move_up: idx > 0,
                can_move_down: idx + 1 < ordered.len(),
            })
            .collect();
        let equities = VenueConnectionSummary {
            venue: VenueId::Longbridge,
            display_name_key: VenueId::Longbridge.display_name_key(),
            brand_icon: IconName::BrandLongbridge,
            connected: self.connected_venues.contains(VenueId::Longbridge),
            enabled: market_cfg.us_equities_enabled,
            can_move_up: false,
            can_move_down: false,
        };
        (crypto, equities)
    }

    pub fn sync_catalog(
        &mut self,
        catalog: Option<&dyn CatalogReader>,
        venue_states: &VenueStateTracker,
        market_cfg: &XFeedMarketConfig,
    ) -> bool {
        let mut connected = VenueMask::EMPTY;
        for venue in [
            VenueId::Binance,
            VenueId::Okx,
            VenueId::Hyperliquid,
            VenueId::Longbridge,
        ] {
            if venue_states.is_loaded(venue) {
                connected.insert(venue);
            }
        }
        let venue_gen = venue_states.generation();
        let snapshot = catalog.map(CatalogReader::snapshot);
        let catalog_gen = snapshot.as_ref().map_or(0, |s| s.generation());

        if catalog_gen == self.last_catalog_gen
            && venue_gen == self.last_venue_gen
            && connected == self.connected_venues
            && *market_cfg == self.last_market_cfg
            && self.resolution_gen != 0
        {
            return false;
        }

        let disconnected = self.connected_venues.difference(connected);
        self.last_catalog_gen = catalog_gen;
        self.last_venue_gen = venue_gen;
        self.last_market_cfg = market_cfg.clone();
        self.connected_venues = connected;
        self.resolution_gen = self.resolution_gen.wrapping_add(1).max(1);

        if !disconnected.is_empty() {
            self.purge_disconnected_venues(disconnected);
        }

        self.catalog_index = match snapshot {
            Some(snap) if !connected.is_empty() => {
                SpotCatalogIndex::build(snap.as_ref(), connected, market_cfg, self.resolution_gen)
            }
            _ => SpotCatalogIndex::empty(self.resolution_gen),
        };
        true
    }

    fn purge_disconnected_venues(&mut self, disconnected: VenueMask) {
        self.primed_crypto_routes
            .retain(|r| !disconnected.contains(r.venue));
        self.primed_equity_listings
            .retain(|k| !disconnected.contains(k.route.venue));

        let mut drop_subs = Vec::new();
        self.active_ticker_subs.retain(|k| {
            if disconnected.contains(k.route.venue) {
                drop_subs.push(k.clone());
                false
            } else {
                true
            }
        });
        for key in drop_subs {
            self.scope.stop(&MarketSlot::TickerSub(key));
        }

        let mut drop_inflight = Vec::new();
        self.inflight_candles.retain(|k| {
            if disconnected.contains(k.route.venue) {
                drop_inflight.push(k.clone());
                false
            } else {
                true
            }
        });
        for key in drop_inflight {
            self.scope.stop(&MarketSlot::CandleFetch(key));
        }
        self.pending_candle_queue
            .retain(|k| !disconnected.contains(k.route.venue));
        self.quotes
            .retain(|k, _| !disconnected.contains(k.route.venue));
        self.quote_order
            .retain(|k| !disconnected.contains(k.route.venue));
        self.sparklines
            .retain(|k, _| !disconnected.contains(k.route.venue));
        self.sparkline_order
            .retain(|k| !disconnected.contains(k.route.venue));
        self.candle_failed_at
            .retain(|k, _| !disconnected.contains(k.route.venue));
        self.quotes_version = self.quotes_version.wrapping_add(1).max(1);
        self.sparklines_version = self.sparklines_version.wrapping_add(1).max(1);
    }

    pub fn prime_connected_crypto_routes(&mut self, market: &Arc<dyn MarketDataSource>) {
        let routes: Vec<VenueRoute> = self
            .catalog_index
            .crypto_routes()
            .iter()
            .filter(|r| {
                self.connected_venues.contains(r.venue) && !self.primed_crypto_routes.contains(*r)
            })
            .cloned()
            .collect();
        for route in routes {
            self.primed_crypto_routes.insert(route.clone());
            let market = Arc::clone(market);
            let tx = self.tx.clone();
            let disp = self.dispatcher.clone();
            let route_for_task = route.clone();
            self.scope.start_or_replace(
                MarketSlot::PrimeCrypto(route),
                move |_epoch, cancel| async move {
                    let res = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        r = market.all_tickers(route_for_task.clone()) => r,
                    };
                    if cancel.is_cancelled() {
                        return;
                    }
                    if let Ok(tickers) = res
                        && tx
                            .send(MarketStreamMessage::AllTickers {
                                route: route_for_task,
                                tickers,
                            })
                            .is_ok()
                    {
                        disp.wake();
                    }
                },
            );
        }
    }

    pub fn prime_equity_listings(
        &mut self,
        listings: &[ListingKey],
        market: &Arc<dyn MarketDataSource>,
    ) {
        if !self.connected_venues.contains(VenueId::Longbridge) {
            return;
        }
        let mut by_route: AHashMap<VenueRoute, Vec<ListingKey>> = AHashMap::new();
        for key in listings {
            if key.route.venue != VenueId::Longbridge {
                continue;
            }
            if self.primed_equity_listings.contains(key) || self.quotes.contains_key(key) {
                continue;
            }
            let entry = by_route.entry(key.route.clone()).or_default();
            if entry.len() < EQUITY_SNAPSHOT_BATCH_LIMIT {
                self.primed_equity_listings.insert(key.clone());
                entry.push(key.clone());
            }
        }
        for (route, batch) in by_route {
            if batch.is_empty() {
                continue;
            }
            let market = Arc::clone(market);
            let tx = self.tx.clone();
            let disp = self.dispatcher.clone();
            self.scope.start_or_replace(
                MarketSlot::PrimeEquities(route),
                move |_epoch, cancel| async move {
                    let res = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        r = market.batch_equity_snapshots(batch) => r,
                    };
                    if cancel.is_cancelled() {
                        return;
                    }
                    if let Ok(snapshots) = res
                        && tx
                            .send(MarketStreamMessage::EquitySnapshots { snapshots })
                            .is_ok()
                    {
                        disp.wake();
                    }
                },
            );
        }
    }

    pub fn sync_visible_listings(
        &mut self,
        visible_listings: &[ListingKey],
        market: Option<&Arc<dyn MarketDataSource>>,
        now_ms: i64,
    ) {
        let Some(market) = market else {
            return;
        };

        self.prime_connected_crypto_routes(market);

        let mut unique_visible: Vec<ListingKey> = Vec::with_capacity(visible_listings.len());
        for key in visible_listings {
            if !self.connected_venues.contains(key.route.venue) {
                continue;
            }
            if !unique_visible.contains(key) {
                unique_visible.push(key.clone());
            }
        }

        self.prime_equity_listings(&unique_visible, market);

        for key in unique_visible.iter().take(MAX_LIVE_TICKER_SUBS) {
            if let Some(pos) = self.active_ticker_subs.iter().position(|k| k == key) {
                let item = self.active_ticker_subs.remove(pos);
                self.active_ticker_subs.push(item);
                continue;
            }
            while self.active_ticker_subs.len() >= MAX_LIVE_TICKER_SUBS {
                let evicted = self.active_ticker_subs.remove(0);
                self.scope.stop(&MarketSlot::TickerSub(evicted));
            }
            self.active_ticker_subs.push(key.clone());
            self.spawn_ticker_sub(key.clone(), market);
        }

        for key in &unique_visible {
            let needs_fetch = match self.sparklines.get(key) {
                Some(series) => series.is_expired(now_ms),
                None => true,
            };
            if !needs_fetch {
                continue;
            }
            if self.inflight_candles.contains(key) {
                continue;
            }
            if let Some(&failed_ms) = self.candle_failed_at.get(key)
                && now_ms.saturating_sub(failed_ms) < CANDLE_FAILURE_BACKOFF_MS
            {
                continue;
            }
            if !self.pending_candle_queue.contains(key) {
                self.pending_candle_queue.push_back(key.clone());
            }
        }

        self.pump_candle_queue(market, now_ms);
    }

    fn spawn_ticker_sub(&mut self, key: ListingKey, market: &Arc<dyn MarketDataSource>) {
        let market = Arc::clone(market);
        let tx = self.tx.clone();
        let disp = self.dispatcher.clone();
        let key_for_task = key.clone();
        self.scope.start_or_replace(
            MarketSlot::TickerSub(key),
            move |_epoch, cancel| async move {
                let stream_res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    res = market.subscribe_ticker(key_for_task) => res,
                };
                let Ok(mut stream) = stream_res else {
                    return;
                };
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        next = stream.recv() => {
                            match next {
                                Some(StreamEvent::Item(ticker)) => {
                                    if tx.send(MarketStreamMessage::LiveTicker(ticker)).is_err() {
                                        break;
                                    }
                                    disp.wake();
                                }
                                Some(StreamEvent::Status(_) | StreamEvent::GapDetected) => {}
                                None => break,
                            }
                        }
                    }
                }
            },
        );
    }

    fn can_issue_hl_candle(&mut self, now_ms: i64) -> bool {
        while let Some(&front) = self.hl_candle_timestamps.front() {
            if now_ms.saturating_sub(front) >= HL_CANDLE_WINDOW_MS {
                self.hl_candle_timestamps.pop_front();
            } else {
                break;
            }
        }
        self.hl_candle_timestamps.len() < HL_CANDLE_MAX_PER_MIN
    }

    fn pump_candle_queue(&mut self, market: &Arc<dyn MarketDataSource>, now_ms: i64) {
        let mut deferred = VecDeque::new();
        while self.inflight_candles.len() < MAX_INFLIGHT_CANDLES {
            let Some(key) = self.pending_candle_queue.pop_front() else {
                break;
            };
            if !self.connected_venues.contains(key.route.venue)
                || self.inflight_candles.contains(&key)
            {
                continue;
            }
            if let Some(series) = self.sparklines.get(&key)
                && !series.is_expired(now_ms)
            {
                continue;
            }
            if key.route.venue == VenueId::Hyperliquid {
                if !self.can_issue_hl_candle(now_ms) {
                    deferred.push_back(key);
                    continue;
                }
                self.hl_candle_timestamps.push_back(now_ms);
            }
            self.inflight_candles.insert(key.clone());
            self.spawn_candle_fetch(key, market, now_ms);
        }
        while let Some(item) = deferred.pop_front() {
            self.pending_candle_queue.push_back(item);
        }
    }

    fn spawn_candle_fetch(
        &mut self,
        key: ListingKey,
        market: &Arc<dyn MarketDataSource>,
        now_ms: i64,
    ) {
        let market = Arc::clone(market);
        let tx = self.tx.clone();
        let disp = self.dispatcher.clone();
        let key_for_task = key.clone();
        self.scope.start_or_replace(
            MarketSlot::CandleFetch(key),
            move |_epoch, cancel| async move {
                let query = CandleQuery {
                    listing: key_for_task.clone(),
                    timeframe: TimeFrame::Minute30,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: CANDLE_LIMIT_24H,
                };
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    r = market.candles(query) => r,
                };
                if cancel.is_cancelled() {
                    return;
                }
                let msg = match res {
                    Ok(candles) if !candles.is_empty() => MarketStreamMessage::CandlesLoaded {
                        listing: key_for_task,
                        candles,
                        fetched_at_ms: now_ms,
                    },
                    _ => MarketStreamMessage::CandlesFailed {
                        listing: key_for_task,
                        failed_at_ms: now_ms,
                    },
                };
                if tx.send(msg).is_ok() {
                    disp.wake();
                }
            },
        );
    }

    pub fn poll(
        &mut self,
        market: Option<&Arc<dyn MarketDataSource>>,
        now_ms: i64,
    ) -> MarketPollDelta {
        let mut delta = MarketPollDelta::default();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                MarketStreamMessage::AllTickers { tickers, .. } => {
                    for ticker in tickers {
                        if self.apply_ticker(&ticker) {
                            delta.quotes_changed = true;
                        }
                        if self.patch_sparkline_from_ticker(&ticker) {
                            delta.sparklines_changed = true;
                        }
                    }
                }
                MarketStreamMessage::EquitySnapshots { snapshots } => {
                    for snap in snapshots {
                        if self.apply_equity_snapshot(&snap) {
                            delta.quotes_changed = true;
                        }
                        if let Some(last) = snap.last.to_f64()
                            && let Some(series) = self.sparklines.get_mut(&snap.listing)
                            && series.patch_live_price(last, snap.timestamp.as_i64())
                        {
                            delta.sparklines_changed = true;
                        }
                    }
                }
                MarketStreamMessage::LiveTicker(ticker) => {
                    if self.apply_ticker(&ticker) {
                        delta.quotes_changed = true;
                    }
                    if self.patch_sparkline_from_ticker(&ticker) {
                        delta.sparklines_changed = true;
                    }
                }
                MarketStreamMessage::CandlesLoaded {
                    listing,
                    candles,
                    fetched_at_ms,
                } => {
                    self.inflight_candles.remove(&listing);
                    self.candle_failed_at.remove(&listing);
                    let ver = self.next_version();
                    if let Some(mut series) =
                        SparklineSeries::from_candles(&candles, fetched_at_ms, ver)
                    {
                        if let Some(q) = self.quotes.get(&listing) {
                            series.patch_live_price(q.last, q.timestamp_ms);
                        }
                        self.insert_sparkline(listing, series);
                        delta.sparklines_changed = true;
                    }
                }
                MarketStreamMessage::CandlesFailed {
                    listing,
                    failed_at_ms,
                } => {
                    self.inflight_candles.remove(&listing);
                    self.candle_failed_at.insert(listing, failed_at_ms);
                }
            }
        }
        if delta.quotes_changed {
            self.quotes_version = self.quotes_version.wrapping_add(1).max(1);
        }
        if delta.sparklines_changed {
            self.sparklines_version = self.sparklines_version.wrapping_add(1).max(1);
        }
        if let Some(market) = market {
            self.pump_candle_queue(market, now_ms);
        }
        delta
    }

    pub fn inject_quote_for_test(&mut self, listing: ListingKey, quote: SpotQuote) {
        self.insert_quote(listing.clone(), quote);
        if let Some(series) = self.sparklines.get_mut(&listing) {
            series.patch_live_price(quote.last, quote.timestamp_ms);
        }
        self.quotes_version = self.quotes_version.wrapping_add(1).max(1);
    }

    pub fn inject_sparkline_for_test(&mut self, listing: ListingKey, series: SparklineSeries) {
        self.insert_sparkline(listing, series);
        self.sparklines_version = self.sparklines_version.wrapping_add(1).max(1);
    }

    fn next_version(&mut self) -> u64 {
        self.version_counter = self.version_counter.wrapping_add(1).max(1);
        self.version_counter
    }

    fn apply_ticker(&mut self, ticker: &Ticker) -> bool {
        let ver = self.next_version();
        let Some(quote) = SpotQuote::from_ticker(ticker, ver) else {
            return false;
        };
        self.insert_quote(ticker.listing.clone(), quote);
        true
    }

    fn apply_equity_snapshot(&mut self, snap: &EquitySnapshot) -> bool {
        let ver = self.next_version();
        let Some(quote) = SpotQuote::from_equity_snapshot(snap, ver) else {
            return false;
        };
        self.insert_quote(snap.listing.clone(), quote);
        true
    }

    fn patch_sparkline_from_ticker(&mut self, ticker: &Ticker) -> bool {
        let Some(last) = ticker.last.to_f64() else {
            return false;
        };
        self.sparklines
            .get_mut(&ticker.listing)
            .is_some_and(|series| series.patch_live_price(last, ticker.timestamp.as_i64()))
    }

    fn insert_quote(&mut self, key: ListingKey, quote: SpotQuote) {
        if !self.quotes.contains_key(&key) {
            while self.quotes.len() >= MAX_QUOTE_CACHE_ENTRIES {
                if let Some(oldest) = self.quote_order.pop_front() {
                    self.quotes.remove(&oldest);
                } else {
                    break;
                }
            }
            self.quote_order.push_back(key.clone());
        }
        self.quotes.insert(key, quote);
    }

    fn insert_sparkline(&mut self, key: ListingKey, series: SparklineSeries) {
        if let Some(pos) = self.sparkline_order.iter().position(|k| k == &key) {
            self.sparkline_order.remove(pos);
        } else {
            while self.sparklines.len() >= MAX_CANDLE_CACHE_ENTRIES {
                if let Some(oldest) = self.sparkline_order.pop_front() {
                    self.sparklines.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        self.sparkline_order.push_back(key.clone());
        self.sparklines.insert(key, series);
    }

    pub fn stop_all(&mut self) {
        self.scope.stop_all();
        self.active_ticker_subs.clear();
        self.inflight_candles.clear();
        self.pending_candle_queue.clear();
    }

    pub fn clear(&mut self) {
        self.stop_all();
        self.quotes.clear();
        self.quote_order.clear();
        self.sparklines.clear();
        self.sparkline_order.clear();
        self.candle_failed_at.clear();
        self.primed_crypto_routes.clear();
        self.primed_equity_listings.clear();
        self.hl_candle_timestamps.clear();
        while self.rx.try_recv().is_ok() {}
    }
}

pub fn format_spot_price(price: f64, decimals_hint: Option<u32>) -> SmolStr {
    if !(price.is_finite() && price > 0.0) {
        return SmolStr::new_static("--");
    }
    let abs = price.abs();
    let decimals = if abs >= 1_000.0 {
        2
    } else if abs >= 1.0 {
        decimals_hint.map_or(2, |d| d.clamp(2, 4))
    } else if abs >= 0.01 {
        decimals_hint.map_or(4, |d| d.clamp(4, 5))
    } else if abs >= 0.0001 {
        6
    } else {
        8
    };
    let formatted = format!("{price:.prec$}", prec = decimals as usize);
    if abs < 1_000.0 {
        return SmolStr::new(formatted);
    }
    let (int_part, frac_part) = match formatted.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (formatted.as_str(), None),
    };
    let mut with_commas = String::with_capacity(formatted.len() + 4);
    let bytes = int_part.as_bytes();
    let start = usize::from(bytes.first() == Some(&b'-'));
    if start == 1 {
        with_commas.push('-');
    }
    let digits = &bytes[start..];
    for (idx, &b) in digits.iter().enumerate() {
        if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
            with_commas.push(',');
        }
        with_commas.push(b as char);
    }
    if let Some(frac) = frac_part {
        with_commas.push('.');
        with_commas.push_str(frac);
    }
    SmolStr::new(with_commas)
}

pub fn format_change_pct(change_pct: f64) -> SmolStr {
    if !change_pct.is_finite() {
        return SmolStr::new_static("--");
    }
    if change_pct > 0.005 {
        format_smolstr!("+{change_pct:.2}%")
    } else if change_pct < -0.005 {
        format_smolstr!("{change_pct:.2}%")
    } else {
        SmolStr::new_static("0.00%")
    }
}
