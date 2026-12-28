use std::{
    cmp::Reverse,
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use ahash::{AHashMap, AHashSet};
use data_core::{
    address::EvmAddress,
    stream::{DataStream, StreamEvent, StreamState},
    time::UnixMillis,
};
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidFundingEvent,
        HyperliquidLedgerEvent, HyperliquidTwapHistoryEntry, HyperliquidUserAbstraction,
        HyperliquidUserFill, HyperliquidVaultDetails, HyperliquidWalletUpdate,
    },
    market::PerpMarketSnapshot,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    venue::{HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};
use parking_lot::{Mutex, RwLock};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::Semaphore, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;

use crate::{
    address_book::{HyperliquidAddressBookStore, MAX_REALTIME_WS_SLOTS, WalletStreamMode},
    clock::{SystemWalletClock, WalletClock},
    config::{DomainTab, HistoryWindow},
    model::{
        ACTIVITY_RING_CAP, ActivityCategory, ActivityEvent, EffectiveStreamKind, EndpointKind,
        HistoryCoverage, RowKey, StreamHealth, WalletAccountState, WalletStreamStatus, dec_to_f64,
        extract_base_symbol,
    },
};

#[derive(Clone, Debug)]
pub struct CoordinatorConfig {
    pub max_ws_slots: usize,
    pub background_rest_poll_interval: Duration,
    pub min_stagger_gap: Duration,
    pub focused_rest_poll_interval: Duration,
    pub tier2_refresh_interval: Duration,
    pub perp_snapshots_interval: Duration,
    pub vault_details_ttl: Duration,
    pub swap_unsubscribe_grace: Duration,
    pub idle_zero_pane_grace: Duration,
    pub max_concurrent_rest_fetches: usize,
    pub enable_background_timers: bool,
}

impl Default for CoordinatorConfig {
    fn default() -> Self {
        Self {
            max_ws_slots: MAX_REALTIME_WS_SLOTS,
            background_rest_poll_interval: Duration::from_secs(30),
            min_stagger_gap: Duration::from_millis(500),
            focused_rest_poll_interval: Duration::from_secs(5),
            tier2_refresh_interval: Duration::from_secs(300),
            perp_snapshots_interval: Duration::from_secs(60),
            vault_details_ttl: Duration::from_secs(600),
            swap_unsubscribe_grace: Duration::from_millis(50),
            idle_zero_pane_grace: Duration::from_secs(10),
            max_concurrent_rest_fetches: 4,
            enable_background_timers: true,
        }
    }
}

impl CoordinatorConfig {
    pub fn deterministic_test() -> Self {
        Self {
            swap_unsubscribe_grace: Duration::ZERO,
            idle_zero_pane_grace: Duration::ZERO,
            enable_background_timers: false,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PaneInterestId(pub u64);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PaneInterest {
    pub visible: bool,
    pub focused_wallet: Option<EvmAddress>,
    pub active_tab: DomainTab,
    pub history_window: HistoryWindow,
    pub focus_seq: u64,
}

pub struct PaneLease {
    id: PaneInterestId,
    coordinator: Arc<HyperliquidWalletCoordinator>,
}

impl PaneLease {
    pub const fn id(&self) -> PaneInterestId {
        self.id
    }

    pub fn update(&self, interest: PaneInterest) {
        self.coordinator.update_pane_interest(self.id, interest);
    }
}

impl Drop for PaneLease {
    fn drop(&mut self) {
        self.coordinator.unregister_pane(self.id);
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WsSlotAllocationSnapshot {
    pub permanent_ws: Vec<EvmAddress>,
    pub temp_focus_ws: Vec<EvmAddress>,
    pub rest_focused: Vec<EvmAddress>,
    pub rest_background: Vec<EvmAddress>,
    pub active_ws_count: usize,
    pub max_ws_slots: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CoordinatorGenerations {
    pub slots_gen: u64,
    pub prices_gen: u64,
    pub wallets_gen: u64,
    pub feed_gen: u64,
}

#[derive(Clone, Default)]
pub struct CoordinatorSources {
    pub wallet_source: Option<Arc<dyn HyperliquidWalletSource>>,
    pub market_source: Option<Arc<dyn MarketDataSource>>,
    pub catalog: Option<Arc<dyn CatalogReader>>,
    pub venue_directory: Option<Arc<dyn VenueDirectory>>,
}

struct UserWsHandle {
    token: CancellationToken,
    handles: Vec<JoinHandle<()>>,
}

struct ActiveTasks {
    user_bundles: AHashMap<EvmAddress, UserWsHandle>,
    fast_ctx_task: Option<(CancellationToken, JoinHandle<()>)>,
    reconcile_seq: u64,
    background_handles: Vec<JoinHandle<()>>,
}

impl Default for ActiveTasks {
    fn default() -> Self {
        Self {
            user_bundles: AHashMap::new(),
            fast_ctx_task: None,
            reconcile_seq: 0,
            background_handles: Vec::new(),
        }
    }
}

pub struct CoordinatorState {
    pub venue_loaded: bool,
    pub panes: AHashMap<PaneInterestId, PaneInterest>,
    pub allocation: WsSlotAllocationSnapshot,
    pub ws_stream_health: AHashMap<EvmAddress, StreamHealth>,
    pub wallets: AHashMap<EvmAddress, WalletAccountState>,
    pub wallet_core_revs: AHashMap<EvmAddress, u64>,
    pub wallet_hist_revs: AHashMap<EvmAddress, u64>,
    pub latest_fast_ctxs: Arc<[HyperliquidAssetContext]>,
    pub perp_snapshots: Vec<PerpMarketSnapshot>,
    pub activity_ring: VecDeque<ActivityEvent>,
    pub activity_seq: u64,
    pub vault_details_cache: AHashMap<EvmAddress, (i64, Option<Arc<HyperliquidVaultDetails>>)>,
    pub rest_rr_cursor: usize,
    pub gap_resync_count: u64,
}

impl CoordinatorState {
    fn new(venue_loaded: bool, max_ws_slots: usize) -> Self {
        Self {
            venue_loaded,
            panes: AHashMap::new(),
            allocation: WsSlotAllocationSnapshot {
                max_ws_slots,
                ..WsSlotAllocationSnapshot::default()
            },
            ws_stream_health: AHashMap::new(),
            wallets: AHashMap::new(),
            wallet_core_revs: AHashMap::new(),
            wallet_hist_revs: AHashMap::new(),
            latest_fast_ctxs: Arc::from([]),
            perp_snapshots: Vec::new(),
            activity_ring: VecDeque::with_capacity(ACTIVITY_RING_CAP),
            activity_seq: 0,
            vault_details_cache: AHashMap::new(),
            rest_rr_cursor: 0,
            gap_resync_count: 0,
        }
    }

    fn push_activity(&mut self, mut ev: ActivityEvent) {
        self.activity_seq = self.activity_seq.saturating_add(1);
        ev.seq = self.activity_seq;
        if ev.key == RowKey(0) {
            ev.key = RowKey::activity(ev.seq);
        }
        if self.activity_ring.len() >= ACTIVITY_RING_CAP {
            self.activity_ring.pop_back();
        }
        self.activity_ring.push_front(ev);
    }

    fn bump_wallet_both_revs(&mut self, addr: EvmAddress) {
        let crev = self.wallet_core_revs.entry(addr).or_insert(0);
        *crev = crev.wrapping_add(1).max(1);
        let hrev = self.wallet_hist_revs.entry(addr).or_insert(0);
        *hrev = hrev.wrapping_add(1).max(1);
    }

    fn bump_wallet_hist_rev(&mut self, addr: EvmAddress) {
        let hrev = self.wallet_hist_revs.entry(addr).or_insert(0);
        *hrev = hrev.wrapping_add(1).max(1);
    }
}

struct RegisteredWaker {
    id: u64,
    dispatcher: Dispatcher,
}

pub struct CoordinatorWakerGuard {
    id: u64,
    wakers: Arc<Mutex<Vec<RegisteredWaker>>>,
}

impl Drop for CoordinatorWakerGuard {
    fn drop(&mut self) {
        self.wakers.lock().retain(|w| w.id != self.id);
    }
}

pub struct HyperliquidWalletCoordinator {
    config: CoordinatorConfig,
    runtime: Handle,
    clock: Arc<dyn WalletClock>,
    address_book: Arc<HyperliquidAddressBookStore>,
    sources: CoordinatorSources,
    state: RwLock<CoordinatorState>,
    tasks: Mutex<ActiveTasks>,
    rest_semaphore: Arc<Semaphore>,
    root_token: CancellationToken,
    shutdown_flag: AtomicBool,
    next_pane_id: AtomicU64,
    next_waker_id: AtomicU64,
    wakers: Arc<Mutex<Vec<RegisteredWaker>>>,
    slots_gen: AtomicU64,
    prices_gen: AtomicU64,
    wallets_gen: AtomicU64,
    feed_gen: AtomicU64,
}

impl HyperliquidWalletCoordinator {
    pub fn new(
        config: CoordinatorConfig,
        runtime: Handle,
        address_book: Arc<HyperliquidAddressBookStore>,
        sources: CoordinatorSources,
        clock: Option<Arc<dyn WalletClock>>,
    ) -> Arc<Self> {
        let initial_loaded = sources
            .venue_directory
            .as_ref()
            .is_some_and(|dir| dir.is_loaded(VenueId::Hyperliquid));
        let max_ws_slots = config.max_ws_slots.min(MAX_REALTIME_WS_SLOTS);
        let max_rest = config.max_concurrent_rest_fetches.max(1);
        let coord = Arc::new(Self {
            config: CoordinatorConfig {
                max_ws_slots,
                ..config
            },
            runtime,
            clock: clock.unwrap_or_else(|| Arc::new(SystemWalletClock)),
            address_book: Arc::clone(&address_book),
            sources,
            state: RwLock::new(CoordinatorState::new(initial_loaded, max_ws_slots)),
            tasks: Mutex::new(ActiveTasks::default()),
            rest_semaphore: Arc::new(Semaphore::new(max_rest)),
            root_token: CancellationToken::new(),
            shutdown_flag: AtomicBool::new(false),
            next_pane_id: AtomicU64::new(1),
            next_waker_id: AtomicU64::new(1),
            wakers: Arc::new(Mutex::new(Vec::new())),
            slots_gen: AtomicU64::new(1),
            prices_gen: AtomicU64::new(1),
            wallets_gen: AtomicU64::new(1),
            feed_gen: AtomicU64::new(1),
        });
        coord.spawn_watchers();
        coord
    }

    pub fn address_book(&self) -> &Arc<HyperliquidAddressBookStore> {
        &self.address_book
    }

    pub fn config(&self) -> &CoordinatorConfig {
        &self.config
    }

    pub fn generations(&self) -> CoordinatorGenerations {
        CoordinatorGenerations {
            slots_gen: self.slots_gen.load(Ordering::Acquire),
            prices_gen: self.prices_gen.load(Ordering::Acquire),
            wallets_gen: self.wallets_gen.load(Ordering::Acquire),
            feed_gen: self.feed_gen.load(Ordering::Acquire),
        }
    }

    pub fn register_waker(&self, dispatcher: Dispatcher) -> CoordinatorWakerGuard {
        let id = self.next_waker_id.fetch_add(1, Ordering::Relaxed);
        self.wakers.lock().push(RegisteredWaker { id, dispatcher });
        CoordinatorWakerGuard {
            id,
            wakers: Arc::clone(&self.wakers),
        }
    }

    pub fn register_pane(self: &Arc<Self>, initial: PaneInterest) -> PaneLease {
        let id = PaneInterestId(self.next_pane_id.fetch_add(1, Ordering::Relaxed));
        self.state.write().panes.insert(id, initial);
        self.reconcile_slots();
        PaneLease {
            id,
            coordinator: Arc::clone(self),
        }
    }

    pub fn update_pane_interest(self: &Arc<Self>, id: PaneInterestId, interest: PaneInterest) {
        let changed = {
            let mut st = self.state.write();
            match st.panes.get_mut(&id) {
                Some(slot) if *slot != interest => {
                    *slot = interest;
                    true
                }
                Some(_) => false,
                None => {
                    st.panes.insert(id, interest);
                    true
                }
            }
        };
        if changed {
            self.reconcile_slots();
            if let Some(addr) = interest.focused_wallet
                && self.is_venue_loaded()
            {
                let coord = Arc::clone(self);
                let win = interest.history_window;
                self.runtime.spawn(async move {
                    coord.ensure_history_window(addr, win).await;
                });
            }
        }
    }

    fn unregister_pane(self: &Arc<Self>, id: PaneInterestId) {
        let removed = self.state.write().panes.remove(&id).is_some();
        if removed {
            self.reconcile_slots();
        }
    }

    pub fn is_venue_loaded(&self) -> bool {
        self.state.read().venue_loaded
    }

    pub fn set_venue_loaded(self: &Arc<Self>, loaded: bool) {
        let changed = {
            let mut st = self.state.write();
            if st.venue_loaded == loaded {
                false
            } else {
                st.venue_loaded = loaded;
                true
            }
        };
        if changed {
            self.reconcile_slots();
        }
    }

    pub fn slot_snapshot(&self) -> WsSlotAllocationSnapshot {
        self.state.read().allocation.clone()
    }

    pub fn read_state<R>(&self, f: impl FnOnce(&CoordinatorState) -> R) -> R {
        let guard = self.state.read();
        f(&guard)
    }

    pub fn effective_stream_status(&self, address: EvmAddress) -> WalletStreamStatus {
        let guard = self.state.read();
        let alloc = &guard.allocation;
        let effective = if alloc.permanent_ws.contains(&address) {
            EffectiveStreamKind::PermanentWs
        } else if alloc.temp_focus_ws.contains(&address) {
            EffectiveStreamKind::TemporaryFocusWs
        } else if alloc.rest_focused.contains(&address) {
            EffectiveStreamKind::RestFocused
        } else {
            EffectiveStreamKind::RestBackground
        };

        let wallet = guard.wallets.get(&address);
        let faults = wallet.map(|w| &w.faults);
        let last_updated_ms =
            wallet.and_then(|w| w.last_sync_ms.or_else(|| w.faults.last_updated_ms()));

        let (health, error_cause) = if let Some(f) = faults {
            if f.has_core_failures() {
                let cause = f.failed_endpoints().into_iter().next().map(|(_, e)| e);
                (StreamHealth::Failed, cause)
            } else if f.has_failures() {
                let cause = f.failed_endpoints().into_iter().next().map(|(_, e)| e);
                (StreamHealth::Degraded, cause)
            } else if effective.is_ws() {
                let ws_h = guard
                    .ws_stream_health
                    .get(&address)
                    .copied()
                    .unwrap_or(StreamHealth::Connected);
                (ws_h, None)
            } else {
                (StreamHealth::Connected, None)
            }
        } else if effective.is_ws() {
            let ws_h = guard
                .ws_stream_health
                .get(&address)
                .copied()
                .unwrap_or(StreamHealth::Connected);
            (ws_h, None)
        } else {
            (StreamHealth::Connected, None)
        };

        WalletStreamStatus {
            effective,
            health,
            slot_used: alloc.active_ws_count as u8,
            slot_max: alloc.max_ws_slots as u8,
            last_updated_ms,
            error_cause,
        }
    }

    pub fn reconcile_now(self: &Arc<Self>) -> WsSlotAllocationSnapshot {
        self.reconcile_slots();
        self.slot_snapshot()
    }

    pub fn reconcile_slots(self: &Arc<Self>) {
        if self.shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        let book_snap = self.address_book.snapshot();
        let doc = &book_snap.document;
        let max_ws = self.config.max_ws_slots.min(MAX_REALTIME_WS_SLOTS);

        let (desired_alloc, should_run_streams) = {
            let mut st = self.state.write();
            let active_addrs: AHashSet<EvmAddress> =
                doc.wallets.iter().map(|w| w.address).collect();
            st.wallets.retain(|addr, _| active_addrs.contains(addr));
            st.wallet_core_revs
                .retain(|addr, _| active_addrs.contains(addr));
            st.wallet_hist_revs
                .retain(|addr, _| active_addrs.contains(addr));
            for w in &doc.wallets {
                st.wallets
                    .entry(w.address)
                    .or_insert_with(|| WalletAccountState::new(w.address));
                st.wallet_core_revs.entry(w.address).or_insert(1);
                st.wallet_hist_revs.entry(w.address).or_insert(1);
            }

            let active_panes = !st.panes.is_empty();
            let run_streams = st.venue_loaded && active_panes;

            let mut permanent_ws = Vec::new();
            let mut temp_focus_ws = Vec::new();
            let mut rest_focused = Vec::new();
            let mut rest_background = Vec::new();

            if run_streams {
                for w in &doc.wallets {
                    if w.stream_mode == WalletStreamMode::RealtimeWs && permanent_ws.len() < max_ws
                    {
                        permanent_ws.push(w.address);
                    }
                }
                let perm_set: AHashSet<EvmAddress> = permanent_ws.iter().copied().collect();

                let mut focused_map: AHashMap<EvmAddress, u64> = AHashMap::new();
                for interest in st.panes.values() {
                    if !interest.visible {
                        continue;
                    }
                    if let Some(addr) = interest.focused_wallet
                        && active_addrs.contains(&addr)
                        && !perm_set.contains(&addr)
                    {
                        focused_map
                            .entry(addr)
                            .and_modify(|seq| {
                                if interest.focus_seq > *seq {
                                    *seq = interest.focus_seq;
                                }
                            })
                            .or_insert(interest.focus_seq);
                    }
                }
                let mut focused_candidates: Vec<(EvmAddress, u64)> =
                    focused_map.into_iter().collect();
                focused_candidates.sort_by_key(|&(addr, seq)| (Reverse(seq), addr));

                let free_slots = max_ws.saturating_sub(permanent_ws.len());
                let mut temp_set = AHashSet::new();
                let mut rest_focus_set = AHashSet::new();
                for (addr, _) in focused_candidates {
                    if temp_focus_ws.len() < free_slots {
                        temp_focus_ws.push(addr);
                        temp_set.insert(addr);
                    } else {
                        rest_focused.push(addr);
                        rest_focus_set.insert(addr);
                    }
                }
                for w in &doc.wallets {
                    if !perm_set.contains(&w.address)
                        && !temp_set.contains(&w.address)
                        && !rest_focus_set.contains(&w.address)
                    {
                        rest_background.push(w.address);
                    }
                }
            } else {
                for w in &doc.wallets {
                    rest_background.push(w.address);
                }
            }

            let active_ws_count = permanent_ws.len() + temp_focus_ws.len();
            let alloc = WsSlotAllocationSnapshot {
                permanent_ws,
                temp_focus_ws,
                rest_focused,
                rest_background,
                active_ws_count,
                max_ws_slots: max_ws,
            };
            st.allocation = alloc.clone();
            (alloc, run_streams)
        };

        let mut desired_ws = AHashSet::with_capacity(desired_alloc.active_ws_count);
        for &a in &desired_alloc.permanent_ws {
            desired_ws.insert(a);
        }
        for &a in &desired_alloc.temp_focus_ws {
            desired_ws.insert(a);
        }

        let (detached_any, to_attach, seq_now) = {
            let mut tasks = self.tasks.lock();
            tasks.reconcile_seq = tasks.reconcile_seq.saturating_add(1);
            let seq = tasks.reconcile_seq;

            let to_detach: Vec<EvmAddress> = tasks
                .user_bundles
                .keys()
                .copied()
                .filter(|addr| !desired_ws.contains(addr))
                .collect();
            let detached_any = !to_detach.is_empty();
            for addr in to_detach {
                if let Some(bundle) = tasks.user_bundles.remove(&addr) {
                    bundle.token.cancel();
                    for h in bundle.handles {
                        h.abort();
                    }
                }
            }

            let to_attach: Vec<EvmAddress> = desired_ws
                .iter()
                .copied()
                .filter(|addr| !tasks.user_bundles.contains_key(addr))
                .collect();

            if should_run_streams {
                if tasks.fast_ctx_task.is_none() && self.sources.wallet_source.is_some() {
                    let token = self.root_token.child_token();
                    let coord = Arc::clone(self);
                    let child = token.clone();
                    let handle = self.runtime.spawn(async move {
                        coord.run_fast_contexts_stream(child).await;
                    });
                    tasks.fast_ctx_task = Some((token, handle));
                }
            } else if let Some((tok, h)) = tasks.fast_ctx_task.take() {
                tok.cancel();
                h.abort();
            }

            (detached_any, to_attach, seq)
        };

        if !to_attach.is_empty() && self.sources.wallet_source.is_some() {
            let grace = self.config.swap_unsubscribe_grace;
            if detached_any && !grace.is_zero() {
                let coord = Arc::clone(self);
                let token = self.root_token.child_token();
                self.runtime.spawn(async move {
                    tokio::select! {
                        () = token.cancelled() => return,
                        () = tokio::time::sleep(grace) => {}
                    }
                    coord.attach_ws_users_if_seq_matches(seq_now, to_attach);
                });
            } else {
                self.attach_ws_users_if_seq_matches(seq_now, to_attach);
            }
        }

        self.slots_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }

    fn attach_ws_users_if_seq_matches(
        self: &Arc<Self>,
        expected_seq: u64,
        addresses: Vec<EvmAddress>,
    ) {
        if self.shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        let mut tasks = self.tasks.lock();
        if tasks.reconcile_seq != expected_seq {
            return;
        }
        for addr in addresses {
            if tasks.user_bundles.contains_key(&addr) {
                continue;
            }
            let token = self.root_token.child_token();
            let handles = self.spawn_user_ws_bundle(addr, token.clone());
            tasks
                .user_bundles
                .insert(addr, UserWsHandle { token, handles });
        }
    }

    pub async fn fetch_wallet_tier1(self: &Arc<Self>, address: EvmAddress) {
        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        if !self.is_venue_loaded() {
            return;
        }
        let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let core_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

        let perp_fut = async {
            let _permit = self.rest_semaphore.acquire().await.ok()?;
            Some(src.perpetual_state(core_perp, address).await)
        };
        let spot_fut = async {
            let _permit = self.rest_semaphore.acquire().await.ok()?;
            Some(src.spot_state(core_spot, address).await)
        };

        let (perp_res, spot_res) = futures::join!(perp_fut, spot_fut);
        let now_ms = self.clock.now_ms();

        {
            let mut st = self.state.write();
            let entry = st
                .wallets
                .entry(address)
                .or_insert_with(|| WalletAccountState::new(address));
            if let Some(res) = perp_res {
                match res {
                    Ok(perp) => {
                        entry.perp_state = Some(perp);
                        entry.faults.set_fresh(EndpointKind::Clearinghouse, now_ms);
                        entry.last_sync_ms = Some(now_ms);
                    }
                    Err(err) => {
                        entry.faults.set_failed(
                            EndpointKind::Clearinghouse,
                            err.to_string(),
                            now_ms,
                            err.is_retryable(),
                        );
                    }
                }
            }
            if let Some(res) = spot_res {
                match res {
                    Ok(spot) => {
                        entry.spot_state = Some(spot);
                        entry.faults.set_fresh(EndpointKind::SpotState, now_ms);
                        entry.last_sync_ms = Some(now_ms);
                    }
                    Err(err) => {
                        entry.faults.set_failed(
                            EndpointKind::SpotState,
                            err.to_string(),
                            now_ms,
                            err.is_retryable(),
                        );
                    }
                }
            }
            st.bump_wallet_both_revs(address);
        }
        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }

    pub async fn fetch_wallet_tier2(self: &Arc<Self>, address: EvmAddress) {
        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        if !self.is_venue_loaded() {
            return;
        }
        let routes = self.hl_routes();
        let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

        let (
            open_orders_res,
            vault_eq_res,
            abstraction_res,
            deleg_sum_res,
            delegs_res,
            deleg_rew_res,
            sub_acc_res,
            role_res,
            fees_res,
            portfolio_res,
            hist_orders_res,
            twap_slices_res,
        ) = futures::join!(
            self.run_bounded(src.open_orders(routes.clone(), address)),
            self.run_bounded(src.user_vault_equities(routes.clone(), address)),
            self.run_bounded(src.user_abstraction(core_perp.clone(), address)),
            self.run_bounded(src.delegator_summary(core_perp.clone(), address)),
            self.run_bounded(src.delegations(core_perp.clone(), address)),
            self.run_bounded(src.delegator_rewards(core_perp.clone(), address)),
            self.run_bounded(src.sub_accounts(routes.clone(), address)),
            self.run_bounded(src.user_role(core_perp.clone(), address)),
            self.run_bounded(src.user_fees(core_perp.clone(), address)),
            self.run_bounded(src.user_portfolio(routes.clone(), address)),
            self.run_bounded(src.historical_orders(routes.clone(), address)),
            self.run_bounded(src.user_twap_slice_fills(routes, address)),
        );

        let now_ms = self.clock.now_ms();
        let (vault_addrs, need_borrow_lend) = {
            let mut vault_addrs = Vec::new();
            let mut st = self.state.write();
            let entry = st
                .wallets
                .entry(address)
                .or_insert_with(|| WalletAccountState::new(address));

            record_endpoint(
                &mut entry.faults,
                EndpointKind::OpenOrders,
                &open_orders_res,
                now_ms,
            );
            if let Ok(orders) = open_orders_res {
                entry.open_orders = orders;
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::VaultEquities,
                &vault_eq_res,
                now_ms,
            );
            if let Ok(eqs) = vault_eq_res {
                vault_addrs = eqs.iter().map(|v| v.vault_address).collect();
                entry.vault_equities = eqs;
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::UserAbstraction,
                &abstraction_res,
                now_ms,
            );
            if let Ok(abs) = abstraction_res {
                entry.abstraction = abs;
            }
            let need_borrow_lend = matches!(
                entry.abstraction,
                HyperliquidUserAbstraction::UnifiedAccount
                    | HyperliquidUserAbstraction::PortfolioMargin
            ) || entry
                .spot_state
                .as_ref()
                .is_some_and(|s| s.portfolio_margin_enabled);

            record_endpoint(
                &mut entry.faults,
                EndpointKind::DelegatorSummary,
                &deleg_sum_res,
                now_ms,
            );
            if let Ok(sum) = deleg_sum_res {
                entry.delegator_summary = Some(sum);
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::Delegations,
                &delegs_res,
                now_ms,
            );
            if let Ok(d) = delegs_res {
                entry.delegations = d;
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::DelegatorRewards,
                &deleg_rew_res,
                now_ms,
            );
            if let Ok(r) = deleg_rew_res {
                entry.delegator_rewards = r;
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::SubAccounts,
                &sub_acc_res,
                now_ms,
            );
            if let Ok(subs) = sub_acc_res {
                entry.sub_accounts = subs;
            }

            record_endpoint(&mut entry.faults, EndpointKind::UserRole, &role_res, now_ms);
            if let Ok(role) = role_res {
                entry.role = Some(role);
            }

            record_endpoint(&mut entry.faults, EndpointKind::UserFees, &fees_res, now_ms);
            if let Ok(fees) = fees_res {
                entry.fees = Some(fees);
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::Portfolio,
                &portfolio_res,
                now_ms,
            );
            if let Ok(port) = portfolio_res {
                entry.portfolio = Some(port);
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::HistoricalOrders,
                &hist_orders_res,
                now_ms,
            );
            if let Ok(page) = hist_orders_res {
                entry.historical_orders = page.items;
                entry.orders_truncated = page.truncated;
            }

            record_endpoint(
                &mut entry.faults,
                EndpointKind::TwapSliceFills,
                &twap_slices_res,
                now_ms,
            );
            if let Ok(slices) = twap_slices_res {
                entry.twap_slice_fills = slices;
            }

            entry.last_sync_ms = Some(now_ms);
            st.bump_wallet_both_revs(address);
            (vault_addrs, need_borrow_lend)
        };

        if need_borrow_lend {
            let bl_res = self
                .run_bounded(src.borrow_lend_user_state(core_perp.clone(), address))
                .await;
            let mut st = self.state.write();
            if let Some(entry) = st.wallets.get_mut(&address) {
                record_endpoint(&mut entry.faults, EndpointKind::BorrowLend, &bl_res, now_ms);
                if let Ok(bl) = bl_res {
                    entry.borrow_lend = Some(bl);
                }
                st.bump_wallet_both_revs(address);
            }
        }

        for vault_addr in vault_addrs {
            if let Some(details) = self.fetch_vault_details_cached(vault_addr).await {
                let mut st = self.state.write();
                if let Some(entry) = st.wallets.get_mut(&address) {
                    entry.vault_details.insert(vault_addr, details);
                    st.bump_wallet_both_revs(address);
                }
            }
        }

        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }

    pub async fn ensure_history_window(
        self: &Arc<Self>,
        address: EvmAddress,
        window: HistoryWindow,
    ) -> bool {
        let Some(src) = self.sources.wallet_source.clone() else {
            return false;
        };
        if !self.is_venue_loaded() {
            return false;
        }
        let (need_fills, need_funding, need_ledger) = {
            let st = self.state.read();
            match st.wallets.get(&address) {
                Some(w) => (
                    !w.fills_coverage.satisfies(window),
                    !w.funding_coverage.satisfies(window),
                    !w.ledger_coverage.satisfies(window),
                ),
                None => (true, true, true),
            }
        };
        if !need_fills && !need_funding && !need_ledger {
            return false;
        }

        let now_ms = self.clock.now_ms();
        let start = UnixMillis::new(now_ms.saturating_sub(window.duration_ms()).max(0))
            .unwrap_or(UnixMillis::ZERO);
        let end = UnixMillis::new(now_ms.max(0)).unwrap_or(UnixMillis::ZERO);
        let routes = self.hl_routes();

        let fills_fut = async {
            if need_fills {
                Some(
                    self.run_bounded(src.user_fills_by_time(routes.clone(), address, start, end))
                        .await,
                )
            } else {
                None
            }
        };
        let funding_fut = async {
            if need_funding {
                Some(
                    self.run_bounded(src.user_funding(routes.clone(), address, start, end))
                        .await,
                )
            } else {
                None
            }
        };
        let ledger_fut = async {
            if need_ledger {
                Some(
                    self.run_bounded(src.user_ledger(routes.clone(), address, start, Some(end)))
                        .await,
                )
            } else {
                None
            }
        };

        let (fills_res, funding_res, ledger_res) =
            futures::join!(fills_fut, funding_fut, ledger_fut);

        {
            let mut st = self.state.write();
            let entry = st
                .wallets
                .entry(address)
                .or_insert_with(|| WalletAccountState::new(address));

            if let Some(res) = fills_res {
                record_endpoint(&mut entry.faults, EndpointKind::Fills, &res, now_ms);
                if let Ok(page) = res {
                    entry.fills = page.items;
                    entry.fills_truncated = page.truncated;
                    entry.fills_coverage = HistoryCoverage {
                        covered_window: Some(window),
                        fetched_at_ms: now_ms,
                    };
                }
            }
            if let Some(res) = funding_res {
                record_endpoint(&mut entry.faults, EndpointKind::Funding, &res, now_ms);
                if let Ok(page) = res {
                    entry.funding = page.items;
                    entry.funding_truncated = page.truncated;
                    entry.funding_coverage = HistoryCoverage {
                        covered_window: Some(window),
                        fetched_at_ms: now_ms,
                    };
                }
            }
            if let Some(res) = ledger_res {
                record_endpoint(&mut entry.faults, EndpointKind::Ledger, &res, now_ms);
                if let Ok(page) = res {
                    entry.ledger = page.items;
                    entry.ledger_truncated = page.truncated;
                    entry.ledger_coverage = HistoryCoverage {
                        covered_window: Some(window),
                        fetched_at_ms: now_ms,
                    };
                }
            }
            st.bump_wallet_both_revs(address);
        }
        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
        true
    }

    pub async fn fetch_user_role_once(
        self: &Arc<Self>,
        address: EvmAddress,
    ) -> Option<market_model::hyperliquid::HyperliquidUserRole> {
        let src = self.sources.wallet_source.as_ref()?;
        if !self.is_venue_loaded() {
            return None;
        }
        let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let role = self
            .run_bounded(src.user_role(core_perp, address))
            .await
            .ok()?;
        let now_ms = self.clock.now_ms();
        {
            let mut st = self.state.write();
            if let Some(entry) = st.wallets.get_mut(&address) {
                entry.role = Some(role);
                entry.faults.set_fresh(EndpointKind::UserRole, now_ms);
                st.bump_wallet_both_revs(address);
            }
        }
        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
        Some(role)
    }

    pub async fn fetch_perp_snapshots_once(self: &Arc<Self>) {
        let Some(market) = self.sources.market_source.clone() else {
            return;
        };
        if !self.is_venue_loaded() {
            return;
        }
        let routes = self.hl_perp_routes();
        let mut combined = Vec::new();
        for route in routes {
            if let Ok(snaps) = self.run_bounded(market.all_perp_snapshots(route)).await {
                combined.extend(snaps);
            }
        }
        if !combined.is_empty() {
            self.state.write().perp_snapshots = combined;
            self.prices_gen.fetch_add(1, Ordering::AcqRel);
            self.wake_all();
        }
    }

    pub async fn step_rest_poll_once(self: &Arc<Self>) -> Vec<EvmAddress> {
        let (focused, next_bg) = {
            let mut st = self.state.write();
            if !st.venue_loaded {
                return Vec::new();
            }
            let focused = st.allocation.rest_focused.clone();
            let next_bg = if st.allocation.rest_background.is_empty() {
                None
            } else {
                let idx = st.rest_rr_cursor % st.allocation.rest_background.len();
                st.rest_rr_cursor = st.rest_rr_cursor.wrapping_add(1);
                Some(st.allocation.rest_background[idx])
            };
            (focused, next_bg)
        };

        let mut polled = Vec::new();
        for addr in focused {
            self.fetch_wallet_tier1(addr).await;
            polled.push(addr);
        }
        if let Some(bg_addr) = next_bg {
            self.fetch_wallet_tier1(bg_addr).await;
            polled.push(bg_addr);
        }
        polled
    }

    pub fn retry_wallet(self: &Arc<Self>, address: EvmAddress) {
        if !self.is_venue_loaded() {
            return;
        }
        let coord = Arc::clone(self);
        self.runtime.spawn(async move {
            coord.fetch_wallet_tier1(address).await;
            coord.fetch_wallet_tier2(address).await;
        });
    }

    pub fn retry_failed_wallets(self: &Arc<Self>) -> Vec<EvmAddress> {
        let failed: Vec<EvmAddress> = {
            let st = self.state.read();
            st.wallets
                .iter()
                .filter(|(_, w)| w.faults.has_failures())
                .map(|(&addr, _)| addr)
                .collect()
        };
        for &addr in &failed {
            self.retry_wallet(addr);
        }
        failed
    }

    pub fn inject_fast_contexts(&self, contexts: Arc<[HyperliquidAssetContext]>) {
        self.state.write().latest_fast_ctxs = contexts;
        self.prices_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }

    pub fn shutdown(&self) {
        if self.shutdown_flag.swap(true, Ordering::AcqRel) {
            return;
        }
        self.root_token.cancel();
        let mut tasks = self.tasks.lock();
        for (_, bundle) in tasks.user_bundles.drain() {
            bundle.token.cancel();
            for h in bundle.handles {
                h.abort();
            }
        }
        if let Some((tok, h)) = tasks.fast_ctx_task.take() {
            tok.cancel();
            h.abort();
        }
        for h in tasks.background_handles.drain(..) {
            h.abort();
        }
    }

    async fn fetch_vault_details_cached(
        self: &Arc<Self>,
        vault_address: EvmAddress,
    ) -> Option<Arc<HyperliquidVaultDetails>> {
        let now_ms = self.clock.now_ms();
        let ttl_ms = self.config.vault_details_ttl.as_millis() as i64;
        {
            let st = self.state.read();
            if let Some((ts, cached)) = st.vault_details_cache.get(&vault_address)
                && now_ms.saturating_sub(*ts) < ttl_ms
            {
                return cached.clone();
            }
        }
        let src = self.sources.wallet_source.as_ref()?;
        let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let res = self
            .run_bounded(src.vault_details(core_perp, vault_address))
            .await
            .ok()?;
        self.state
            .write()
            .vault_details_cache
            .insert(vault_address, (now_ms, res.clone()));
        res
    }

    async fn run_bounded<T>(
        &self,
        fut: impl std::future::Future<Output = Result<T, MarketError>>,
    ) -> Result<T, MarketError> {
        let _permit = self
            .rest_semaphore
            .acquire()
            .await
            .map_err(|_| MarketError::ServiceClosed)?;
        fut.await
    }

    fn hl_routes(&self) -> Vec<VenueRoute> {
        if let Some(catalog) = &self.sources.catalog {
            let snap = catalog.snapshot();
            let routes: Vec<VenueRoute> = snap
                .scopes()
                .iter()
                .filter(|s| s.route.venue == VenueId::Hyperliquid)
                .map(|s| s.route.clone())
                .collect();
            if !routes.is_empty() {
                return routes;
            }
        }
        vec![
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        ]
    }

    fn hl_perp_routes(&self) -> Vec<VenueRoute> {
        let routes: Vec<VenueRoute> = self
            .hl_routes()
            .into_iter()
            .filter(|r| r.scope.as_str() != HYPERLIQUID_CORE_SPOT)
            .collect();
        if routes.is_empty() {
            vec![VenueRoute::new_static(
                VenueId::Hyperliquid,
                HYPERLIQUID_CORE_PERP,
            )]
        } else {
            routes
        }
    }

    fn wake_all(&self) {
        let wakers: Vec<Dispatcher> = self
            .wakers
            .lock()
            .iter()
            .map(|w| w.dispatcher.clone())
            .collect();
        for d in wakers {
            d.wake();
        }
    }

    fn spawn_watchers(self: &Arc<Self>) {
        let mut book_rx = self.address_book.subscribe();
        let coord_book = Arc::clone(self);
        let tok_book = self.root_token.child_token();
        let h_book = self.runtime.spawn(async move {
            loop {
                tokio::select! {
                    () = tok_book.cancelled() => break,
                    res = book_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        coord_book.reconcile_slots();
                    }
                }
            }
        });
        self.tasks.lock().background_handles.push(h_book);

        if let Some(dir) = &self.sources.venue_directory {
            let mut state_rx = dir.subscribe_states();
            let coord_dir = Arc::clone(self);
            let tok_dir = self.root_token.child_token();
            let h_dir = self.runtime.spawn(async move {
                loop {
                    tokio::select! {
                        () = tok_dir.cancelled() => break,
                        res = state_rx.changed() => {
                            if res.is_err() {
                                break;
                            }
                            let loaded = state_rx
                                .borrow()
                                .iter()
                                .find(|(v, _)| *v == VenueId::Hyperliquid)
                                .is_some_and(|(_, s)| matches!(s, VenueLoadState::Loaded));
                            coord_dir.set_venue_loaded(loaded);
                        }
                    }
                }
            });
            self.tasks.lock().background_handles.push(h_dir);
        }

        if self.config.enable_background_timers {
            let coord_bg = Arc::clone(self);
            let tok_bg = self.root_token.child_token();
            let h_bg = self.runtime.spawn(async move {
                coord_bg.run_background_rest_loop(tok_bg).await;
            });
            self.tasks.lock().background_handles.push(h_bg);

            let coord_focus = Arc::clone(self);
            let tok_focus = self.root_token.child_token();
            let h_focus = self.runtime.spawn(async move {
                coord_focus.run_focused_rest_loop(tok_focus).await;
            });
            self.tasks.lock().background_handles.push(h_focus);

            let coord_snaps = Arc::clone(self);
            let tok_snaps = self.root_token.child_token();
            let h_snaps = self.runtime.spawn(async move {
                coord_snaps.run_perp_snapshots_loop(tok_snaps).await;
            });
            self.tasks.lock().background_handles.push(h_snaps);
        }
    }

    async fn run_background_rest_loop(self: &Arc<Self>, token: CancellationToken) {
        loop {
            let delay = {
                let st = self.state.read();
                let count = st.allocation.rest_background.len().max(1) as u32;
                let per_wallet = self.config.background_rest_poll_interval / count;
                per_wallet.max(self.config.min_stagger_gap)
            };
            tokio::select! {
                () = token.cancelled() => break,
                () = tokio::time::sleep(delay) => {}
            }
            let next_addr = {
                let mut st = self.state.write();
                if !st.venue_loaded
                    || st.panes.is_empty()
                    || st.allocation.rest_background.is_empty()
                {
                    None
                } else {
                    let idx = st.rest_rr_cursor % st.allocation.rest_background.len();
                    st.rest_rr_cursor = st.rest_rr_cursor.wrapping_add(1);
                    Some(st.allocation.rest_background[idx])
                }
            };
            if let Some(addr) = next_addr {
                self.fetch_wallet_tier1(addr).await;
            }
        }
    }

    async fn run_focused_rest_loop(self: &Arc<Self>, token: CancellationToken) {
        loop {
            tokio::select! {
                () = token.cancelled() => break,
                () = tokio::time::sleep(self.config.focused_rest_poll_interval) => {}
            }
            let focused = {
                let st = self.state.read();
                if !st.venue_loaded || st.panes.is_empty() {
                    Vec::new()
                } else {
                    st.allocation.rest_focused.clone()
                }
            };
            for addr in focused {
                self.fetch_wallet_tier1(addr).await;
            }
        }
    }

    async fn run_perp_snapshots_loop(self: &Arc<Self>, token: CancellationToken) {
        loop {
            if self.is_venue_loaded() && !self.state.read().panes.is_empty() {
                self.fetch_perp_snapshots_once().await;
            }
            tokio::select! {
                () = token.cancelled() => break,
                () = tokio::time::sleep(self.config.perp_snapshots_interval) => {}
            }
        }
    }

    async fn run_fast_contexts_stream(self: &Arc<Self>, token: CancellationToken) {
        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        let routes = self.hl_routes();
        let Ok(mut stream) = src.subscribe_fast_contexts(routes).await else {
            return;
        };
        loop {
            tokio::select! {
                () = token.cancelled() => break,
                maybe_ev = stream.recv() => {
                    let Some(ev) = maybe_ev else { break };
                    match ev {
                        StreamEvent::Item(HyperliquidWalletUpdate::FastAssetContexts { contexts }) => {
                            self.inject_fast_contexts(contexts);
                        }
                        StreamEvent::GapDetected => {
                            self.state.write().gap_resync_count += 1;
                            self.fetch_perp_snapshots_once().await;
                        }
                        StreamEvent::Item(_) | StreamEvent::Status(_) => {}
                    }
                }
            }
        }
    }

    fn spawn_user_ws_bundle(
        self: &Arc<Self>,
        address: EvmAddress,
        token: CancellationToken,
    ) -> Vec<JoinHandle<()>> {
        let mut handles = Vec::with_capacity(9);
        let endpoints = [
            EndpointKind::Clearinghouse,
            EndpointKind::SpotState,
            EndpointKind::OpenOrders,
            EndpointKind::Fills,
            EndpointKind::Ledger,
            EndpointKind::Funding,
            EndpointKind::TwapSliceFills,
            EndpointKind::TwapStates,
            EndpointKind::TwapHistory,
        ];
        for kind in endpoints {
            let coord = Arc::clone(self);
            let child = token.child_token();
            handles.push(self.runtime.spawn(async move {
                coord.run_single_user_stream(address, kind, child).await;
            }));
        }
        handles
    }

    async fn run_single_user_stream(
        self: &Arc<Self>,
        address: EvmAddress,
        kind: EndpointKind,
        token: CancellationToken,
    ) {
        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        let routes = self.hl_routes();
        let stream_res: Result<DataStream<HyperliquidWalletUpdate>, MarketError> = match kind {
            EndpointKind::Clearinghouse => src.subscribe_clearinghouse_state(routes, address).await,
            EndpointKind::SpotState => src.subscribe_spot_state(routes, address).await,
            EndpointKind::OpenOrders => src.subscribe_open_orders(routes, address).await,
            EndpointKind::Fills => src.subscribe_user_fills(routes, address).await,
            EndpointKind::Ledger => src.subscribe_user_ledger(routes, address).await,
            EndpointKind::Funding => src.subscribe_user_fundings(routes, address).await,
            EndpointKind::TwapSliceFills => {
                src.subscribe_user_twap_slice_fills(routes, address).await
            }
            EndpointKind::TwapStates => src.subscribe_twap_states(routes, address).await,
            EndpointKind::TwapHistory => src.subscribe_user_twap_history(routes, address).await,
            _ => return,
        };
        let Ok(mut stream) = stream_res else {
            let now_ms = self.clock.now_ms();
            let mut st = self.state.write();
            if let Some(w) = st.wallets.get_mut(&address) {
                w.faults
                    .set_failed(kind, "stream subscribe failed", now_ms, true);
                st.bump_wallet_both_revs(address);
            }
            self.wallets_gen.fetch_add(1, Ordering::AcqRel);
            self.slots_gen.fetch_add(1, Ordering::AcqRel);
            self.wake_all();
            return;
        };

        loop {
            tokio::select! {
                () = token.cancelled() => break,
                maybe_ev = stream.recv() => {
                    let Some(ev) = maybe_ev else { break };
                    match ev {
                        StreamEvent::Item(update) => {
                            self.apply_wallet_update(address, kind, update);
                        }
                        StreamEvent::GapDetected => {
                            self.handle_stream_gap(address, kind).await;
                        }
                        StreamEvent::Status(s) => {
                            let health = match s {
                                StreamState::Live => StreamHealth::Connected,
                                StreamState::Connecting
                                | StreamState::Reconnecting { .. }
                                | StreamState::Resyncing => StreamHealth::Reconnecting,
                                StreamState::Closed(_) => StreamHealth::Degraded,
                            };
                            self.state.write().ws_stream_health.insert(address, health);
                            self.slots_gen.fetch_add(1, Ordering::AcqRel);
                            self.wake_all();
                        }
                    }
                }
            }
        }
    }

    fn apply_wallet_update(
        &self,
        address: EvmAddress,
        kind: EndpointKind,
        update: HyperliquidWalletUpdate,
    ) {
        let now_ms = self.clock.now_ms();
        let mut feed_changed = false;
        {
            let mut st = self.state.write();
            st.ws_stream_health.insert(address, StreamHealth::Connected);
            let mut new_events: Vec<ActivityEvent> = Vec::new();
            let entry = st
                .wallets
                .entry(address)
                .or_insert_with(|| WalletAccountState::new(address));
            let was_fresh = entry.faults.status(kind).is_fresh();
            entry.faults.set_fresh(kind, now_ms);
            entry.last_sync_ms = Some(now_ms);
            let hist_only = matches!(
                &update,
                HyperliquidWalletUpdate::UserFills {
                    is_snapshot: false,
                    ..
                } | HyperliquidWalletUpdate::UserLedger {
                    is_snapshot: false,
                    ..
                } | HyperliquidWalletUpdate::UserFundings { .. }
                    | HyperliquidWalletUpdate::UserTwapSliceFills {
                        is_snapshot: false,
                        ..
                    }
                    | HyperliquidWalletUpdate::UserTwapHistory {
                        is_snapshot: false,
                        ..
                    }
            );

            match update {
                HyperliquidWalletUpdate::ClearinghouseState { state, .. } => {
                    entry.perp_state = Some(*state);
                }
                HyperliquidWalletUpdate::SpotState { state, .. } => {
                    entry.spot_state = Some(*state);
                }
                HyperliquidWalletUpdate::OpenOrders {
                    dex,
                    is_snapshot,
                    orders,
                    ..
                } => {
                    if is_snapshot {
                        if let Some(d) = dex {
                            entry.open_orders.retain(|o| o.dex.as_ref() != Some(&d));
                        } else {
                            entry.open_orders.clear();
                        }
                    }
                    for o in orders {
                        if let Some(pos) = entry
                            .open_orders
                            .iter()
                            .position(|x| x.order_id == o.order_id)
                        {
                            entry.open_orders[pos] = o;
                        } else {
                            entry.open_orders.push(o);
                        }
                    }
                }
                HyperliquidWalletUpdate::UserFills { is_snapshot, fills } => {
                    for fill in fills {
                        if !is_snapshot {
                            new_events.push(activity_from_fill(&fill));
                        }
                        if !entry
                            .fills
                            .iter()
                            .any(|f| f.tid == fill.tid && f.oid == fill.oid)
                        {
                            entry.fills.push(fill);
                        }
                    }
                }
                HyperliquidWalletUpdate::UserLedger {
                    is_snapshot,
                    events,
                } => {
                    for ev in events {
                        if !is_snapshot {
                            new_events.push(activity_from_ledger(&ev));
                        }
                        entry.ledger.push(ev);
                    }
                }
                HyperliquidWalletUpdate::UserFundings { events, .. } => {
                    for ev in events {
                        if !entry
                            .funding
                            .iter()
                            .any(|f| f.timestamp == ev.timestamp && f.listing == ev.listing)
                        {
                            entry.funding.push(ev);
                        }
                    }
                }
                HyperliquidWalletUpdate::UserTwapSliceFills { is_snapshot, fills } => {
                    if is_snapshot {
                        entry.twap_slice_fills = fills;
                    } else {
                        entry.twap_slice_fills.extend(fills);
                    }
                }
                HyperliquidWalletUpdate::TwapStates { dex, states, .. } => {
                    if let Some(d) = dex {
                        entry.twap_states.retain(|t| t.dex.as_ref() != Some(&d));
                    } else {
                        entry.twap_states.clear();
                    }
                    entry.twap_states.extend(states);
                }
                HyperliquidWalletUpdate::UserTwapHistory {
                    is_snapshot,
                    history,
                } => {
                    if is_snapshot {
                        entry.twap_history = history;
                    } else {
                        for h in history {
                            new_events.push(activity_from_twap_history(&h));
                            entry.twap_history.push(h);
                        }
                    }
                }
                HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
                    st.latest_fast_ctxs = contexts;
                }
            }

            if !new_events.is_empty() {
                feed_changed = true;
                for ev in new_events {
                    st.push_activity(ev);
                }
            }
            if hist_only && was_fresh {
                st.bump_wallet_hist_rev(address);
            } else {
                st.bump_wallet_both_revs(address);
            }
        }

        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        if feed_changed {
            self.feed_gen.fetch_add(1, Ordering::AcqRel);
        }
        self.wake_all();
    }

    async fn handle_stream_gap(self: &Arc<Self>, address: EvmAddress, kind: EndpointKind) {
        {
            let mut st = self.state.write();
            st.gap_resync_count = st.gap_resync_count.saturating_add(1);
            st.ws_stream_health
                .insert(address, StreamHealth::Reconnecting);
        }
        self.slots_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();

        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        let routes = self.hl_routes();
        let now_ms = self.clock.now_ms();
        let start = UnixMillis::new(
            now_ms
                .saturating_sub(HistoryWindow::D7.duration_ms())
                .max(0),
        )
        .unwrap_or(UnixMillis::ZERO);
        let end = UnixMillis::new(now_ms.max(0)).unwrap_or(UnixMillis::ZERO);

        match kind {
            EndpointKind::Clearinghouse | EndpointKind::SpotState => {
                self.fetch_wallet_tier1(address).await;
            }
            EndpointKind::OpenOrders => {
                let res = self.run_bounded(src.open_orders(routes, address)).await;
                let mut st = self.state.write();
                if let Some(w) = st.wallets.get_mut(&address) {
                    record_endpoint(&mut w.faults, EndpointKind::OpenOrders, &res, now_ms);
                    if let Ok(orders) = res {
                        w.open_orders = orders;
                    }
                }
            }
            EndpointKind::Fills => {
                let res = self
                    .run_bounded(src.user_fills_by_time(routes, address, start, end))
                    .await;
                let mut st = self.state.write();
                if let Some(w) = st.wallets.get_mut(&address) {
                    record_endpoint(&mut w.faults, EndpointKind::Fills, &res, now_ms);
                    if let Ok(page) = res {
                        w.fills = page.items;
                        w.fills_truncated = page.truncated;
                    }
                }
            }
            EndpointKind::Ledger => {
                let res = self
                    .run_bounded(src.user_ledger(routes, address, start, Some(end)))
                    .await;
                let mut st = self.state.write();
                if let Some(w) = st.wallets.get_mut(&address) {
                    record_endpoint(&mut w.faults, EndpointKind::Ledger, &res, now_ms);
                    if let Ok(page) = res {
                        w.ledger = page.items;
                        w.ledger_truncated = page.truncated;
                    }
                }
            }
            EndpointKind::Funding => {
                let res = self
                    .run_bounded(src.user_funding(routes, address, start, end))
                    .await;
                let mut st = self.state.write();
                if let Some(w) = st.wallets.get_mut(&address) {
                    record_endpoint(&mut w.faults, EndpointKind::Funding, &res, now_ms);
                    if let Ok(page) = res {
                        w.funding = page.items;
                        w.funding_truncated = page.truncated;
                    }
                }
            }
            EndpointKind::TwapSliceFills => {
                let res = self
                    .run_bounded(src.user_twap_slice_fills(routes, address))
                    .await;
                let mut st = self.state.write();
                if let Some(w) = st.wallets.get_mut(&address) {
                    record_endpoint(&mut w.faults, EndpointKind::TwapSliceFills, &res, now_ms);
                    if let Ok(slices) = res {
                        w.twap_slice_fills = slices;
                    }
                }
            }
            EndpointKind::TwapStates | EndpointKind::TwapHistory => {
                self.fetch_wallet_tier1(address).await;
            }
            _ => {}
        }

        {
            let mut st = self.state.write();
            st.ws_stream_health.insert(address, StreamHealth::Connected);
            st.bump_wallet_both_revs(address);
        }
        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        self.slots_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }
}

impl Drop for HyperliquidWalletCoordinator {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn record_endpoint<T>(
    faults: &mut crate::model::EndpointFaultMap,
    kind: EndpointKind,
    res: &Result<T, MarketError>,
    now_ms: i64,
) {
    match res {
        Ok(_) => faults.set_fresh(kind, now_ms),
        Err(err) => faults.set_failed(kind, err.to_string(), now_ms, err.is_retryable()),
    }
}

fn activity_from_fill(fill: &HyperliquidUserFill) -> ActivityEvent {
    let price = dec_to_f64(fill.price);
    let size = dec_to_f64(fill.quantity).abs();
    let notional = price * size;
    let is_flip_or_liq = fill.is_liquidation()
        || matches!(
            fill.direction,
            Some(
                HyperliquidFillDirection::LongToShort
                    | HyperliquidFillDirection::ShortToLong
                    | HyperliquidFillDirection::LiquidatedCrossLong
                    | HyperliquidFillDirection::LiquidatedCrossShort
                    | HyperliquidFillDirection::LiquidatedIsolatedLong
                    | HyperliquidFillDirection::LiquidatedIsolatedShort
                    | HyperliquidFillDirection::PartialBorrowLiquidation
                    | HyperliquidFillDirection::BackstopBorrowLiquidation
                    | HyperliquidFillDirection::AutoDeleveraging
            )
        );
    let category = if is_flip_or_liq {
        ActivityCategory::LiquidationOrFlip
    } else if fill.twap_id.is_some() {
        ActivityCategory::Twap
    } else {
        ActivityCategory::Fill
    };
    ActivityEvent {
        seq: 0,
        key: RowKey::fill(fill.address, fill.tid, fill.oid),
        wallet: fill.address,
        timestamp: fill.timestamp,
        category,
        coin: Some(SmolStr::new(extract_base_symbol(
            fill.listing.symbol.as_str(),
        ))),
        listing: Some(fill.listing.clone()),
        direction: fill.direction,
        transfer_direction: None,
        kind_label: SmolStr::new_static("fill"),
        side: Some(fill.side),
        price: Some(price),
        size: Some(size),
        notional_usd: notional,
        closed_pnl: Some(dec_to_f64(fill.closed_pnl)),
        fee_usd: Some(dec_to_f64(fill.fee)),
        hash: fill.hash,
        twap_id: fill.twap_id,
        twap_status: None,
        is_liquidation: fill.is_liquidation(),
    }
}

fn activity_from_ledger(ev: &HyperliquidLedgerEvent) -> ActivityEvent {
    let amount = ev.amount.map(dec_to_f64).map(f64::abs);
    let notional = ev
        .value
        .map(dec_to_f64)
        .map(f64::abs)
        .or(amount)
        .unwrap_or(0.0);
    ActivityEvent {
        seq: 0,
        key: RowKey::ledger(ev.address, ev.timestamp.as_i64(), ev.kind.as_str(), ev.hash),
        wallet: ev.address,
        timestamp: ev.timestamp,
        category: ActivityCategory::Transfer,
        coin: ev.asset.clone(),
        listing: None,
        direction: None,
        transfer_direction: ev.transfer_direction,
        kind_label: ev.kind.clone(),
        side: None,
        price: None,
        size: amount,
        notional_usd: notional,
        closed_pnl: None,
        fee_usd: None,
        hash: ev.hash,
        twap_id: None,
        twap_status: None,
        is_liquidation: ev.kind.eq_ignore_ascii_case("liquidation"),
    }
}

fn activity_from_twap_history(ev: &HyperliquidTwapHistoryEntry) -> ActivityEvent {
    ActivityEvent {
        seq: 0,
        key: RowKey::twap_history(
            ev.address,
            ev.started_at.as_i64(),
            ev.timestamp.as_i64(),
            ev.listing.symbol.as_str(),
        ),
        wallet: ev.address,
        timestamp: ev.timestamp,
        category: ActivityCategory::Twap,
        coin: Some(SmolStr::new(extract_base_symbol(
            ev.listing.symbol.as_str(),
        ))),
        listing: Some(ev.listing.clone()),
        direction: None,
        transfer_direction: None,
        kind_label: SmolStr::new_static("twap"),
        side: Some(ev.side),
        price: None,
        size: Some(dec_to_f64(ev.size).abs()),
        notional_usd: dec_to_f64(ev.executed_notional).abs(),
        closed_pnl: None,
        fee_usd: None,
        hash: None,
        twap_id: None,
        twap_status: Some(ev.status),
        is_liquidation: false,
    }
}

pub fn merge_funding_events(
    dst: &mut Vec<HyperliquidFundingEvent>,
    incoming: Vec<HyperliquidFundingEvent>,
) {
    for ev in incoming {
        if !dst
            .iter()
            .any(|f| f.timestamp == ev.timestamp && f.listing == ev.listing)
        {
            dst.push(ev);
        }
    }
}
