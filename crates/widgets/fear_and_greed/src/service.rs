use std::{collections::VecDeque, sync::Arc, time::Duration};

use data_core::{
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use kytrix_model::{ports::KytrixDataSource, session::SessionEntitlements};
use market_model::{
    error::MarketError,
    instrument::{CatalogSnapshot, InstrumentKind, ListingInfo, ListingKey},
    market::{Adjustment, Candle, CandleQuery, TimeFrame},
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, VenueId, VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch, time::timeout};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::{
    analytics::{AlignedPriceSeries, MS_PER_DAY},
    config::SentimentMarket,
    model::{FearAndGreedError, FearAndGreedSnapshot},
};

const STREAM_EVENT_CAPACITY: usize = 32;
const PRICE_EVENT_CAPACITY: usize = 16;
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
pub struct OverlayListingCandidate {
    pub listing: ListingKey,
    pub label: SmolStr,
    pub detail: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PriceOverlayStatus {
    Disabled,
    Unavailable,
    Loading(ListingKey),
    Ready(ListingKey),
    Failed(ListingKey),
}

#[derive(Clone, Debug)]
pub enum PriceOverlayEvent {
    Loaded {
        request_gen: u64,
        market: SentimentMarket,
        listing: ListingKey,
        catalog_generation: u64,
        candles: Arc<Vec<Candle>>,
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
}

#[derive(Clone, Debug, Default)]
pub struct AlignedPriceCache {
    entries: VecDeque<PriceCacheEntry>,
}

impl AlignedPriceCache {
    pub fn get(
        &mut self,
        market: SentimentMarket,
        listing: &ListingKey,
        catalog_generation: u64,
        series_len: usize,
        last_epoch_day: i32,
    ) -> Option<Arc<AlignedPriceSeries>> {
        let pos = self.entries.iter().position(|e| {
            e.market == market
                && &e.listing == listing
                && e.catalog_generation == catalog_generation
                && e.series_len == series_len
                && e.last_epoch_day == last_epoch_day
        })?;
        let entry = self.entries.remove(pos)?;
        let aligned = Arc::clone(&entry.aligned);
        self.entries.push_back(entry);
        Some(aligned)
    }

    pub fn insert(
        &mut self,
        market: SentimentMarket,
        catalog_generation: u64,
        series_len: usize,
        last_epoch_day: i32,
        aligned: Arc<AlignedPriceSeries>,
    ) {
        self.entries
            .retain(|e| !(e.market == market && e.listing == aligned.listing));
        if self.entries.len() >= PRICE_CACHE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(PriceCacheEntry {
            market,
            listing: aligned.listing.clone(),
            catalog_generation,
            series_len,
            last_epoch_day,
            aligned,
        });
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

    pub fn fetch_candles(
        &mut self,
        market: SentimentMarket,
        listing: ListingKey,
        catalog_generation: u64,
        epoch_days: &[i32],
    ) -> u64 {
        self.cancel();
        self.next_request_gen = self.next_request_gen.saturating_add(1);
        let request_gen = self.next_request_gen;
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let market_data = Arc::clone(&self.market_data);

        let (start, end, limit) = build_candle_window(epoch_days);
        let query = CandleQuery {
            listing: listing.clone(),
            timeframe: TimeFrame::Day1,
            adjustment: Adjustment::None,
            start,
            end,
            limit,
        };

        self.scope
            .start_or_replace((), move |_epoch, token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    res = timeout(PRICE_FETCH_TIMEOUT, market_data.candles(query)) => res,
                };
                match outcome {
                    Ok(Ok(candles)) => {
                        let _ = sender
                            .send_event(PriceOverlayEvent::Loaded {
                                request_gen,
                                market,
                                listing,
                                catalog_generation,
                                candles: Arc::new(candles),
                            })
                            .await;
                    }
                    Ok(Err(error)) => {
                        let _ = sender
                            .send_event(PriceOverlayEvent::Failed {
                                request_gen,
                                market,
                                listing,
                                error,
                            })
                            .await;
                    }
                    Err(_) => {
                        let _ = sender
                            .send_event(PriceOverlayEvent::Failed {
                                request_gen,
                                market,
                                listing,
                                error: MarketError::Timeout,
                            })
                            .await;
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

fn build_candle_window(epoch_days: &[i32]) -> (Option<UnixMillis>, Option<UnixMillis>, usize) {
    let Some(&first_day) = epoch_days.first() else {
        return (None, None, 365);
    };
    let Some(&last_day) = epoch_days.last() else {
        return (None, None, 365);
    };
    let start_ms = i64::from(first_day - 4) * MS_PER_DAY;
    let end_ms = i64::from(last_day + 2) * MS_PER_DAY;
    let span_days = (last_day - first_day).max(1) as usize + 16;
    (
        UnixMillis::new(start_ms),
        UnixMillis::new(end_ms),
        span_days.clamp(64, 5000),
    )
}

fn is_venue_available(venue: VenueId, venues: Option<&dyn VenueDirectory>) -> bool {
    venues.is_none_or(|dir| dir.is_loaded(venue))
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
    catalog: &CatalogSnapshot,
    venues: Option<&dyn VenueDirectory>,
) -> Option<ListingKey> {
    if let Some(key) = configured {
        if !is_venue_available(key.route.venue, venues) {
            return None;
        }
        let info = catalog.get(key)?;
        if !is_usable_candlestick_listing(info) {
            return None;
        }
        return Some(key.clone());
    }

    match market {
        SentimentMarket::Crypto => {
            for route in crypto_priority_routes() {
                if !is_venue_available(route.venue, venues) {
                    continue;
                }
                let mut matches: Vec<&ListingInfo> = catalog
                    .listings_for_route(&route)
                    .filter(|info| is_usable_candlestick_listing(info) && is_btc_listing(info))
                    .collect();
                matches.sort_by(|a, b| {
                    quote_priority(a.quote())
                        .cmp(&quote_priority(b.quote()))
                        .then_with(|| a.key.symbol.cmp(&b.key.symbol))
                });
                if let Some(best) = matches.first() {
                    return Some(best.key.clone());
                }
            }
            None
        }
        SentimentMarket::UsStocks => {
            let route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
            if !is_venue_available(VenueId::Longbridge, venues) {
                return None;
            }
            let exact = ListingKey::new(route.clone(), "SPY.US");
            if let Some(info) = catalog.get(&exact)
                && is_usable_candlestick_listing(info)
            {
                return Some(exact);
            }
            catalog
                .listings_for_route(&route)
                .find(|info| {
                    is_usable_candlestick_listing(info)
                        && (info.key.symbol.eq_ignore_ascii_case("SPY.US")
                            || info.base().eq_ignore_ascii_case("SPY"))
                })
                .map(|info| info.key.clone())
        }
    }
}

pub fn collect_overlay_candidates(
    market: SentimentMarket,
    catalog: &CatalogSnapshot,
    venues: Option<&dyn VenueDirectory>,
) -> Vec<OverlayListingCandidate> {
    let mut items: Vec<(u8, u8, OverlayListingCandidate)> = Vec::new();
    match market {
        SentimentMarket::Crypto => {
            let routes = crypto_priority_routes();
            for (route_rank, route) in routes.iter().enumerate() {
                if !is_venue_available(route.venue, venues) {
                    continue;
                }
                for info in catalog.listings_for_route(route) {
                    if !is_usable_candlestick_listing(info)
                        || !matches!(
                            info.kind(),
                            InstrumentKind::Spot | InstrumentKind::Perpetual
                        )
                    {
                        continue;
                    }
                    let base_rank = match info.base().to_ascii_uppercase().as_str() {
                        "BTC" => 0,
                        "ETH" => 1,
                        "SOL" => 2,
                        _ => 3,
                    };
                    let detail =
                        format_smolstr!("{} · {}", route.venue.as_str(), route.scope.as_str());
                    items.push((
                        base_rank,
                        route_rank as u8,
                        OverlayListingCandidate {
                            listing: info.key.clone(),
                            label: info.key.symbol.clone(),
                            detail,
                        },
                    ));
                }
            }
        }
        SentimentMarket::UsStocks => {
            let route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
            if is_venue_available(VenueId::Longbridge, venues) {
                for info in catalog.listings_for_route(&route) {
                    if !is_usable_candlestick_listing(info) {
                        continue;
                    }
                    let sym_upper = info.key.symbol.to_ascii_uppercase();
                    let sym_rank =
                        if sym_upper == "SPY.US" || info.base().eq_ignore_ascii_case("SPY") {
                            0
                        } else if sym_upper == "QQQ.US" || info.base().eq_ignore_ascii_case("QQQ") {
                            1
                        } else if sym_upper == "DIA.US" || info.base().eq_ignore_ascii_case("DIA") {
                            2
                        } else {
                            3
                        };
                    let detail = info
                        .description
                        .clone()
                        .unwrap_or_else(|| SmolStr::new_static("Longbridge US"));
                    items.push((
                        sym_rank,
                        0,
                        OverlayListingCandidate {
                            listing: info.key.clone(),
                            label: info.key.symbol.clone(),
                            detail,
                        },
                    ));
                }
            }
        }
    }

    items.sort_by(|(a0, a1, ac), (b0, b1, bc)| {
        a0.cmp(b0)
            .then_with(|| a1.cmp(b1))
            .then_with(|| ac.label.cmp(&bc.label))
            .then_with(|| ac.listing.cmp(&bc.listing))
    });
    items.into_iter().map(|(_, _, c)| c).collect()
}

pub fn format_listing_key(listing: &ListingKey) -> SmolStr {
    format_smolstr!("{} ({})", listing.symbol, listing.route.venue.as_str())
}

pub fn serialize_listing_key(listing: &ListingKey) -> SmolStr {
    format_smolstr!(
        "{}:{}:{}",
        listing.route.venue.as_str(),
        listing.route.scope.as_str(),
        listing.symbol
    )
}

pub fn parse_listing_key(raw: &str) -> Option<ListingKey> {
    let mut parts = raw.splitn(3, ':');
    let venue_str = parts.next()?;
    let scope = parts.next()?;
    let symbol = parts.next()?;
    let venue = VenueId::ALL
        .iter()
        .copied()
        .find(|v| v.as_str() == venue_str)?;
    Some(ListingKey::new(VenueRoute::new(venue, scope), symbol))
}

pub fn is_same_listing_candidate_order(
    a: &[OverlayListingCandidate],
    b: &[OverlayListingCandidate],
) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.listing == y.listing && x.label == y.label)
}

pub fn catalog_generation_of(reader: Option<&Arc<dyn CatalogReader>>) -> u64 {
    reader.map_or(0, |r| r.snapshot().generation())
}
