use std::{
    future::ready,
    sync::{
        Arc, Weak,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use config::{hub::VenuesSnapshot, secret::SecretStore};
use data_core::{
    address::EvmAddress,
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use market_model::{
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
    instrument::{CatalogSnapshot, ListingKey},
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
    venue::{
        BINANCE_SPOT, CapabilityId, VenueId, VenueMask, VenueRoute, venue_requires_credentials,
    },
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use transport::{
    hub::TransportHub,
    proxy::router::{ProxyRouter, ProxyRouterEvent, ResolvedRoute, RouteCheck},
};
use url::Url;

use crate::{
    adapter::{
        HyperliquidWalletAdapter, MarketFeedAdapter, PerpStatsAdapter, PredictionAdapter,
        VenueAdapter, VenueContext,
    },
    catalog::CatalogStore,
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};

const IDLE_PROBE_COOLDOWN: Duration = Duration::from_secs(5);
const RETIRED_CATALOG_OFFLOAD_THRESHOLD: usize = 256;

struct IdleProbeSlot {
    cancel: Option<CancellationToken>,
    probe_id: u64,
    inflight: bool,
    last_probed_at: Option<Instant>,
    last_target_url: Option<Url>,
    last_route: Option<ResolvedRoute>,
}

impl IdleProbeSlot {
    fn new() -> Self {
        Self {
            cancel: None,
            probe_id: 0,
            inflight: false,
            last_probed_at: None,
            last_target_url: None,
            last_route: None,
        }
    }
}

struct IdleProbeController {
    slots: Mutex<[IdleProbeSlot; VenueId::ALL.len()]>,
    next_probe_id: AtomicU64,
}

impl IdleProbeController {
    fn new() -> Self {
        Self {
            slots: Mutex::new(std::array::from_fn(|_| IdleProbeSlot::new())),
            next_probe_id: AtomicU64::new(0),
        }
    }

    fn cancel_slot(&self, venue: VenueId) {
        let mut slots = self.slots.lock();
        let slot = &mut slots[venue as usize];
        if let Some(cancel) = slot.cancel.take() {
            cancel.cancel();
        }
        slot.probe_id = self.next_probe_id.fetch_add(1, Ordering::Relaxed) + 1;
        slot.inflight = false;
    }

    fn reset_slot(&self, venue: VenueId) {
        let mut slots = self.slots.lock();
        let slot = &mut slots[venue as usize];
        if let Some(cancel) = slot.cancel.take() {
            cancel.cancel();
        }
        slot.probe_id = self.next_probe_id.fetch_add(1, Ordering::Relaxed) + 1;
        slot.inflight = false;
        slot.last_probed_at = None;
        slot.last_target_url = None;
        slot.last_route = None;
    }
}

struct MarketHubRuntime {
    adapters: [Option<Arc<dyn VenueAdapter>>; VenueId::ALL.len()],
    ctx: VenueContext,
    loaded_mask: AtomicU8,
    venue_epochs: [AtomicU64; VenueId::ALL.len()],
    idle_probes: IdleProbeController,
}

impl MarketHubRuntime {
    fn adapter(&self, venue: VenueId) -> Option<&Arc<dyn VenueAdapter>> {
        self.adapters[venue as usize].as_ref()
    }

    fn is_loaded(&self, venue: VenueId) -> bool {
        (self.loaded_mask.load(Ordering::Acquire) & VenueMask::single(venue).bits()) != 0
    }

    fn spawn_idle_probe(self: &Arc<Self>, venue: VenueId, force: bool) {
        if force {
            self.ctx.ws_pool.remove_idle_probe_metric(venue);
        }
        if !self.is_loaded(venue) || self.ctx.ws_pool.has_active_venue_ws(venue) {
            if force {
                self.idle_probes.cancel_slot(venue);
            }
            return;
        }
        let Some(adapter) = self.adapter(venue) else {
            return;
        };

        let now = Instant::now();
        if !force {
            let slots = self.idle_probes.slots.lock();
            let slot = &slots[venue as usize];
            if slot.inflight
                || slot
                    .last_probed_at
                    .is_some_and(|t| now.saturating_duration_since(t) < IDLE_PROBE_COOLDOWN)
            {
                return;
            }
        }

        let Some(target) = adapter.probe_target(&self.ctx) else {
            if force {
                self.idle_probes.cancel_slot(venue);
            }
            return;
        };

        let probe_cancel = self.ctx.ws_pool.venue_token(venue).child_token();
        let expected_ws_epoch = self.ctx.ws_pool.venue_epoch(venue);
        let my_id;
        let expected_epoch;
        {
            let mut slots = self.idle_probes.slots.lock();
            if !self.is_loaded(venue) || self.ctx.ws_pool.has_active_venue_ws(venue) {
                return;
            }
            let slot = &mut slots[venue as usize];
            if !force
                && (slot.inflight
                    || slot
                        .last_probed_at
                        .is_some_and(|t| now.saturating_duration_since(t) < IDLE_PROBE_COOLDOWN))
            {
                return;
            }
            if force && let Some(cancel) = slot.cancel.take() {
                cancel.cancel();
            }
            my_id = self
                .idle_probes
                .next_probe_id
                .fetch_add(1, Ordering::Relaxed)
                + 1;
            slot.cancel = Some(probe_cancel.clone());
            slot.probe_id = my_id;
            slot.inflight = true;
            slot.last_probed_at = Some(now);
            slot.last_target_url = Some(target.url.clone());
            slot.last_route = None;
            expected_epoch = self.venue_epochs[venue as usize].load(Ordering::Acquire);
        }

        let runtime_ref = Arc::clone(self);
        self.ctx.runtime.spawn(async move {
            let resolved_route = runtime_ref
                .ctx
                .transport
                .router()
                .resolve(&target.route_key, &target.url)
                .ok();
            {
                let mut slots = runtime_ref.idle_probes.slots.lock();
                let slot = &mut slots[venue as usize];
                if slot.probe_id == my_id {
                    slot.last_route = resolved_route;
                }
            }
            let res = runtime_ref
                .ctx
                .transport
                .prober()
                .probe(&target.route_key, &target.url, &probe_cancel)
                .await;
            {
                let mut slots = runtime_ref.idle_probes.slots.lock();
                let slot = &mut slots[venue as usize];
                if slot.probe_id == my_id {
                    slot.inflight = false;
                    slot.cancel = None;
                }
            }
            if let Ok(sample) = res
                && !probe_cancel.is_cancelled()
                && runtime_ref.venue_epochs[venue as usize].load(Ordering::Acquire)
                    == expected_epoch
                && runtime_ref.is_loaded(venue)
                && !runtime_ref.ctx.ws_pool.has_active_venue_ws(venue)
            {
                runtime_ref.ctx.ws_pool.upsert_idle_probe_metric_checked(
                    venue,
                    expected_ws_epoch,
                    WsConnectionMetrics {
                        id: format_smolstr!("{}:probe", venue.as_str()),
                        label: target.label,
                        short_label: target.short_label,
                        scope: SmolStr::new_static("probe"),
                        kind: WsMetricKind::IdleProbe,
                        state: WsConnectionState::Connected,
                        rtt_ms: Some(sample.rtt_ms),
                        updated_at: UnixMillis::now(),
                    },
                );
            }
        });
    }

    fn idle_probe_route_changed(&self, venue: VenueId, router: &ProxyRouter) -> bool {
        if !self.is_loaded(venue) || self.ctx.ws_pool.has_active_venue_ws(venue) {
            return false;
        }
        let Some(adapter) = self.adapter(venue) else {
            return false;
        };
        let Some(target) = adapter.probe_target(&self.ctx) else {
            return false;
        };
        let (probe_id, active_route) = {
            let slots = self.idle_probes.slots.lock();
            let slot = &slots[venue as usize];
            if slot.last_target_url.as_ref() != Some(&target.url) {
                return true;
            }
            match &slot.last_route {
                None => return slot.inflight || slot.last_probed_at.is_some(),
                Some(active) => (slot.probe_id, active.clone()),
            }
        };
        match router.check_route(&target.route_key, &target.url, &active_route) {
            RouteCheck::Unchanged => false,
            RouteCheck::MetadataUpdated(next) => {
                let mut slots = self.idle_probes.slots.lock();
                let slot = &mut slots[venue as usize];
                if slot.probe_id == probe_id && slot.last_target_url.as_ref() == Some(&target.url) {
                    slot.last_route = Some(next);
                }
                false
            }
            RouteCheck::Changed => true,
        }
    }
}

pub struct MarketHub {
    shared: Arc<MarketHubRuntime>,
    hub_cancel: CancellationToken,
    catalog: Arc<CatalogStore>,
    states: Mutex<[VenueLoadState; VenueId::ALL.len()]>,
    states_tx: watch::Sender<Arc<[(VenueId, VenueLoadState)]>>,
    load_cancels: Mutex<[Option<(u64, CancellationToken)>; VenueId::ALL.len()]>,
    next_load_id: AtomicU64,
    active_load_ids: [AtomicU64; VenueId::ALL.len()],
    venue_commits: [Mutex<()>; VenueId::ALL.len()],
}

impl Drop for MarketHub {
    fn drop(&mut self) {
        self.hub_cancel.cancel();
    }
}

impl MarketHub {
    pub fn new(
        runtime: Handle,
        transport: Arc<TransportHub>,
        venues_config: watch::Receiver<Arc<VenuesSnapshot>>,
        secrets: Arc<dyn SecretStore>,
        adapters: Vec<Arc<dyn VenueAdapter>>,
        reconnect: ReconnectPolicy,
    ) -> Self {
        let ws_pool = Arc::new(WsConnectionPool::new(
            runtime.clone(),
            Arc::clone(&transport),
            reconnect,
        ));
        let mut adapter_slots: [Option<Arc<dyn VenueAdapter>>; VenueId::ALL.len()] =
            std::array::from_fn(|_| None);
        for adapter in adapters {
            let idx = adapter.venue_id() as usize;
            adapter_slots[idx] = Some(adapter);
        }
        let initial_slice: Arc<[(VenueId, VenueLoadState)]> = VenueId::ALL
            .iter()
            .map(|&v| (v, VenueLoadState::Unloaded))
            .collect();
        let (states_tx, _) = watch::channel(initial_slice);

        let proxy_rx = transport.router().subscribe();
        let venues_rx = venues_config.clone();
        let initial_venues = venues_rx.borrow().clone();
        let router_watch = Arc::clone(transport.router());
        let hub_cancel = transport.lifecycle().token().child_token();
        let watch_cancel = hub_cancel.clone();
        let watch_handle = runtime.clone();

        let ctx = VenueContext {
            runtime,
            transport,
            ws_pool,
            venues_config,
            secrets,
        };
        let shared = Arc::new(MarketHubRuntime {
            adapters: adapter_slots,
            ctx,
            loaded_mask: AtomicU8::new(0),
            venue_epochs: std::array::from_fn(|_| AtomicU64::new(1)),
            idle_probes: IdleProbeController::new(),
        });

        let weak_shared = Arc::downgrade(&shared);
        watch_handle.spawn(async move {
            watch_config_changes(
                weak_shared,
                router_watch,
                proxy_rx,
                venues_rx,
                initial_venues,
                watch_cancel,
            )
            .await;
        });

        Self {
            shared,
            hub_cancel,
            catalog: Arc::new(CatalogStore::new()),
            states: Mutex::new(std::array::from_fn(|_| VenueLoadState::Unloaded)),
            states_tx,
            load_cancels: Mutex::new(std::array::from_fn(|_| None)),
            next_load_id: AtomicU64::new(0),
            active_load_ids: std::array::from_fn(|_| AtomicU64::new(0)),
            venue_commits: std::array::from_fn(|_| Mutex::new(())),
        }
    }

    pub fn context(&self) -> &VenueContext {
        &self.shared.ctx
    }

    pub fn ws_pool(&self) -> &Arc<WsConnectionPool> {
        &self.shared.ctx.ws_pool
    }

    pub fn subscribe_ws_metrics(&self) -> watch::Receiver<Arc<[WsConnectionMetrics]>> {
        self.shared.ctx.ws_pool.subscribe_metrics()
    }

    fn adapter(&self, venue: VenueId) -> Result<&Arc<dyn VenueAdapter>, MarketError> {
        self.shared
            .adapter(venue)
            .ok_or(MarketError::VenueNotLoaded(venue))
    }

    fn ensure_loaded(&self, venue: VenueId) -> Result<(), MarketError> {
        if self.shared.is_loaded(venue) {
            Ok(())
        } else {
            Err(MarketError::VenueNotLoaded(venue))
        }
    }

    fn market_feed_for(
        &self,
        route: &VenueRoute,
        cap: CapabilityId,
    ) -> Result<&dyn MarketFeedAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?
            .market_feed()
            .ok_or_else(|| MarketError::unsupported_capability(route.clone(), cap))
    }

    fn perp_stats_for(
        &self,
        route: &VenueRoute,
        cap: CapabilityId,
    ) -> Result<&dyn PerpStatsAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?
            .perp_stats()
            .ok_or_else(|| MarketError::unsupported_capability(route.clone(), cap))
    }

    fn prediction_for(
        &self,
        route: &VenueRoute,
        cap: CapabilityId,
    ) -> Result<&dyn PredictionAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?
            .prediction_feed()
            .ok_or_else(|| MarketError::unsupported_capability(route.clone(), cap))
    }

    fn hl_wallet_for(
        &self,
        route: &VenueRoute,
    ) -> Result<&dyn HyperliquidWalletAdapter, MarketError> {
        self.ensure_loaded(route.venue)?;
        self.adapter(route.venue)?
            .hyperliquid_wallet()
            .ok_or_else(|| MarketError::unsupported_capability(route.clone(), CapabilityId::Wallet))
    }

    fn hl_wallet_for_routes(
        &self,
        routes: &[VenueRoute],
    ) -> Result<&dyn HyperliquidWalletAdapter, MarketError> {
        if let Some(first) = routes.first() {
            for route in routes {
                self.ensure_loaded(route.venue)?;
            }
            if routes.iter().skip(1).any(|r| r.venue != first.venue) {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static(
                        "hyperliquid wallet request requires routes from a single venue",
                    ),
                });
            }
            self.hl_wallet_for(first)
        } else {
            let route = VenueRoute::new_static(VenueId::Hyperliquid, "core-perp");
            self.hl_wallet_for(&route)
        }
    }

    fn set_state(&self, venue: VenueId, next: VenueLoadState) {
        let mut guard = self.states.lock();
        guard[venue as usize] = next;
        let snap: Arc<[(VenueId, VenueLoadState)]> = VenueId::ALL
            .iter()
            .map(|&v| (v, guard[v as usize].clone()))
            .collect();
        self.states_tx.send_replace(snap);
    }
}

async fn watch_config_changes(
    shared: Weak<MarketHubRuntime>,
    router: Arc<ProxyRouter>,
    mut proxy_rx: watch::Receiver<ProxyRouterEvent>,
    mut venues_rx: watch::Receiver<Arc<VenuesSnapshot>>,
    mut prev_venues: Arc<VenuesSnapshot>,
    cancel: CancellationToken,
) {
    let mut proxy_closed = false;
    let mut venues_closed = false;
    loop {
        if proxy_closed && venues_closed {
            return;
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            res = proxy_rx.changed(), if !proxy_closed => {
                if res.is_err() {
                    proxy_closed = true;
                    continue;
                }
                let Some(hub) = shared.upgrade() else {
                    return;
                };
                let _ = proxy_rx.borrow_and_update();
                hub.ctx.transport.evict_stale();
                let mut invalidated = hub.ctx.ws_pool.invalidate_stale_routes(&router);
                for adapter in hub.adapters.iter().flatten() {
                    if adapter.on_proxy_changed(&hub.ctx) {
                        invalidated.insert(adapter.venue_id());
                    }
                }
                for venue in VenueId::ALL {
                    if invalidated.contains(venue) || hub.idle_probe_route_changed(venue, &router) {
                        hub.ctx.ws_pool.remove_idle_probe_metric(venue);
                        hub.spawn_idle_probe(venue, true);
                    }
                }
            }
            res = venues_rx.changed(), if !venues_closed => {
                if res.is_err() {
                    venues_closed = true;
                    continue;
                }
                let Some(hub) = shared.upgrade() else {
                    return;
                };
                let next = venues_rx.borrow_and_update().clone();
                if prev_venues.settings.binance_spot_ws != next.settings.binance_spot_ws {
                    hub.ctx.ws_pool.invalidate_venue_where(
                        VenueId::Binance,
                        StreamCloseReason::RouteChanged,
                        |k| k.scope == BINANCE_SPOT,
                    );
                    hub.ctx.ws_pool.remove_idle_probe_metric(VenueId::Binance);
                    hub.spawn_idle_probe(VenueId::Binance, true);
                }
                if prev_venues.settings.okx_region != next.settings.okx_region {
                    hub.ctx.ws_pool.invalidate_venue_where(
                        VenueId::Okx,
                        StreamCloseReason::RouteChanged,
                        |_| true,
                    );
                    hub.ctx.ws_pool.remove_idle_probe_metric(VenueId::Okx);
                    hub.spawn_idle_probe(VenueId::Okx, true);
                }
                let lb_region_changed =
                    prev_venues.settings.longbridge_region != next.settings.longbridge_region;
                let lb_creds_changed = prev_venues.settings.longbridge_has_credentials
                    != next.settings.longbridge_has_credentials
                    || prev_venues.longbridge_credentials_generation
                        != next.longbridge_credentials_generation;
                if lb_region_changed || lb_creds_changed {
                    let reason = if lb_creds_changed {
                        StreamCloseReason::Authentication
                    } else {
                        StreamCloseReason::RouteChanged
                    };
                    if let Some(adapter) = hub.adapter(VenueId::Longbridge) {
                        adapter.on_venue_config_changed(&hub.ctx, reason);
                    }
                    hub.ctx.ws_pool.invalidate_venue_where(
                        VenueId::Longbridge,
                        reason,
                        |_| true,
                    );
                }
                if lb_region_changed {
                    hub.ctx.ws_pool.remove_idle_probe_metric(VenueId::Longbridge);
                    hub.spawn_idle_probe(VenueId::Longbridge, true);
                }
                let kalshi_creds_changed = prev_venues.settings.kalshi_has_credentials
                    != next.settings.kalshi_has_credentials
                    || prev_venues.kalshi_credentials_generation
                        != next.kalshi_credentials_generation;
                if kalshi_creds_changed {
                    if let Some(adapter) = hub.adapter(VenueId::Kalshi) {
                        adapter.on_venue_config_changed(&hub.ctx, StreamCloseReason::Authentication);
                    }
                    hub.ctx.ws_pool.invalidate_venue_where(
                        VenueId::Kalshi,
                        StreamCloseReason::Authentication,
                        |_| true,
                    );
                    hub.ctx.ws_pool.remove_idle_probe_metric(VenueId::Kalshi);
                    hub.spawn_idle_probe(VenueId::Kalshi, true);
                }
                prev_venues = next;
            }
        }
    }
}

impl VenueDirectory for MarketHub {
    fn venues(&self) -> Vec<VenueId> {
        VenueId::ALL
            .iter()
            .copied()
            .filter(|&v| self.shared.adapter(v).is_some())
            .collect()
    }

    fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.states.lock()[venue as usize].clone()
    }

    fn is_loaded(&self, venue: VenueId) -> bool {
        self.shared.is_loaded(venue)
    }

    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
        self.states_tx.subscribe()
    }

    fn needs_credentials(&self, venue: VenueId) -> bool {
        if !venue_requires_credentials(venue) {
            return false;
        }
        let snap = self.shared.ctx.venues_config.borrow();
        match venue {
            VenueId::Longbridge => !snap.settings.longbridge_has_credentials,
            VenueId::Kalshi => !snap.settings.kalshi_has_credentials,
            _ => false,
        }
    }

    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>> {
        Box::pin(async move {
            let adapter = Arc::clone(self.adapter(venue)?);
            let load_id;
            let load_epoch;
            let was_loaded;
            let token = self.shared.ctx.transport.lifecycle().token().child_token();

            {
                let _commit = self.venue_commits[venue as usize].lock();
                load_epoch = self.shared.venue_epochs[venue as usize].load(Ordering::Acquire);
                was_loaded = self.is_loaded(venue);

                if self.needs_credentials(venue) {
                    let err = MarketError::CredentialsRequired(venue);
                    let superseded_id = self.next_load_id.fetch_add(1, Ordering::Relaxed) + 1;
                    self.active_load_ids[venue as usize].store(superseded_id, Ordering::Release);
                    if let Some((_, prev)) = self.load_cancels.lock()[venue as usize].take() {
                        prev.cancel();
                    }
                    if !was_loaded {
                        self.set_state(venue, VenueLoadState::Failed(err.clone()));
                    }
                    return Err(err);
                }

                load_id = self.next_load_id.fetch_add(1, Ordering::Relaxed) + 1;
                self.active_load_ids[venue as usize].store(load_id, Ordering::Release);
                let mut cancels = self.load_cancels.lock();
                if let Some((_, prev)) = cancels[venue as usize].replace((load_id, token.clone())) {
                    prev.cancel();
                }
                drop(cancels);
                self.set_state(venue, VenueLoadState::Loading);
            }

            let res = adapter.load_catalog(&self.shared.ctx, &token).await;

            let should_probe;
            let outcome = {
                let _commit = self.venue_commits[venue as usize].lock();
                {
                    let mut cancels = self.load_cancels.lock();
                    if cancels[venue as usize]
                        .as_ref()
                        .is_some_and(|(id, _)| *id == load_id)
                    {
                        cancels[venue as usize] = None;
                    }
                }
                let is_current_load =
                    self.active_load_ids[venue as usize].load(Ordering::Acquire) == load_id;
                let epoch_changed =
                    self.shared.venue_epochs[venue as usize].load(Ordering::Acquire) != load_epoch;

                match res {
                    Ok(loaded) => {
                        if epoch_changed || token.is_cancelled() || !is_current_load {
                            should_probe = false;
                            Err(MarketError::Cancelled)
                        } else {
                            self.shared
                                .loaded_mask
                                .fetch_or(VenueMask::single(venue).bits(), Ordering::AcqRel);
                            self.catalog.replace_venue(venue, loaded);
                            self.set_state(venue, VenueLoadState::Loaded);
                            should_probe = true;
                            Ok(())
                        }
                    }
                    Err(MarketError::Cancelled) => {
                        should_probe = false;
                        if epoch_changed {
                            Err(MarketError::Cancelled)
                        } else {
                            if is_current_load {
                                if was_loaded && self.is_loaded(venue) {
                                    self.set_state(venue, VenueLoadState::Loaded);
                                } else {
                                    self.set_state(venue, VenueLoadState::Unloaded);
                                }
                            }
                            Err(MarketError::Cancelled)
                        }
                    }
                    Err(err) => {
                        should_probe = false;
                        if epoch_changed {
                            Err(MarketError::Cancelled)
                        } else {
                            if is_current_load {
                                if was_loaded && self.is_loaded(venue) {
                                    self.set_state(venue, VenueLoadState::Loaded);
                                } else if !token.is_cancelled() {
                                    self.set_state(venue, VenueLoadState::Failed(err.clone()));
                                } else {
                                    self.set_state(venue, VenueLoadState::Unloaded);
                                }
                            }
                            Err(err)
                        }
                    }
                }
            };

            if should_probe {
                self.shared.spawn_idle_probe(venue, true);
            }
            outcome
        })
    }

    fn cancel_load(&self, venue: VenueId) {
        let _commit = self.venue_commits[venue as usize].lock();
        if let Some((_, token)) = self.load_cancels.lock()[venue as usize].take() {
            let next_id = self.next_load_id.fetch_add(1, Ordering::Relaxed) + 1;
            self.active_load_ids[venue as usize].store(next_id, Ordering::Release);
            token.cancel();
            let next = if self.is_loaded(venue) {
                VenueLoadState::Loaded
            } else {
                VenueLoadState::Unloaded
            };
            self.set_state(venue, next);
        }
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let retired = {
                let _commit = self.venue_commits[venue as usize].lock();
                self.shared
                    .loaded_mask
                    .fetch_and(!VenueMask::single(venue).bits(), Ordering::AcqRel);
                self.shared.venue_epochs[venue as usize].fetch_add(1, Ordering::AcqRel);
                self.shared.idle_probes.reset_slot(venue);
                if let Some((_, token)) = self.load_cancels.lock()[venue as usize].take() {
                    token.cancel();
                }
                let (_, retired) = self.catalog.remove_venue_retiring(venue);
                if let Ok(adapter) = self.adapter(venue) {
                    adapter.disconnect();
                }
                self.shared.ctx.ws_pool.close_venue(venue);
                self.set_state(venue, VenueLoadState::Unloaded);
                retired
            };
            if let Some((old_venue, old_snapshot)) = retired
                && old_venue.listings.len() + old_snapshot.listings().len()
                    >= RETIRED_CATALOG_OFFLOAD_THRESHOLD
            {
                self.shared.ctx.runtime.spawn(async move {
                    drop(old_venue);
                    drop(old_snapshot);
                });
            }
        })
    }

    fn probe_idle_venues(&self) {
        for venue in VenueId::ALL {
            self.shared.spawn_idle_probe(venue, false);
        }
    }
}

impl CatalogReader for MarketHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.catalog.snapshot()
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.catalog.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.adapter(route.venue)?.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.adapter(route.venue)?.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.adapter(route.venue)?.order_book_depth(route)
    }
}

impl MarketDataSource for MarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        match self.market_feed_for(&query.listing.route, CapabilityId::Candlesticks) {
            Ok(feed) => feed.candles(&self.shared.ctx, query),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        match self.market_feed_for(&listing.route, CapabilityId::Candlesticks) {
            Ok(feed) => feed.subscribe_candles(&self.shared.ctx, listing, timeframe, adjustment),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        match self.market_feed_for(&listing.route, CapabilityId::OrderBook) {
            Ok(feed) => feed.order_book(&self.shared.ctx, listing, depth),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        match self.market_feed_for(&listing.route, CapabilityId::OrderBook) {
            Ok(feed) => feed.subscribe_order_book(&self.shared.ctx, listing, depth),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        match self.market_feed_for(&listing.route, CapabilityId::MarketTrade) {
            Ok(feed) => feed.trades(&self.shared.ctx, listing, limit),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        match self.market_feed_for(&listing.route, CapabilityId::MarketTrade) {
            Ok(feed) => feed.subscribe_trades(&self.shared.ctx, listing),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        match self.market_feed_for(&route, CapabilityId::ForceOrder) {
            Ok(feed) => feed.subscribe_force_orders(&self.shared.ctx, route),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        match self.market_feed_for(&listing.route, CapabilityId::Tickers) {
            Ok(feed) => feed.ticker(&self.shared.ctx, listing),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        match self.market_feed_for(&route, CapabilityId::AllTickers) {
            Ok(feed) => feed.all_tickers(&self.shared.ctx, route),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn all_perp_snapshots(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        match self.market_feed_for(&route, CapabilityId::PerpSnapshots) {
            Ok(feed) => feed.all_perp_snapshots(&self.shared.ctx, route),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn batch_equity_snapshots(
        &self,
        listings: Vec<ListingKey>,
    ) -> BoxFuture<'_, Result<Vec<EquitySnapshot>, MarketError>> {
        let Some(first) = listings.first() else {
            return Box::pin(ready(Ok(Vec::new())));
        };
        let route = first.route.clone();
        if listings.iter().skip(1).any(|key| key.route != route) {
            return Box::pin(ready(Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static(
                    "batch equity snapshots require listings from a single route",
                ),
            })));
        }
        match self.market_feed_for(&route, CapabilityId::BatchEquitySnapshots) {
            Ok(feed) => feed.batch_equity_snapshots(&self.shared.ctx, listings),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        match self.market_feed_for(&listing.route, CapabilityId::Tickers) {
            Ok(feed) => feed.subscribe_ticker(&self.shared.ctx, listing),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        match self.perp_stats_for(&query.listing.route, CapabilityId::OpenInterest) {
            Ok(stats) => stats.open_interest(&self.shared.ctx, query),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        match self.perp_stats_for(&query.listing.route, CapabilityId::TopTraderAccountRatio) {
            Ok(stats) => stats.top_trader_account_ratio(&self.shared.ctx, query),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        match self.perp_stats_for(&query.listing.route, CapabilityId::TopTraderPositionRatio) {
            Ok(stats) => stats.top_trader_position_ratio(&self.shared.ctx, query),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        match self.perp_stats_for(&query.listing.route, CapabilityId::LongShortAccountRatio) {
            Ok(stats) => stats.long_short_account_ratio(&self.shared.ctx, query),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        match self.perp_stats_for(&query.listing.route, CapabilityId::TakerVolume) {
            Ok(stats) => stats.taker_volume(&self.shared.ctx, query),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        let route = VenueRoute::new_static(query.venue, "predict");
        match self.prediction_for(&route, CapabilityId::PredictionEvents) {
            Ok(pred) => pred.prediction_events(&self.shared.ctx, query),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        match self.prediction_for(&event.route, CapabilityId::PredictionEvents) {
            Ok(pred) => pred.prediction_event(&self.shared.ctx, event),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        match self.prediction_for(&event.route, CapabilityId::PredictionEvents) {
            Ok(pred) => pred.prediction_series(&self.shared.ctx, event, legs, range),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        match self.prediction_for(&event.route, CapabilityId::PredictionEvents) {
            Ok(pred) => pred.subscribe_prediction_series(&self.shared.ctx, event, legs),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        match self.prediction_for(&event.route, CapabilityId::PredictionOrderBook) {
            Ok(pred) => pred.prediction_order_book(&self.shared.ctx, event, legs, leg),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        match self.prediction_for(&event.route, CapabilityId::PredictionOrderBook) {
            Ok(pred) => pred.subscribe_prediction_order_book(&self.shared.ctx, event, legs, leg),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        match self.prediction_for(&event.route, CapabilityId::PredictionTrades) {
            Ok(pred) => pred.prediction_trades(&self.shared.ctx, event, legs, leg, limit),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        match self.prediction_for(&event.route, CapabilityId::PredictionTrades) {
            Ok(pred) => pred.subscribe_prediction_trades(&self.shared.ctx, event, legs, leg),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }
}

impl HyperliquidWalletSource for MarketHub {
    fn spot_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.spot_state(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn perpetual_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.perpetual_state(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn spot_pairs(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.spot_pairs(&self.shared.ctx, route),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.open_orders(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn historical_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidHistoricalOrder>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.historical_orders(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.user_fills(&self.shared.ctx, routes, address, aggregate_by_time),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_fills_by_time(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.user_fills_by_time(&self.shared.ctx, routes, address, start, end),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: Option<UnixMillis>,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidLedgerEvent>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.user_ledger(&self.shared.ctx, routes, address, start, end),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_portfolio(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPortfolio, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.user_portfolio(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_funding(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidFundingEvent>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.user_funding(&self.shared.ctx, routes, address, start, end),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_vault_equities(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidVaultEquity>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.user_vault_equities(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidTwapSliceFill>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.user_twap_slice_fills(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_abstraction(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserAbstraction, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.user_abstraction(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn borrow_lend_user_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidBorrowLendUserState, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.borrow_lend_user_state(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn delegator_summary(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidDelegatorSummary, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.delegator_summary(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn delegations(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegation>, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.delegations(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn delegator_rewards(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegatorReward>, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.delegator_rewards(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn vault_details(
        &self,
        route: VenueRoute,
        vault_address: EvmAddress,
    ) -> BoxFuture<'_, Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.vault_details(&self.shared.ctx, route, vault_address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn sub_accounts(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSubAccount>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.sub_accounts(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_role(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserRole, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.user_role(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn user_fees(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserFees, MarketError>> {
        match self.hl_wallet_for(&route) {
            Ok(hl) => hl.user_fees(&self.shared.ctx, route, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_clearinghouse_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_clearinghouse_state(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_spot_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_spot_state(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_open_orders(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_user_fills(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_user_ledger(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_user_fundings(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_user_fundings(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_user_twap_slice_fills(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_twap_states(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_twap_states(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_user_twap_history(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_user_twap_history(&self.shared.ctx, routes, address),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    fn subscribe_fast_contexts(
        &self,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        match self.hl_wallet_for_routes(&routes) {
            Ok(hl) => hl.subscribe_fast_contexts(&self.shared.ctx, routes),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }
}
