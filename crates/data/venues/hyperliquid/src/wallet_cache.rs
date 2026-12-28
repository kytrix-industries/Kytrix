#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use data_core::{
    address::EvmAddress,
    decimal::Decimal,
    stream::{
        DataStream, PushOutcome, StreamCloseReason, StreamEvent, StreamProducer, StreamState,
        data_stream_channel,
    },
};
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidUserRole, HyperliquidVaultDetails,
        HyperliquidWalletUpdate,
    },
    instrument::ListingKey,
    venue::VenueRoute,
};
use market_runtime::{adapter::VenueContext, ws_pool::WsMessageFilter};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use transport::ws::WsMessage;

use crate::{
    catalog::CatalogIndex,
    client::HyperliquidClient,
    config::{HYPERLIQUID_MAX_FAST_CTX_BYTES, HYPERLIQUID_MAX_FAST_CTX_COINS},
    rate_limit::{WEIGHT_HEAVY, WEIGHT_USER_ROLE},
    wallet::{apply_patch_field, convert_user_role, convert_vault_details},
    wire::{
        FastAssetCtxDecoder, InfoUserReq, InfoVaultDetailsReq, WireUserRole, WireVaultDetails,
        WsDecodeResult, WsSimpleSub, WsSubMessage, decode_ws_channel_borrowed_str_checked,
        matches_ws_channel,
    },
};

pub(crate) const VAULT_DETAILS_TTL: Duration = Duration::from_secs(300);
pub(crate) const VAULT_DETAILS_NEG_TTL: Duration = Duration::from_secs(60);
pub(crate) const VAULT_DETAILS_MAX_ENTRIES: usize = 256;

pub(crate) const USER_ROLE_TTL: Duration = Duration::from_secs(600);
pub(crate) const USER_ROLE_MISSING_TTL: Duration = Duration::from_secs(30);
pub(crate) const USER_ROLE_MAX_ENTRIES: usize = 512;

const FAST_CTX_STREAM_CAPACITY: usize = 256;

type VaultWatchRx =
    watch::Receiver<Option<Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>>>;

struct CachedVaultEntry {
    fetched_at: Instant,
    value: Option<Arc<HyperliquidVaultDetails>>,
}

struct InFlightVault {
    epoch: u64,
    flight_id: u64,
    rx: VaultWatchRx,
}

struct VaultDetailsCacheState {
    epoch: u64,
    next_flight_id: u64,
    entries: AHashMap<EvmAddress, CachedVaultEntry>,
    inflight: AHashMap<EvmAddress, InFlightVault>,
}

pub(crate) struct VaultDetailsCache {
    ttl: Duration,
    neg_ttl: Duration,
    max_entries: usize,
    state: Mutex<VaultDetailsCacheState>,
}

struct VaultInflightGuard {
    cache: Arc<VaultDetailsCache>,
    vault_address: EvmAddress,
    flight_id: u64,
    armed: bool,
}

impl Drop for VaultInflightGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self.cache.state.lock();
            if guard
                .inflight
                .get(&self.vault_address)
                .is_some_and(|f| f.flight_id == self.flight_id)
            {
                guard.inflight.remove(&self.vault_address);
            }
        }
    }
}

impl VaultDetailsCache {
    pub(crate) fn new(initial_epoch: u64) -> Self {
        Self::with_config(
            initial_epoch,
            VAULT_DETAILS_TTL,
            VAULT_DETAILS_NEG_TTL,
            VAULT_DETAILS_MAX_ENTRIES,
        )
    }

    pub(crate) fn with_config(
        initial_epoch: u64,
        ttl: Duration,
        neg_ttl: Duration,
        max_entries: usize,
    ) -> Self {
        Self {
            ttl,
            neg_ttl,
            max_entries: max_entries.max(1),
            state: Mutex::new(VaultDetailsCacheState {
                epoch: initial_epoch,
                next_flight_id: 0,
                entries: AHashMap::new(),
                inflight: AHashMap::new(),
            }),
        }
    }

    pub(crate) fn clear(&self, next_epoch: u64) {
        let mut guard = self.state.lock();
        guard.epoch = next_epoch;
        guard.entries.clear();
        guard.inflight.clear();
    }

    fn is_entry_fresh(&self, entry: &CachedVaultEntry, now: Instant) -> bool {
        let limit = if entry.value.is_some() {
            self.ttl
        } else {
            self.neg_ttl
        };
        now.saturating_duration_since(entry.fetched_at) < limit
    }

    pub(crate) async fn get_or_fetch(
        self: &Arc<Self>,
        client: &Arc<HyperliquidClient>,
        ctx: &VenueContext,
        vault_address: EvmAddress,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<HyperliquidVaultDetails>>, MarketError> {
        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let rx = {
            let mut guard = self.state.lock();
            let now = Instant::now();
            if let Some(entry) = guard.entries.get(&vault_address)
                && self.is_entry_fresh(entry, now)
            {
                return Ok(entry.value.clone());
            }
            if let Some(flight) = guard.inflight.get(&vault_address)
                && flight.epoch == guard.epoch
            {
                flight.rx.clone()
            } else {
                self.spawn_fetch_locked(&mut guard, client, ctx, vault_address)
            }
        };
        wait_watch_result(rx, cancel).await
    }

    fn spawn_fetch_locked(
        self: &Arc<Self>,
        guard: &mut VaultDetailsCacheState,
        client: &Arc<HyperliquidClient>,
        ctx: &VenueContext,
        vault_address: EvmAddress,
    ) -> VaultWatchRx {
        let epoch = guard.epoch;
        let flight_id = guard.next_flight_id.wrapping_add(1).max(1);
        guard.next_flight_id = flight_id;
        let (tx, rx) = watch::channel(None);
        guard.inflight.insert(
            vault_address,
            InFlightVault {
                epoch,
                flight_id,
                rx: rx.clone(),
            },
        );

        let cache_ref = Arc::clone(self);
        let client_ref = Arc::clone(client);
        let ctx_owned = ctx.clone();
        ctx.runtime.spawn(async move {
            let mut cleanup = VaultInflightGuard {
                cache: Arc::clone(&cache_ref),
                vault_address,
                flight_id,
                armed: true,
            };
            let task_cancel = ctx_owned.transport.lifecycle().token().child_token();
            let hex = vault_address.to_hex();
            let fetched: Result<Option<WireVaultDetails>, MarketError> = client_ref
                .post_info(
                    &ctx_owned,
                    &InfoVaultDetailsReq {
                        kind: "vaultDetails",
                        vault_address: hex.as_str(),
                    },
                    WEIGHT_HEAVY,
                    &task_cancel,
                )
                .await;
            let outcome = fetched.and_then(|opt| match opt {
                Some(raw) => convert_vault_details(&raw).map(|v| Some(Arc::new(v))),
                None => Ok(None),
            });

            {
                let mut st = cache_ref.state.lock();
                if st
                    .inflight
                    .get(&vault_address)
                    .is_some_and(|f| f.flight_id == flight_id)
                {
                    st.inflight.remove(&vault_address);
                }
                if let Ok(ref value) = outcome
                    && st.epoch == epoch
                {
                    let now = Instant::now();
                    if !st.entries.contains_key(&vault_address)
                        && st.entries.len() >= cache_ref.max_entries
                    {
                        st.entries
                            .retain(|_, entry| cache_ref.is_entry_fresh(entry, now));
                        if st.entries.len() >= cache_ref.max_entries
                            && let Some(oldest_key) = st
                                .entries
                                .iter()
                                .min_by_key(|(_, e)| e.fetched_at)
                                .map(|(&k, _)| k)
                        {
                            st.entries.remove(&oldest_key);
                        }
                    }
                    st.entries.insert(
                        vault_address,
                        CachedVaultEntry {
                            fetched_at: now,
                            value: value.clone(),
                        },
                    );
                }
            }
            cleanup.armed = false;
            let _ = tx.send(Some(outcome));
        });

        rx
    }
}

type RoleWatchRx = watch::Receiver<Option<Result<HyperliquidUserRole, MarketError>>>;

struct CachedRoleEntry {
    fetched_at: Instant,
    role: HyperliquidUserRole,
}

struct InFlightRole {
    epoch: u64,
    flight_id: u64,
    rx: RoleWatchRx,
}

struct UserRoleCacheState {
    epoch: u64,
    next_flight_id: u64,
    entries: AHashMap<EvmAddress, CachedRoleEntry>,
    inflight: AHashMap<EvmAddress, InFlightRole>,
}

pub(crate) struct UserRoleCache {
    ttl: Duration,
    missing_ttl: Duration,
    max_entries: usize,
    state: Mutex<UserRoleCacheState>,
}

struct RoleInflightGuard {
    cache: Arc<UserRoleCache>,
    address: EvmAddress,
    flight_id: u64,
    armed: bool,
}

impl Drop for RoleInflightGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self.cache.state.lock();
            if guard
                .inflight
                .get(&self.address)
                .is_some_and(|f| f.flight_id == self.flight_id)
            {
                guard.inflight.remove(&self.address);
            }
        }
    }
}

impl UserRoleCache {
    pub(crate) fn new(initial_epoch: u64) -> Self {
        Self::with_config(
            initial_epoch,
            USER_ROLE_TTL,
            USER_ROLE_MISSING_TTL,
            USER_ROLE_MAX_ENTRIES,
        )
    }

    pub(crate) fn with_config(
        initial_epoch: u64,
        ttl: Duration,
        missing_ttl: Duration,
        max_entries: usize,
    ) -> Self {
        Self {
            ttl,
            missing_ttl,
            max_entries: max_entries.max(1),
            state: Mutex::new(UserRoleCacheState {
                epoch: initial_epoch,
                next_flight_id: 0,
                entries: AHashMap::new(),
                inflight: AHashMap::new(),
            }),
        }
    }

    pub(crate) fn clear(&self, next_epoch: u64) {
        let mut guard = self.state.lock();
        guard.epoch = next_epoch;
        guard.entries.clear();
        guard.inflight.clear();
    }

    fn is_entry_fresh(&self, entry: &CachedRoleEntry, now: Instant) -> bool {
        let limit = match entry.role {
            HyperliquidUserRole::Missing | HyperliquidUserRole::Unknown => self.missing_ttl,
            HyperliquidUserRole::User
            | HyperliquidUserRole::Vault
            | HyperliquidUserRole::SubAccount { .. }
            | HyperliquidUserRole::Agent { .. } => self.ttl,
        };
        now.saturating_duration_since(entry.fetched_at) < limit
    }

    pub(crate) async fn get_or_fetch(
        self: &Arc<Self>,
        client: &Arc<HyperliquidClient>,
        ctx: &VenueContext,
        address: EvmAddress,
        cancel: &CancellationToken,
    ) -> Result<HyperliquidUserRole, MarketError> {
        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let rx = {
            let mut guard = self.state.lock();
            let now = Instant::now();
            if let Some(entry) = guard.entries.get(&address)
                && self.is_entry_fresh(entry, now)
            {
                return Ok(entry.role);
            }
            if let Some(flight) = guard.inflight.get(&address)
                && flight.epoch == guard.epoch
            {
                flight.rx.clone()
            } else {
                self.spawn_fetch_locked(&mut guard, client, ctx, address)
            }
        };
        wait_watch_result(rx, cancel).await
    }

    fn spawn_fetch_locked(
        self: &Arc<Self>,
        guard: &mut UserRoleCacheState,
        client: &Arc<HyperliquidClient>,
        ctx: &VenueContext,
        address: EvmAddress,
    ) -> RoleWatchRx {
        let epoch = guard.epoch;
        let flight_id = guard.next_flight_id.wrapping_add(1).max(1);
        guard.next_flight_id = flight_id;
        let (tx, rx) = watch::channel(None);
        guard.inflight.insert(
            address,
            InFlightRole {
                epoch,
                flight_id,
                rx: rx.clone(),
            },
        );

        let cache_ref = Arc::clone(self);
        let client_ref = Arc::clone(client);
        let ctx_owned = ctx.clone();
        ctx.runtime.spawn(async move {
            let mut cleanup = RoleInflightGuard {
                cache: Arc::clone(&cache_ref),
                address,
                flight_id,
                armed: true,
            };
            let task_cancel = ctx_owned.transport.lifecycle().token().child_token();
            let hex = address.to_hex();
            let fetched: Result<WireUserRole, MarketError> = client_ref
                .post_info(
                    &ctx_owned,
                    &InfoUserReq {
                        kind: "userRole",
                        user: hex.as_str(),
                        dex: None,
                    },
                    WEIGHT_USER_ROLE,
                    &task_cancel,
                )
                .await;
            let outcome = fetched.and_then(|raw| convert_user_role(&raw));

            {
                let mut st = cache_ref.state.lock();
                if st
                    .inflight
                    .get(&address)
                    .is_some_and(|f| f.flight_id == flight_id)
                {
                    st.inflight.remove(&address);
                }
                if let Ok(role) = outcome
                    && st.epoch == epoch
                {
                    let now = Instant::now();
                    if !st.entries.contains_key(&address)
                        && st.entries.len() >= cache_ref.max_entries
                    {
                        st.entries
                            .retain(|_, entry| cache_ref.is_entry_fresh(entry, now));
                        if st.entries.len() >= cache_ref.max_entries
                            && let Some(oldest_key) = st
                                .entries
                                .iter()
                                .min_by_key(|(_, e)| e.fetched_at)
                                .map(|(&k, _)| k)
                        {
                            st.entries.remove(&oldest_key);
                        }
                    }
                    st.entries.insert(
                        address,
                        CachedRoleEntry {
                            fetched_at: now,
                            role,
                        },
                    );
                }
            }
            cleanup.armed = false;
            let _ = tx.send(Some(outcome));
        });

        rx
    }
}

async fn wait_watch_result<T: Clone>(
    mut rx: watch::Receiver<Option<Result<T, MarketError>>>,
    cancel: &CancellationToken,
) -> Result<T, MarketError> {
    loop {
        if let Some(res) = rx.borrow().as_ref() {
            return res.clone();
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            changed = rx.changed() => {
                if changed.is_err() {
                    return Err(MarketError::ServiceClosed);
                }
            }
        }
    }
}

pub(crate) struct CachedFastEntry {
    pub listing: Option<ListingKey>,
    pub catalog_ptr: usize,
    pub mark_price: Option<Decimal>,
    pub mid_price: Option<Decimal>,
}

struct ActiveFastCtxRun {
    run_id: u64,
    cancel: CancellationToken,
}

struct FastCtxSubscriber {
    id: u64,
    routes: Vec<VenueRoute>,
    producer: StreamProducer<HyperliquidWalletUpdate>,
    dirty_all: bool,
}

struct FastCtxHubState {
    epoch: u64,
    next_run_id: u64,
    next_sub_id: u64,
    active_run: Option<ActiveFastCtxRun>,
    last_status: Option<StreamState>,
    cache: AHashMap<SmolStr, CachedFastEntry>,
    subscribers: Vec<FastCtxSubscriber>,
    last_emit_cap: usize,
}

pub(crate) struct FastCtxHub {
    connect_lock: tokio::sync::Mutex<()>,
    state: Mutex<FastCtxHubState>,
    #[cfg(test)]
    decode_passes: AtomicUsize,
}

impl FastCtxHub {
    pub(crate) fn new(initial_epoch: u64) -> Self {
        Self {
            connect_lock: tokio::sync::Mutex::new(()),
            state: Mutex::new(FastCtxHubState {
                epoch: initial_epoch,
                next_run_id: 0,
                next_sub_id: 0,
                active_run: None,
                last_status: None,
                cache: AHashMap::new(),
                subscribers: Vec::new(),
                last_emit_cap: 64,
            }),
            #[cfg(test)]
            decode_passes: AtomicUsize::new(0),
        }
    }

    #[cfg(test)]
    pub(crate) fn decode_passes(&self) -> usize {
        self.decode_passes.load(Ordering::Acquire)
    }

    pub(crate) fn clear(&self, next_epoch: u64) {
        let mut guard = self.state.lock();
        guard.epoch = next_epoch;
        if let Some(run) = guard.active_run.take() {
            run.cancel.cancel();
        }
        guard.cache.clear();
        guard.last_status = None;
        for sub in guard.subscribers.drain(..) {
            sub.producer.close(StreamCloseReason::Disconnected);
        }
    }

    pub(crate) async fn subscribe(
        self: &Arc<Self>,
        client: &Arc<HyperliquidClient>,
        catalog: &Arc<ArcSwap<CatalogIndex>>,
        ctx: &VenueContext,
        routes: Vec<VenueRoute>,
    ) -> Result<DataStream<HyperliquidWalletUpdate>, MarketError> {
        let _connect_guard = self.connect_lock.lock().await;
        let need_upstream = self.state.lock().active_run.is_none();
        let opened = if need_upstream {
            let sub = WsSimpleSub {
                kind: "fastAssetCtxs",
            };
            let sub_json = serde_json::to_string(&WsSubMessage {
                method: "subscribe",
                subscription: &sub,
            })
            .map_err(|_| MarketError::InvalidRequest {
                reason: SmolStr::new_static("failed to serialize fastAssetCtxs subscribe message"),
            })?;
            let unsub_json = serde_json::to_string(&WsSubMessage {
                method: "unsubscribe",
                subscription: &sub,
            })
            .map_err(|_| MarketError::InvalidRequest {
                reason: SmolStr::new_static(
                    "failed to serialize fastAssetCtxs unsubscribe message",
                ),
            })?;
            let filter: WsMessageFilter = Arc::new(|msg: &WsMessage| match msg {
                WsMessage::Text(text) => matches_ws_channel(text.as_str(), &["fastAssetCtxs"]),
                _ => false,
            });
            Some(
                client
                    .open_subscription(ctx, sub_json, unsub_json, filter)
                    .await?,
            )
        } else {
            None
        };

        let (producer, out_stream) = data_stream_channel(FAST_CTX_STREAM_CAPACITY);
        let out_cancel = producer.cancel_token();
        let catalog_guard = catalog.load();
        let catalog_ptr = Arc::as_ptr(&catalog_guard) as usize;

        let (sub_id, spawn_upstream) = {
            let mut guard = self.state.lock();
            let mut to_spawn = None;
            if let Some(ws_sub) = opened {
                let run_id = guard.next_run_id.wrapping_add(1).max(1);
                guard.next_run_id = run_id;
                let run_cancel = CancellationToken::new();
                guard.active_run = Some(ActiveFastCtxRun {
                    run_id,
                    cancel: run_cancel.clone(),
                });
                to_spawn = Some((run_id, run_cancel, ws_sub));
            }
            if let Some(status) = guard.last_status
                && !matches!(status, StreamState::Closed(_))
            {
                producer.set_state(status);
            }
            let snapshot =
                build_filtered_snapshot(&mut guard.cache, &catalog_guard, catalog_ptr, &routes);
            let mut dirty_all = false;
            if !snapshot.is_empty()
                && matches!(
                    producer.try_push(HyperliquidWalletUpdate::FastAssetContexts {
                        contexts: Arc::from(snapshot),
                    }),
                    PushOutcome::BackpressureGap
                )
            {
                dirty_all = true;
            }
            let sub_id = guard.next_sub_id.wrapping_add(1).max(1);
            guard.next_sub_id = sub_id;
            guard.subscribers.push(FastCtxSubscriber {
                id: sub_id,
                routes,
                producer,
                dirty_all,
            });
            (sub_id, to_spawn)
        };

        if let Some((run_id, run_cancel, ws_sub)) = spawn_upstream {
            let hub_ref = Arc::clone(self);
            let cat_ref = Arc::clone(catalog);
            ctx.runtime.spawn(async move {
                run_fast_ctx_upstream(hub_ref, cat_ref, run_id, run_cancel, ws_sub).await;
            });
        }

        let hub_drop = Arc::clone(self);
        ctx.runtime.spawn(async move {
            out_cancel.cancelled().await;
            hub_drop.remove_subscriber(sub_id);
        });

        Ok(out_stream)
    }

    fn remove_subscriber(&self, sub_id: u64) {
        let mut guard = self.state.lock();
        guard
            .subscribers
            .retain(|s| s.id != sub_id && !s.producer.is_closed());
        if guard.subscribers.is_empty() {
            if let Some(run) = guard.active_run.take() {
                run.cancel.cancel();
            }
            guard.cache.clear();
            guard.last_status = None;
        }
    }

    fn on_upstream_gap(&self, run_id: u64) {
        let mut guard = self.state.lock();
        if guard
            .active_run
            .as_ref()
            .is_none_or(|run| run.run_id != run_id)
        {
            return;
        }
        guard.cache.clear();
        guard.subscribers.retain(|s| !s.producer.is_closed());
        for sub in &mut guard.subscribers {
            sub.dirty_all = false;
            sub.producer.mark_gap();
        }
    }

    fn on_upstream_status(&self, run_id: u64, status: StreamState) {
        let mut guard = self.state.lock();
        if guard
            .active_run
            .as_ref()
            .is_none_or(|run| run.run_id != run_id)
        {
            return;
        }
        guard.last_status = Some(status);
        guard.subscribers.retain(|s| !s.producer.is_closed());
        for sub in &guard.subscribers {
            sub.producer.set_state(status);
        }
    }

    fn on_upstream_closed(&self, run_id: u64, reason: StreamCloseReason) {
        let mut guard = self.state.lock();
        if guard
            .active_run
            .as_ref()
            .is_none_or(|run| run.run_id != run_id)
        {
            return;
        }
        guard.active_run = None;
        guard.cache.clear();
        guard.last_status = None;
        for sub in guard.subscribers.drain(..) {
            sub.producer.close(reason);
        }
    }

    fn on_ws_text(
        &self,
        run_id: u64,
        text: &str,
        catalog: &Arc<ArcSwap<CatalogIndex>>,
        decoder: &mut FastAssetCtxDecoder,
    ) {
        let encoded = match decode_ws_channel_borrowed_str_checked(text, &["fastAssetCtxs"]) {
            WsDecodeResult::WrongChannel => return,
            WsDecodeResult::Malformed => {
                self.on_upstream_gap(run_id);
                return;
            }
            WsDecodeResult::Decoded(data) => data,
        };

        let catalog_guard = catalog.load();
        let catalog_ptr = Arc::as_ptr(&catalog_guard) as usize;
        let catalog_loaded = !catalog_guard.is_empty();

        let mut guard = self.state.lock();
        if guard
            .active_run
            .as_ref()
            .is_none_or(|run| run.run_id != run_id)
        {
            return;
        }
        guard.subscribers.retain(|s| !s.producer.is_closed());
        if guard.subscribers.is_empty() {
            if let Some(run) = guard.active_run.take() {
                run.cancel.cancel();
            }
            guard.cache.clear();
            guard.last_status = None;
            return;
        }

        #[cfg(test)]
        self.decode_passes.fetch_add(1, Ordering::AcqRel);

        let reserve_hint = guard.last_emit_cap.clamp(64, 1024);
        let mut changed: Vec<HyperliquidAssetContext> = Vec::new();
        let decode_res = {
            let cache = &mut guard.cache;
            decoder.decode_each(
                encoded.as_ref(),
                HYPERLIQUID_MAX_FAST_CTX_BYTES,
                |coin, patch| {
                    let entry = if let Some(existing) = cache.get_mut(coin) {
                        if existing.catalog_ptr != catalog_ptr {
                            existing.listing = catalog_guard.resolve_any_listing_for_coin(coin);
                            existing.catalog_ptr = catalog_ptr;
                        }
                        existing
                    } else {
                        let listing = catalog_guard.resolve_any_listing_for_coin(coin);
                        if listing.is_none() && catalog_loaded {
                            return;
                        }
                        if cache.len() >= HYPERLIQUID_MAX_FAST_CTX_COINS {
                            return;
                        }
                        cache.entry(SmolStr::new(coin)).or_insert(CachedFastEntry {
                            listing,
                            catalog_ptr,
                            mark_price: None,
                            mid_price: None,
                        })
                    };
                    let prev_mark = entry.mark_price;
                    let prev_mid = entry.mid_price;
                    apply_patch_field(&mut entry.mark_price, patch.mark_px);
                    apply_patch_field(&mut entry.mid_price, patch.mid_px);
                    if (entry.mark_price != prev_mark || entry.mid_price != prev_mid)
                        && let Some(listing) = entry.listing.as_ref()
                    {
                        if changed.capacity() == 0 {
                            changed.reserve(reserve_hint);
                        }
                        changed.push(HyperliquidAssetContext {
                            listing: listing.clone(),
                            mark_price: entry.mark_price,
                            mid_price: entry.mid_price,
                        });
                    }
                },
            )
        };

        if decode_res.is_err() {
            guard.cache.clear();
            for sub in &mut guard.subscribers {
                sub.dirty_all = false;
                sub.producer.mark_gap();
            }
            return;
        }

        let any_dirty = guard.subscribers.iter().any(|s| s.dirty_all);
        if changed.is_empty() && !any_dirty {
            return;
        }

        let shared_delta: Option<Arc<[HyperliquidAssetContext]>> = if changed.is_empty() {
            None
        } else {
            guard.last_emit_cap = changed.len();
            changed.sort_unstable_by(|a, b| a.listing.cmp(&b.listing));
            Some(Arc::from(changed))
        };

        let FastCtxHubState {
            cache, subscribers, ..
        } = &mut *guard;

        for sub in subscribers {
            if sub.dirty_all {
                let snapshot =
                    build_filtered_snapshot(cache, &catalog_guard, catalog_ptr, &sub.routes);
                if !snapshot.is_empty() {
                    match sub
                        .producer
                        .try_push(HyperliquidWalletUpdate::FastAssetContexts {
                            contexts: Arc::from(snapshot),
                        }) {
                        PushOutcome::Delivered => {
                            sub.dirty_all = false;
                        }
                        PushOutcome::BackpressureGap => {
                            sub.dirty_all = true;
                        }
                        PushOutcome::Closed => {}
                    }
                }
            } else if let Some(delta) = shared_delta.as_ref() {
                let all_match = delta
                    .iter()
                    .all(|ctx_item| sub.routes.contains(&ctx_item.listing.route));
                let payload = if all_match {
                    Some(Arc::clone(delta))
                } else {
                    let filtered: Vec<HyperliquidAssetContext> = delta
                        .iter()
                        .filter(|ctx_item| sub.routes.contains(&ctx_item.listing.route))
                        .cloned()
                        .collect();
                    (!filtered.is_empty()).then(|| Arc::from(filtered))
                };
                if let Some(contexts) = payload
                    && matches!(
                        sub.producer
                            .try_push(HyperliquidWalletUpdate::FastAssetContexts { contexts }),
                        PushOutcome::BackpressureGap
                    )
                {
                    sub.dirty_all = true;
                }
            }
        }
    }
}

fn build_filtered_snapshot(
    cache: &mut AHashMap<SmolStr, CachedFastEntry>,
    catalog: &CatalogIndex,
    catalog_ptr: usize,
    routes: &[VenueRoute],
) -> Vec<HyperliquidAssetContext> {
    if cache.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cache.len());
    for (coin, entry) in cache.iter_mut() {
        if entry.catalog_ptr != catalog_ptr {
            entry.listing = catalog.resolve_any_listing_for_coin(coin.as_str());
            entry.catalog_ptr = catalog_ptr;
        }
        if let Some(listing) = entry.listing.as_ref()
            && routes.contains(&listing.route)
        {
            out.push(HyperliquidAssetContext {
                listing: listing.clone(),
                mark_price: entry.mark_price,
                mid_price: entry.mid_price,
            });
        }
    }
    out.sort_unstable_by(|a, b| a.listing.cmp(&b.listing));
    out
}

async fn run_fast_ctx_upstream(
    hub: Arc<FastCtxHub>,
    catalog: Arc<ArcSwap<CatalogIndex>>,
    run_id: u64,
    run_cancel: CancellationToken,
    ws_sub: market_runtime::ws_pool::WsSubscription,
) {
    let (mut raw_stream, _guard) = ws_sub.into_parts();
    let mut decoder = FastAssetCtxDecoder::default();
    loop {
        tokio::select! {
            biased;
            _ = run_cancel.cancelled() => {
                return;
            }
            incoming = raw_stream.recv() => match incoming {
                Some(StreamEvent::Item(WsMessage::Text(text))) => {
                    hub.on_ws_text(run_id, text.as_str(), &catalog, &mut decoder);
                }
                Some(StreamEvent::Item(_)) => {}
                Some(StreamEvent::GapDetected) => {
                    hub.on_upstream_gap(run_id);
                }
                Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                    hub.on_upstream_closed(run_id, reason);
                    return;
                }
                Some(StreamEvent::Status(status)) => {
                    hub.on_upstream_status(run_id, status);
                }
                None => {
                    hub.on_upstream_closed(run_id, StreamCloseReason::Disconnected);
                    return;
                }
            }
        }
    }
}
