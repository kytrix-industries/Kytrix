use std::{sync::Arc, time::Duration};

use ahash::AHashMap;
use futures::future::try_join_all;
use kytrix_model::{calendar::MarketSessionKind, ports::MarketCalendarSource};
use market_model::{
    error::MarketError,
    instrument::ListingInfo,
    ports::{CatalogReader, MarketDataSource},
    venue::{VenueId, VenueRoute},
};
use tokio::{
    runtime::Handle,
    sync::mpsc,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamEpoch, StreamScope, WidgetChannel};

use crate::{
    config::MarketHeatmapTab,
    model::{
        HeatmapTiming, MAX_TICKERS_PER_ROUTE, MarketHeatmapError, RoutePerpAnswer,
        RouteTickerAnswer, UsUniverseSnapshot, VenuePerpSnapshot, VenueSpotSnapshot,
        parse_venue_perp_snapshot, parse_venue_spot_snapshot, unix_millis_now,
    },
    us_universe::{UsUniverseKind, listing_keys_for, us_equity_route},
};

#[derive(Clone, Debug)]
pub enum MarketHeatmapPollTarget {
    Spot {
        venues: Vec<VenueId>,
        route_map: Vec<(VenueId, Vec<VenueRoute>)>,
        cached: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    },
    Perps {
        venues: Vec<VenueId>,
        route_map: Vec<(VenueId, Vec<VenueRoute>)>,
        cached: AHashMap<VenueId, Arc<VenuePerpSnapshot>>,
    },
    UsStocks {
        universe: UsUniverseKind,
        cached: Option<Arc<UsUniverseSnapshot>>,
    },
}

#[derive(Clone, Debug)]
pub enum MarketHeatmapEvent {
    Loading {
        tab: MarketHeatmapTab,
    },
    SpotData {
        venues: Vec<VenueId>,
        venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
        next_refresh_at_ms: i64,
    },
    PerpData {
        venues: Vec<VenueId>,
        venue_cache: AHashMap<VenueId, Arc<VenuePerpSnapshot>>,
        next_refresh_at_ms: i64,
    },
    UsStocksData {
        universe: UsUniverseKind,
        snapshot: Arc<UsUniverseSnapshot>,
        session: MarketSessionKind,
        next_refresh_at_ms: Option<i64>,
    },
    CountdownTick {
        tab: MarketHeatmapTab,
        remaining_ms: i64,
    },
    Failed {
        tab: MarketHeatmapTab,
        error: MarketHeatmapError,
    },
}

struct PollDeps {
    catalog: Arc<dyn CatalogReader>,
    market: Arc<dyn MarketDataSource>,
    calendar: Option<Arc<dyn MarketCalendarSource>>,
    attempt_timeout: Duration,
    refresh_interval: Duration,
}

pub struct MarketHeatmapService {
    catalog: Arc<dyn CatalogReader>,
    market: Arc<dyn MarketDataSource>,
    calendar: Option<Arc<dyn MarketCalendarSource>>,
    timing: HeatmapTiming,
    channel: WidgetChannel<MarketHeatmapEvent>,
    scope: StreamScope<()>,
    refresh_tx: Option<mpsc::Sender<()>>,
}

impl MarketHeatmapService {
    pub fn new(
        catalog: Arc<dyn CatalogReader>,
        market: Arc<dyn MarketDataSource>,
        calendar: Option<Arc<dyn MarketCalendarSource>>,
        timing: HeatmapTiming,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        let channel = WidgetChannel::new(64, dispatcher);
        let scope = StreamScope::new(runtime);
        Self {
            catalog,
            market,
            calendar,
            timing,
            channel,
            scope,
            refresh_tx: None,
        }
    }

    pub fn set_calendar(&mut self, calendar: Option<Arc<dyn MarketCalendarSource>>) {
        self.calendar = calendar;
    }

    pub fn start_target(
        &mut self,
        target: MarketHeatmapPollTarget,
        refresh_interval: Duration,
    ) -> StreamEpoch {
        let epoch = self.channel.advance_epoch();
        let sender = self.channel.sender_for_epoch(epoch);
        let (refresh_tx, refresh_rx) = mpsc::channel(1);
        self.refresh_tx = Some(refresh_tx);

        let deps = PollDeps {
            catalog: Arc::clone(&self.catalog),
            market: Arc::clone(&self.market),
            calendar: self.calendar.clone(),
            attempt_timeout: self.timing.attempt_timeout.max(Duration::from_millis(1)),
            refresh_interval: refresh_interval.max(Duration::from_millis(1)),
        };

        self.scope
            .start_or_replace((), move |_scope_epoch, cancel| match target {
                MarketHeatmapPollTarget::Spot {
                    venues,
                    route_map,
                    cached,
                } => Box::pin(run_spot_poll(
                    deps, venues, route_map, cached, refresh_rx, sender, cancel,
                )) as futures::future::BoxFuture<'static, ()>,
                MarketHeatmapPollTarget::Perps {
                    venues,
                    route_map,
                    cached,
                } => Box::pin(run_perp_poll(
                    deps, venues, route_map, cached, refresh_rx, sender, cancel,
                )) as futures::future::BoxFuture<'static, ()>,
                MarketHeatmapPollTarget::UsStocks { universe, cached } => Box::pin(run_us_poll(
                    deps, universe, cached, refresh_rx, sender, cancel,
                ))
                    as futures::future::BoxFuture<'static, ()>,
            });
        epoch
    }

    pub fn trigger_refresh(&self) -> bool {
        self.refresh_tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(()).is_ok())
    }

    pub fn stop(&mut self) {
        self.scope.stop_all();
        self.refresh_tx = None;
        let _ = self.channel.advance_epoch();
    }

    pub fn drain_events(&mut self) -> Vec<MarketHeatmapEvent> {
        self.channel.drain_events()
    }
}

pub fn eval_us_session(
    calendar: Option<&Arc<dyn MarketCalendarSource>>,
) -> (MarketSessionKind, Option<u64>) {
    let Some(cal) = calendar else {
        return (MarketSessionKind::Open, None);
    };
    let state = cal.current();
    let Some(idx) = state.calendar.market_index("XNAS") else {
        return (MarketSessionKind::Open, None);
    };
    let snap = state.calendar.evaluate_market(idx, jiff::Timestamp::now());
    (snap.status, snap.seconds_until_next)
}

fn next_countdown_delay(remaining: Duration) -> Duration {
    let total_secs = remaining.as_millis().div_ceil(1_000) as u64;
    if total_secs > 60 {
        let rem_in_min = total_secs % 60;
        let wait_secs = if rem_in_min == 0 { 60 } else { rem_in_min };
        Duration::from_secs(wait_secs)
    } else {
        Duration::from_secs(1)
    }
}

enum RoundOutcome {
    Scheduled(Instant),
    ClosedSleep(Option<Instant>),
    Waiting,
    Stopped,
}

async fn run_spot_poll(
    deps: PollDeps,
    venues: Vec<VenueId>,
    route_map: Vec<(VenueId, Vec<VenueRoute>)>,
    mut venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    mut refresh_rx: mpsc::Receiver<()>,
    sender: ChannelSender<MarketHeatmapEvent>,
    cancel: CancellationToken,
) {
    let mut state = run_spot_round(
        &deps,
        &venues,
        &route_map,
        &mut venue_cache,
        true,
        &sender,
        &cancel,
    )
    .await;

    loop {
        match state {
            RoundOutcome::Stopped => return,
            RoundOutcome::Scheduled(next_refresh) => {
                let now = Instant::now();
                let remaining = next_refresh.saturating_duration_since(now);
                let tick_step = next_countdown_delay(remaining);
                let next_tick = (now + tick_step).min(next_refresh);
                let has_tick_before_refresh = next_tick < next_refresh;

                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_spot_round(
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                    () = tokio::time::sleep_until(next_refresh) => {
                        state = run_spot_round(
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                    () = tokio::time::sleep_until(next_tick), if has_tick_before_refresh => {
                        let remaining_ms = next_refresh
                            .saturating_duration_since(Instant::now())
                            .as_millis()
                            .min(i64::MAX as u128) as i64;
                        if sender
                            .send_event(MarketHeatmapEvent::CountdownTick {
                                tab: MarketHeatmapTab::Spot,
                                remaining_ms,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            RoundOutcome::Waiting | RoundOutcome::ClosedSleep(_) => {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_spot_round(
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                }
            }
        }
    }
}

async fn run_spot_round(
    deps: &PollDeps,
    venues: &[VenueId],
    route_map: &[(VenueId, Vec<VenueRoute>)],
    venue_cache: &mut AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    use_cache: bool,
    sender: &ChannelSender<MarketHeatmapEvent>,
    cancel: &CancellationToken,
) -> RoundOutcome {
    let mut missing: Vec<(VenueId, &[VenueRoute])> = Vec::with_capacity(venues.len());
    for &venue in venues {
        if use_cache && venue_cache.contains_key(&venue) {
            continue;
        }
        let routes = route_map
            .iter()
            .find(|(v, _)| *v == venue)
            .map_or(&[][..], |(_, r)| r.as_slice());
        missing.push((venue, routes));
    }

    if missing.is_empty() {
        return emit_spot_data(venues, venue_cache, deps.refresh_interval, sender).await;
    }

    if sender
        .send_event(MarketHeatmapEvent::Loading {
            tab: MarketHeatmapTab::Spot,
        })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }

    let started = Instant::now();
    let fetch_fut = try_join_all(missing.into_iter().map(|(venue, routes)| {
        fetch_and_parse_spot_venue(deps.catalog.as_ref(), deps.market.as_ref(), venue, routes)
    }));

    let outcome = tokio::select! {
        biased;
        () = cancel.cancelled() => return RoundOutcome::Stopped,
        res = timeout(deps.attempt_timeout, fetch_fut) => res,
    };

    match outcome {
        Ok(Ok(_)) if started.elapsed() >= deps.attempt_timeout => {
            let seconds = deps.attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Spot,
                    error: MarketHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
        Ok(Ok(fetched)) => {
            if !use_cache {
                venue_cache.clear();
            }
            for snap in fetched {
                venue_cache.insert(snap.venue, Arc::new(snap));
            }
            emit_spot_data(venues, venue_cache, deps.refresh_interval, sender).await
        }
        Ok(Err(error)) => {
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Spot,
                    error,
                })
                .await;
            RoundOutcome::Waiting
        }
        Err(_) => {
            let seconds = deps.attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Spot,
                    error: MarketHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
    }
}

async fn emit_spot_data(
    venues: &[VenueId],
    venue_cache: &AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    refresh_interval: Duration,
    sender: &ChannelSender<MarketHeatmapEvent>,
) -> RoundOutcome {
    for &venue in venues {
        if !venue_cache.contains_key(&venue) {
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Spot,
                    error: MarketHeatmapError::Market(MarketError::VenueNotLoaded(venue)),
                })
                .await;
            return RoundOutcome::Waiting;
        }
    }
    let next_refresh = Instant::now() + refresh_interval;
    let next_refresh_at_ms =
        unix_millis_now().saturating_add(refresh_interval.as_millis().min(i64::MAX as u128) as i64);
    if sender
        .send_event(MarketHeatmapEvent::SpotData {
            venues: venues.to_vec(),
            venue_cache: venue_cache.clone(),
            next_refresh_at_ms,
        })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }
    RoundOutcome::Scheduled(next_refresh)
}

async fn fetch_and_parse_spot_venue(
    catalog: &dyn CatalogReader,
    market: &dyn MarketDataSource,
    venue: VenueId,
    routes: &[VenueRoute],
) -> Result<VenueSpotSnapshot, MarketHeatmapError> {
    if routes.is_empty() {
        return Err(MarketHeatmapError::Market(MarketError::VenueNotLoaded(
            venue,
        )));
    }
    let answers = try_join_all(
        routes
            .iter()
            .cloned()
            .map(|route| fetch_route_tickers(catalog, market, route)),
    )
    .await?;
    parse_venue_spot_snapshot(venue, answers)
}

async fn fetch_route_tickers(
    catalog: &dyn CatalogReader,
    market: &dyn MarketDataSource,
    route: VenueRoute,
) -> Result<RouteTickerAnswer, MarketHeatmapError> {
    let snapshot = catalog.snapshot();
    if !snapshot.is_route_loaded(&route) {
        return Err(MarketHeatmapError::Market(MarketError::VenueNotLoaded(
            route.venue,
        )));
    }

    let tickers = market
        .all_tickers(route.clone())
        .await
        .map_err(MarketHeatmapError::Market)?;

    if tickers.len() > MAX_TICKERS_PER_ROUTE {
        return Err(MarketHeatmapError::TooManyTickers {
            route,
            count: tickers.len(),
            limit: MAX_TICKERS_PER_ROUTE,
        });
    }

    let listings: Vec<ListingInfo> = snapshot.listings_for_route(&route).cloned().collect();
    Ok(RouteTickerAnswer { listings, tickers })
}

async fn run_perp_poll(
    deps: PollDeps,
    venues: Vec<VenueId>,
    route_map: Vec<(VenueId, Vec<VenueRoute>)>,
    mut venue_cache: AHashMap<VenueId, Arc<VenuePerpSnapshot>>,
    mut refresh_rx: mpsc::Receiver<()>,
    sender: ChannelSender<MarketHeatmapEvent>,
    cancel: CancellationToken,
) {
    let mut state = run_perp_round(
        &deps,
        &venues,
        &route_map,
        &mut venue_cache,
        true,
        &sender,
        &cancel,
    )
    .await;

    loop {
        match state {
            RoundOutcome::Stopped => return,
            RoundOutcome::Scheduled(next_refresh) => {
                let now = Instant::now();
                let remaining = next_refresh.saturating_duration_since(now);
                let tick_step = next_countdown_delay(remaining);
                let next_tick = (now + tick_step).min(next_refresh);
                let has_tick_before_refresh = next_tick < next_refresh;

                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_perp_round(
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                    () = tokio::time::sleep_until(next_refresh) => {
                        state = run_perp_round(
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                    () = tokio::time::sleep_until(next_tick), if has_tick_before_refresh => {
                        let remaining_ms = next_refresh
                            .saturating_duration_since(Instant::now())
                            .as_millis()
                            .min(i64::MAX as u128) as i64;
                        if sender
                            .send_event(MarketHeatmapEvent::CountdownTick {
                                tab: MarketHeatmapTab::Perps,
                                remaining_ms,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            RoundOutcome::Waiting | RoundOutcome::ClosedSleep(_) => {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_perp_round(
                            &deps,
                            &venues,
                            &route_map,
                            &mut venue_cache,
                            false,
                            &sender,
                            &cancel,
                        )
                        .await;
                    }
                }
            }
        }
    }
}

async fn run_perp_round(
    deps: &PollDeps,
    venues: &[VenueId],
    route_map: &[(VenueId, Vec<VenueRoute>)],
    venue_cache: &mut AHashMap<VenueId, Arc<VenuePerpSnapshot>>,
    use_cache: bool,
    sender: &ChannelSender<MarketHeatmapEvent>,
    cancel: &CancellationToken,
) -> RoundOutcome {
    let mut missing: Vec<(VenueId, &[VenueRoute])> = Vec::with_capacity(venues.len());
    for &venue in venues {
        if use_cache && venue_cache.contains_key(&venue) {
            continue;
        }
        let routes = route_map
            .iter()
            .find(|(v, _)| *v == venue)
            .map_or(&[][..], |(_, r)| r.as_slice());
        missing.push((venue, routes));
    }

    if missing.is_empty() {
        return emit_perp_data(venues, venue_cache, deps.refresh_interval, sender).await;
    }

    if sender
        .send_event(MarketHeatmapEvent::Loading {
            tab: MarketHeatmapTab::Perps,
        })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }

    let started = Instant::now();
    let fetch_fut = try_join_all(missing.into_iter().map(|(venue, routes)| {
        fetch_and_parse_perp_venue(deps.catalog.as_ref(), deps.market.as_ref(), venue, routes)
    }));

    let outcome = tokio::select! {
        biased;
        () = cancel.cancelled() => return RoundOutcome::Stopped,
        res = timeout(deps.attempt_timeout, fetch_fut) => res,
    };

    match outcome {
        Ok(Ok(_)) if started.elapsed() >= deps.attempt_timeout => {
            let seconds = deps.attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Perps,
                    error: MarketHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
        Ok(Ok(fetched)) => {
            if !use_cache {
                venue_cache.clear();
            }
            for snap in fetched {
                venue_cache.insert(snap.venue, Arc::new(snap));
            }
            emit_perp_data(venues, venue_cache, deps.refresh_interval, sender).await
        }
        Ok(Err(error)) => {
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Perps,
                    error,
                })
                .await;
            RoundOutcome::Waiting
        }
        Err(_) => {
            let seconds = deps.attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Perps,
                    error: MarketHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
    }
}

async fn emit_perp_data(
    venues: &[VenueId],
    venue_cache: &AHashMap<VenueId, Arc<VenuePerpSnapshot>>,
    refresh_interval: Duration,
    sender: &ChannelSender<MarketHeatmapEvent>,
) -> RoundOutcome {
    for &venue in venues {
        if !venue_cache.contains_key(&venue) {
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::Perps,
                    error: MarketHeatmapError::Market(MarketError::VenueNotLoaded(venue)),
                })
                .await;
            return RoundOutcome::Waiting;
        }
    }
    let next_refresh = Instant::now() + refresh_interval;
    let next_refresh_at_ms =
        unix_millis_now().saturating_add(refresh_interval.as_millis().min(i64::MAX as u128) as i64);
    if sender
        .send_event(MarketHeatmapEvent::PerpData {
            venues: venues.to_vec(),
            venue_cache: venue_cache.clone(),
            next_refresh_at_ms,
        })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }
    RoundOutcome::Scheduled(next_refresh)
}

async fn fetch_and_parse_perp_venue(
    catalog: &dyn CatalogReader,
    market: &dyn MarketDataSource,
    venue: VenueId,
    routes: &[VenueRoute],
) -> Result<VenuePerpSnapshot, MarketHeatmapError> {
    if routes.is_empty() {
        return Err(MarketHeatmapError::Market(MarketError::VenueNotLoaded(
            venue,
        )));
    }
    let answers = try_join_all(
        routes
            .iter()
            .cloned()
            .map(|route| fetch_route_perp_snapshots(catalog, market, route)),
    )
    .await?;
    parse_venue_perp_snapshot(venue, answers)
}

async fn fetch_route_perp_snapshots(
    catalog: &dyn CatalogReader,
    market: &dyn MarketDataSource,
    route: VenueRoute,
) -> Result<RoutePerpAnswer, MarketHeatmapError> {
    let snapshot = catalog.snapshot();
    if !snapshot.is_route_loaded(&route) {
        return Err(MarketHeatmapError::Market(MarketError::VenueNotLoaded(
            route.venue,
        )));
    }

    let snapshots = market
        .all_perp_snapshots(route.clone())
        .await
        .map_err(MarketHeatmapError::Market)?;

    if snapshots.len() > MAX_TICKERS_PER_ROUTE {
        return Err(MarketHeatmapError::TooManyTickers {
            route,
            count: snapshots.len(),
            limit: MAX_TICKERS_PER_ROUTE,
        });
    }

    let listings: Vec<ListingInfo> = snapshot.listings_for_route(&route).cloned().collect();
    Ok(RoutePerpAnswer {
        listings,
        snapshots,
    })
}

async fn run_us_poll(
    deps: PollDeps,
    universe: UsUniverseKind,
    mut cached: Option<Arc<UsUniverseSnapshot>>,
    mut refresh_rx: mpsc::Receiver<()>,
    sender: ChannelSender<MarketHeatmapEvent>,
    cancel: CancellationToken,
) {
    let mut state = run_us_round(&deps, universe, &mut cached, true, &sender, &cancel).await;

    loop {
        match state {
            RoundOutcome::Stopped => return,
            RoundOutcome::Scheduled(next_refresh) => {
                let now = Instant::now();
                let remaining = next_refresh.saturating_duration_since(now);
                let tick_step = next_countdown_delay(remaining);
                let next_tick = (now + tick_step).min(next_refresh);
                let has_tick_before_refresh = next_tick < next_refresh;

                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_us_round(&deps, universe, &mut cached, false, &sender, &cancel).await;
                    }
                    () = tokio::time::sleep_until(next_refresh) => {
                        state = run_us_round(&deps, universe, &mut cached, false, &sender, &cancel).await;
                    }
                    () = tokio::time::sleep_until(next_tick), if has_tick_before_refresh => {
                        let remaining_ms = next_refresh
                            .saturating_duration_since(Instant::now())
                            .as_millis()
                            .min(i64::MAX as u128) as i64;
                        if sender
                            .send_event(MarketHeatmapEvent::CountdownTick {
                                tab: MarketHeatmapTab::UsStocks,
                                remaining_ms,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            RoundOutcome::ClosedSleep(Some(wake_at)) => {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_us_round(&deps, universe, &mut cached, false, &sender, &cancel).await;
                    }
                    () = tokio::time::sleep_until(wake_at) => {
                        let (session, secs) = eval_us_session(deps.calendar.as_ref());
                        if session == MarketSessionKind::Closed {
                            state = RoundOutcome::ClosedSleep(
                                secs.map(|s| Instant::now() + Duration::from_secs(s.max(1))),
                            );
                        } else {
                            state = run_us_round(&deps, universe, &mut cached, false, &sender, &cancel).await;
                        }
                    }
                }
            }
            RoundOutcome::Waiting | RoundOutcome::ClosedSleep(None) => {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    cmd = refresh_rx.recv() => {
                        if cmd.is_none() {
                            return;
                        }
                        state = run_us_round(&deps, universe, &mut cached, false, &sender, &cancel).await;
                    }
                }
            }
        }
    }
}

async fn run_us_round(
    deps: &PollDeps,
    universe: UsUniverseKind,
    cached: &mut Option<Arc<UsUniverseSnapshot>>,
    use_cache: bool,
    sender: &ChannelSender<MarketHeatmapEvent>,
    cancel: &CancellationToken,
) -> RoundOutcome {
    if use_cache && let Some(snap) = cached.as_ref() {
        return emit_us_data(
            &deps.calendar,
            deps.refresh_interval,
            universe,
            snap,
            sender,
        )
        .await;
    }

    if sender
        .send_event(MarketHeatmapEvent::Loading {
            tab: MarketHeatmapTab::UsStocks,
        })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }

    let route = us_equity_route();
    let catalog_snap = deps.catalog.snapshot();
    if !catalog_snap.is_route_loaded(&route) {
        let _ = sender
            .send_event(MarketHeatmapEvent::Failed {
                tab: MarketHeatmapTab::UsStocks,
                error: MarketHeatmapError::Market(MarketError::VenueNotLoaded(route.venue)),
            })
            .await;
        return RoundOutcome::Waiting;
    }

    let keys = listing_keys_for(universe);
    let started = Instant::now();
    let fetch_fut = deps.market.batch_equity_snapshots(keys);

    let outcome = tokio::select! {
        biased;
        () = cancel.cancelled() => return RoundOutcome::Stopped,
        res = timeout(deps.attempt_timeout, fetch_fut) => res,
    };

    match outcome {
        Ok(Ok(_)) if started.elapsed() >= deps.attempt_timeout => {
            let seconds = deps.attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::UsStocks,
                    error: MarketHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
        Ok(Ok(snapshots)) => {
            let snap = Arc::new(UsUniverseSnapshot {
                universe,
                snapshots: snapshots.into(),
                fetched_at_ms: unix_millis_now(),
            });
            *cached = Some(Arc::clone(&snap));
            emit_us_data(
                &deps.calendar,
                deps.refresh_interval,
                universe,
                &snap,
                sender,
            )
            .await
        }
        Ok(Err(err)) => {
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::UsStocks,
                    error: MarketHeatmapError::Market(err),
                })
                .await;
            RoundOutcome::Waiting
        }
        Err(_) => {
            let seconds = deps.attempt_timeout.as_secs().max(1);
            let _ = sender
                .send_event(MarketHeatmapEvent::Failed {
                    tab: MarketHeatmapTab::UsStocks,
                    error: MarketHeatmapError::Timeout { seconds },
                })
                .await;
            RoundOutcome::Waiting
        }
    }
}

async fn emit_us_data(
    calendar: &Option<Arc<dyn MarketCalendarSource>>,
    refresh_interval: Duration,
    universe: UsUniverseKind,
    snapshot: &Arc<UsUniverseSnapshot>,
    sender: &ChannelSender<MarketHeatmapEvent>,
) -> RoundOutcome {
    let (session, seconds_until_next) = eval_us_session(calendar.as_ref());
    if session == MarketSessionKind::Closed {
        if sender
            .send_event(MarketHeatmapEvent::UsStocksData {
                universe,
                snapshot: Arc::clone(snapshot),
                session,
                next_refresh_at_ms: None,
            })
            .await
            .is_err()
        {
            return RoundOutcome::Stopped;
        }
        let wake_at =
            seconds_until_next.map(|secs| Instant::now() + Duration::from_secs(secs.max(1)));
        return RoundOutcome::ClosedSleep(wake_at);
    }

    let next_refresh = Instant::now() + refresh_interval;
    let next_refresh_at_ms =
        unix_millis_now().saturating_add(refresh_interval.as_millis().min(i64::MAX as u128) as i64);
    if sender
        .send_event(MarketHeatmapEvent::UsStocksData {
            universe,
            snapshot: Arc::clone(snapshot),
            session,
            next_refresh_at_ms: Some(next_refresh_at_ms),
        })
        .await
        .is_err()
    {
        return RoundOutcome::Stopped;
    }
    RoundOutcome::Scheduled(next_refresh)
}
