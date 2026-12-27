use std::{collections::VecDeque, sync::Arc, time::Duration};

use data_core::{
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use kytrix_model::{ports::KytrixDataSource, session::SessionEntitlements};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{CatalogSnapshot, InstrumentKind, ListingInfo, ListingKey},
    market::{Adjustment, Candle, CandleQuery, TimeFrame},
    ports::{CatalogReader, MarketDataSource},
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, VenueId, VenueMask, VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch, time::timeout};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::{
    analytics::{AlignedPriceSeries, MS_PER_DAY, merge_sorted_candles},
    config::{FearAndGreedConfig, SentimentMarket},
    model::{FearAndGreedError, FearAndGreedSnapshot},
};

const STREAM_EVENT_CAPACITY: usize = 32;
const PRICE_EVENT_CAPACITY: usize = 64;
pub const PRICE_PAGE_LIMIT: usize = 1000;
pub const PRICE_BACKFILL_BUFFER_DAYS: i32 = 5;
pub const MAX_BACKFILL_PAGES: usize = 32;
const PRICE_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
pub const PRICE_CACHE_CAPACITY: usize = 8;

#[derive(Clone, Debug)]
pub enum FearAndGreedStreamEvent {
    Connecting,
    Active,
    Loaded(Arc<FearAndGreedSnapshot>),
    Failed(FearAndGreedError),
}

pub struct FearAndGreedStreamService {
    data_source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<()>,
    channel: WidgetChannel<FearAndGreedStreamEvent, (), ()>,
}

impl FearAndGreedStreamService {
    pub fn new(
        data_source: Arc<dyn KytrixDataSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            data_source,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher),
        }
    }

    pub fn start(&mut self) {
        self.stop();
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let data_source = Arc::clone(&self.data_source);
        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                run_stream_loop(data_source, sender, token).await;
            });
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<FearAndGreedStreamEvent> {
        self.channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.stop();
    }
}

fn entitlement_allowed(rx: &watch::Receiver<Option<SessionEntitlements>>) -> bool {
    rx.borrow()
        .as_ref()
        .is_none_or(|ent| ent.features.fear_and_greed)
}

async fn run_stream_loop(
    data_source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<FearAndGreedStreamEvent, (), ()>,
    token: CancellationToken,
) {
    let mut ent_rx = data_source.subscribe_entitlements();

    loop {
        if !entitlement_allowed(&ent_rx) {
            if sender
                .send_event(FearAndGreedStreamEvent::Failed(
                    FearAndGreedError::EntitlementRequired,
                ))
                .await
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = ent_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        if entitlement_allowed(&ent_rx) {
                            break;
                        }
                    }
                }
            }
        }

        if sender
            .send_event(FearAndGreedStreamEvent::Connecting)
            .await
            .is_err()
        {
            return;
        }

        let setup = tokio::select! {
            biased;
            () = token.cancelled() => return,
            result = data_source.subscribe_fear_and_greed() => result,
        };

        let mut stream = match setup {
            Ok(stream) => stream,
            Err(error) => {
                let _ = sender
                    .send_event(FearAndGreedStreamEvent::Failed(FearAndGreedError::from(
                        error,
                    )))
                    .await;
                return;
            }
        };

        if !entitlement_allowed(&ent_rx) {
            continue;
        }

        let mut published_active = false;
        if !handle_stream_state(stream.state(), &sender, &mut published_active).await {
            return;
        }

        loop {
            tokio::select! {
                biased;
                () = token.cancelled() => return,
                changed = ent_rx.changed() => {
                    if changed.is_ok() && !entitlement_allowed(&ent_rx) {
                        break;
                    }
                }
                event = stream.recv() => {
                    match event {
                        None => {
                            let reason = match stream.state() {
                                StreamState::Closed(reason) => reason,
                                _ => StreamCloseReason::Disconnected,
                            };
                            let _ = sender
                                .send_event(FearAndGreedStreamEvent::Failed(FearAndGreedError::from(reason)))
                                .await;
                            return;
                        }
                        Some(StreamEvent::Status(state)) => {
                            if !handle_stream_state(state, &sender, &mut published_active).await {
                                return;
                            }
                        }
                        Some(StreamEvent::GapDetected) => {
                            break;
                        }
                        Some(StreamEvent::Item(raw)) => {
                            match FearAndGreedSnapshot::from_model(raw) {
                                Ok(parsed) => {
                                    if sender
                                        .send_event(FearAndGreedStreamEvent::Loaded(Arc::new(parsed)))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                Err(err) => {
                                    if sender
                                        .send_event(FearAndGreedStreamEvent::Failed(FearAndGreedError::Data(err)))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<FearAndGreedStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                return sender
                    .send_event(FearAndGreedStreamEvent::Connecting)
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender
                    .send_event(FearAndGreedStreamEvent::Active)
                    .await
                    .is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(FearAndGreedStreamEvent::Failed(FearAndGreedError::from(
                    reason,
                )))
                .await;
            false
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverlayResolution {
    Ready(ListingKey),
    Connecting(VenueId),
    NeedsConnect(VenueId),
    NeedsCredentials(VenueId),
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PriceOverlayStatus {
    Disabled,
    Connecting(VenueId),
    NeedsConnect(VenueId),
    NeedsCredentials(VenueId),
    Loading(ListingKey),
    Ready(ListingKey),
    Failed(ListingKey),
    Unavailable,
}

#[derive(Clone, Debug)]
pub enum PriceOverlayEvent {
    Page {
        request_gen: u64,
        market: SentimentMarket,
        listing: ListingKey,
        catalog_generation: u64,
        candles: Arc<Vec<Candle>>,
        target_start_day: i32,
        done: bool,
        exhausted: bool,
    },
    Failed {
        request_gen: u64,
        market: SentimentMarket,
        listing: ListingKey,
        error: MarketError,
    },
}

#[derive(Clone, Debug)]
struct PriceCacheEntry {
    market: SentimentMarket,
    listing: ListingKey,
    catalog_generation: u64,
    series_len: usize,
    last_epoch_day: i32,
    aligned: Arc<AlignedPriceSeries>,
    raw_candles: Vec<Candle>,
    covered_from_day: i32,
    earliest_open_time_ms: Option<i64>,
    exhausted: bool,
}

#[derive(Clone, Debug)]
pub enum PriceCacheLookup {
    FullHit(Arc<AlignedPriceSeries>),
    PartialHit {
        aligned: Arc<AlignedPriceSeries>,
        earliest_open_time_ms: Option<i64>,
    },
    Miss,
}

#[derive(Clone, Debug, Default)]
pub struct AlignedPriceCache {
    entries: VecDeque<PriceCacheEntry>,
}

impl AlignedPriceCache {
    pub fn lookup(
        &mut self,
        market: SentimentMarket,
        listing: &ListingKey,
        catalog_generation: u64,
        series_len: usize,
        last_epoch_day: i32,
        needed_start_day: i32,
    ) -> PriceCacheLookup {
        let Some(pos) = self.entries.iter().position(|e| {
            e.market == market
                && &e.listing == listing
                && e.catalog_generation == catalog_generation
                && e.series_len == series_len
                && e.last_epoch_day == last_epoch_day
        }) else {
            return PriceCacheLookup::Miss;
        };
        let Some(entry) = self.entries.remove(pos) else {
            return PriceCacheLookup::Miss;
        };
        let aligned = Arc::clone(&entry.aligned);
        let full_hit = entry.exhausted || entry.covered_from_day <= needed_start_day;
        let earliest_open_time_ms = entry.earliest_open_time_ms;
        self.entries.push_back(entry);
        if full_hit {
            PriceCacheLookup::FullHit(aligned)
        } else {
            PriceCacheLookup::PartialHit {
                aligned,
                earliest_open_time_ms,
            }
        }
    }

    pub fn merge_page(
        &mut self,
        market: SentimentMarket,
        listing: &ListingKey,
        catalog_generation: u64,
        epoch_days: &[i32],
        page_candles: &[Candle],
        exhausted: bool,
    ) -> Arc<AlignedPriceSeries> {
        let series_len = epoch_days.len();
        let last_epoch_day = epoch_days.last().copied().unwrap_or(0);
        let mut entry = if let Some(pos) = self.entries.iter().position(|e| {
            e.market == market
                && &e.listing == listing
                && e.catalog_generation == catalog_generation
                && e.series_len == series_len
                && e.last_epoch_day == last_epoch_day
        }) {
            self.entries.remove(pos).expect("valid index")
        } else {
            self.entries
                .retain(|e| !(e.market == market && &e.listing == listing));
            if self.entries.len() >= PRICE_CACHE_CAPACITY {
                self.entries.pop_front();
            }
            PriceCacheEntry {
                market,
                listing: listing.clone(),
                catalog_generation,
                series_len,
                last_epoch_day,
                aligned: Arc::new(AlignedPriceSeries::align_candles(
                    market,
                    listing.clone(),
                    listing.symbol.clone(),
                    epoch_days,
                    &[],
                )),
                raw_candles: Vec::new(),
                covered_from_day: i32::MAX,
                earliest_open_time_ms: None,
                exhausted: false,
            }
        };

        merge_sorted_candles(&mut entry.raw_candles, page_candles);
        let aligned = Arc::new(AlignedPriceSeries::align_candles(
            market,
            listing.clone(),
            listing.symbol.clone(),
            epoch_days,
            &entry.raw_candles,
        ));
        entry.aligned = Arc::clone(&aligned);
        entry.earliest_open_time_ms = entry.raw_candles.first().map(|c| c.open_time.as_i64());
        entry.covered_from_day = entry
            .earliest_open_time_ms
            .map_or(i32::MAX, |ms| ms.div_euclid(MS_PER_DAY) as i32);
        entry.exhausted |= exhausted;
        self.entries.push_back(entry);
        aligned
    }

    pub fn retain_catalog_generation(&mut self, catalog_generation: u64) {
        self.entries
            .retain(|e| e.catalog_generation == catalog_generation);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

pub struct PriceOverlayService {
    market_data: Arc<dyn MarketDataSource>,
    scope: StreamScope<()>,
    channel: WidgetChannel<PriceOverlayEvent, (), ()>,
    next_request_gen: u64,
}

impl PriceOverlayService {
    pub fn new(
        market_data: Arc<dyn MarketDataSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            market_data,
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(PRICE_EVENT_CAPACITY, dispatcher),
            next_request_gen: 0,
        }
    }

    pub fn active_generation(&self) -> u64 {
        self.next_request_gen
    }

    pub fn fetch_candles_range(
        &mut self,
        market: SentimentMarket,
        listing: ListingKey,
        catalog_generation: u64,
        target_start_day: i32,
        initial_end_ms: i64,
    ) -> u64 {
        self.cancel();
        self.next_request_gen = self.next_request_gen.saturating_add(1);
        let request_gen = self.next_request_gen;
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let market_data = Arc::clone(&self.market_data);
        let buffered_start_ms =
            i64::from(target_start_day - PRICE_BACKFILL_BUFFER_DAYS) * MS_PER_DAY;

        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                let mut cursor_end_ms = initial_end_ms;
                for page_idx in 0..MAX_BACKFILL_PAGES {
                    let Some(end_ts) = UnixMillis::new(cursor_end_ms)
                        .filter(|_| page_idx == 0 || cursor_end_ms > 0)
                    else {
                        let _ = sender
                            .send_event(PriceOverlayEvent::Page {
                                request_gen,
                                market,
                                listing,
                                catalog_generation,
                                candles: Arc::new(Vec::new()),
                                target_start_day,
                                done: true,
                                exhausted: true,
                            })
                            .await;
                        break;
                    };

                    let query = CandleQuery {
                        listing: listing.clone(),
                        timeframe: TimeFrame::Day1,
                        adjustment: Adjustment::None,
                        start: None,
                        end: Some(end_ts),
                        limit: PRICE_PAGE_LIMIT,
                    };

                    let outcome = tokio::select! {
                        biased;
                        () = token.cancelled() => return,
                        res = timeout(PRICE_FETCH_TIMEOUT, market_data.candles(query)) => res,
                    };

                    match outcome {
                        Ok(Ok(page)) => {
                            let Some(earliest_ms) = page.iter().map(|c| c.open_time.as_i64()).min()
                            else {
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Page {
                                        request_gen,
                                        market,
                                        listing,
                                        catalog_generation,
                                        candles: Arc::new(Vec::new()),
                                        target_start_day,
                                        done: true,
                                        exhausted: true,
                                    })
                                    .await;
                                break;
                            };

                            if earliest_ms >= cursor_end_ms {
                                let out_candles = if page_idx == 0 { page } else { Vec::new() };
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Page {
                                        request_gen,
                                        market,
                                        listing,
                                        catalog_generation,
                                        candles: Arc::new(out_candles),
                                        target_start_day,
                                        done: true,
                                        exhausted: true,
                                    })
                                    .await;
                                break;
                            }

                            if earliest_ms <= buffered_start_ms {
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Page {
                                        request_gen,
                                        market,
                                        listing,
                                        catalog_generation,
                                        candles: Arc::new(page),
                                        target_start_day,
                                        done: true,
                                        exhausted: false,
                                    })
                                    .await;
                                break;
                            }

                            if page_idx + 1 == MAX_BACKFILL_PAGES {
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Page {
                                        request_gen,
                                        market,
                                        listing,
                                        catalog_generation,
                                        candles: Arc::new(page),
                                        target_start_day,
                                        done: true,
                                        exhausted: true,
                                    })
                                    .await;
                                break;
                            }

                            if sender
                                .send_event(PriceOverlayEvent::Page {
                                    request_gen,
                                    market,
                                    listing: listing.clone(),
                                    catalog_generation,
                                    candles: Arc::new(page),
                                    target_start_day,
                                    done: false,
                                    exhausted: false,
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                            cursor_end_ms = earliest_ms.saturating_sub(1);
                        }
                        Ok(Err(error)) => {
                            if page_idx == 0 {
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Failed {
                                        request_gen,
                                        market,
                                        listing,
                                        error,
                                    })
                                    .await;
                            } else {
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Page {
                                        request_gen,
                                        market,
                                        listing,
                                        catalog_generation,
                                        candles: Arc::new(Vec::new()),
                                        target_start_day,
                                        done: true,
                                        exhausted: false,
                                    })
                                    .await;
                            }
                            break;
                        }
                        Err(_) => {
                            if page_idx == 0 {
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Failed {
                                        request_gen,
                                        market,
                                        listing,
                                        error: MarketError::Timeout,
                                    })
                                    .await;
                            } else {
                                let _ = sender
                                    .send_event(PriceOverlayEvent::Page {
                                        request_gen,
                                        market,
                                        listing,
                                        catalog_generation,
                                        candles: Arc::new(Vec::new()),
                                        target_start_day,
                                        done: true,
                                        exhausted: false,
                                    })
                                    .await;
                            }
                            break;
                        }
                    }
                }
            });

        request_gen
    }

    pub fn cancel(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<PriceOverlayEvent> {
        self.channel.drain_events()
    }

    pub fn shutdown(&mut self) {
        self.cancel();
    }
}

fn is_usable_candlestick_listing(info: &ListingInfo) -> bool {
    !info.status.is_terminal() && info.capabilities.contains(CapabilityId::Candlesticks)
}

fn crypto_priority_routes() -> [VenueRoute; 6] {
    [
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
        VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
        VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
    ]
}

fn quote_priority(quote: &str) -> u8 {
    match quote {
        "USDT" => 0,
        "USDC" => 1,
        "USD" => 2,
        _ => 3,
    }
}

fn is_btc_listing(info: &ListingInfo) -> bool {
    matches!(
        info.kind(),
        InstrumentKind::Spot | InstrumentKind::Perpetual
    ) && info.base().eq_ignore_ascii_case("BTC")
}

pub fn resolve_overlay_listing(
    market: SentimentMarket,
    configured: Option<&ListingKey>,
    catalog: Option<&CatalogSnapshot>,
    venue_lookup: impl Fn(VenueId) -> (VenueLoadState, bool),
) -> OverlayResolution {
    if let Some(key) = configured {
        let (state, needs_creds) = venue_lookup(key.route.venue);
        return match state {
            VenueLoadState::Loading => OverlayResolution::Connecting(key.route.venue),
            VenueLoadState::Unloaded | VenueLoadState::Failed { .. } => {
                if needs_creds {
                    OverlayResolution::NeedsCredentials(key.route.venue)
                } else {
                    OverlayResolution::NeedsConnect(key.route.venue)
                }
            }
            VenueLoadState::Loaded => catalog
                .and_then(|c| c.get(key))
                .filter(|info| is_usable_candlestick_listing(info))
                .map_or(OverlayResolution::Unavailable, |_| {
                    OverlayResolution::Ready(key.clone())
                }),
        };
    }

    match market {
        SentimentMarket::Crypto => {
            if let Some(cat) = catalog {
                for route in crypto_priority_routes() {
                    if !matches!(venue_lookup(route.venue).0, VenueLoadState::Loaded) {
                        continue;
                    }
                    let mut matches: Vec<&ListingInfo> = cat
                        .listings_for_route(&route)
                        .iter()
                        .filter(|info| is_usable_candlestick_listing(info) && is_btc_listing(info))
                        .collect();
                    matches.sort_by(|a, b| {
                        quote_priority(a.quote())
                            .cmp(&quote_priority(b.quote()))
                            .then_with(|| a.key.symbol.cmp(&b.key.symbol))
                    });
                    if let Some(best) = matches.first() {
                        return OverlayResolution::Ready(best.key.clone());
                    }
                }
            }

            let crypto_venues = [VenueId::Binance, VenueId::Okx, VenueId::Hyperliquid];
            if let Some(&loading_venue) = crypto_venues
                .iter()
                .find(|&&v| matches!(venue_lookup(v).0, VenueLoadState::Loading))
            {
                return OverlayResolution::Connecting(loading_venue);
            }
            for venue in crypto_venues {
                let (state, needs_creds) = venue_lookup(venue);
                if matches!(
                    state,
                    VenueLoadState::Unloaded | VenueLoadState::Failed { .. }
                ) {
                    return if needs_creds {
                        OverlayResolution::NeedsCredentials(venue)
                    } else {
                        OverlayResolution::NeedsConnect(venue)
                    };
                }
            }
            OverlayResolution::Unavailable
        }
        SentimentMarket::UsStocks => {
            let (state, needs_creds) = venue_lookup(VenueId::Longbridge);
            match state {
                VenueLoadState::Loading => OverlayResolution::Connecting(VenueId::Longbridge),
                VenueLoadState::Unloaded | VenueLoadState::Failed { .. } => {
                    if needs_creds {
                        OverlayResolution::NeedsCredentials(VenueId::Longbridge)
                    } else {
                        OverlayResolution::NeedsConnect(VenueId::Longbridge)
                    }
                }
                VenueLoadState::Loaded => {
                    let Some(cat) = catalog else {
                        return OverlayResolution::Unavailable;
                    };
                    let route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
                    let exact = ListingKey::new(route.clone(), "SPY/USD");
                    if let Some(info) = cat.get(&exact)
                        && is_usable_candlestick_listing(info)
                    {
                        return OverlayResolution::Ready(exact);
                    }
                    cat.listings_for_route(&route)
                        .iter()
                        .find(|info| {
                            is_usable_candlestick_listing(info)
                                && info.base().eq_ignore_ascii_case("SPY")
                        })
                        .map_or(OverlayResolution::Unavailable, |info| {
                            OverlayResolution::Ready(info.key.clone())
                        })
                }
            }
        }
    }
}

pub fn referenced_overlay_venues(config: &FearAndGreedConfig) -> VenueMask {
    if !config.show_price_overlay {
        return VenueMask::EMPTY;
    }
    if let Some(key) = config.overlay_symbol(config.active_market) {
        return VenueMask::single(key.route.venue);
    }
    match config.active_market {
        SentimentMarket::Crypto => VenueMask::single(VenueId::Binance),
        SentimentMarket::UsStocks => VenueMask::single(VenueId::Longbridge),
    }
}

pub fn format_listing_key(listing: &ListingKey) -> SmolStr {
    format_smolstr!("{} ({})", listing.symbol, listing.route.venue.as_str())
}

pub fn catalog_generation_of(reader: Option<&Arc<dyn CatalogReader>>) -> u64 {
    reader.map_or(0, |r| r.snapshot().generation())
}
