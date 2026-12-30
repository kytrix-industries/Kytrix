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
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidLedgerEvent,
        HyperliquidTwapHistoryEntry, HyperliquidUserAbstraction, HyperliquidUserFill,
        HyperliquidVaultDetails, HyperliquidWalletUpdate,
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
    address_book::{
        AddressBookDocument, HyperliquidAddressBookStore, MAX_REALTIME_WS_SLOTS, WalletStreamMode,
    },
    clock::{SystemWalletClock, WalletClock},
    config::{DomainTab, HistoryWindow, OrdersSubTab},
    model::{
        ACTIVITY_RING_CAP, ActivityCategory, ActivityEvent, DetailTarget, EffectiveStreamKind,
        EndpointKind, HistoryTableKind, MAX_CACHED_WALLET_HISTORIES, MAX_HISTORY_WINDOW_MS,
        MAX_SESSION_HISTORY_ITEMS, RowKey, StreamHealth, WalletAccountState, WalletHistoryState,
        WalletStreamStatus, dec_to_f64, extract_base_symbol,
    },
};

const INITIAL_HISTORY_CHUNK_MS: i64 = 7 * 86_400_000;
const MAX_HISTORY_CHUNK_MS: i64 = 30 * 86_400_000;
const MIN_HISTORY_CHUNK_MS: i64 = 3_600_000;
const RIGHT_TAIL_OVERLAP_MS: i64 = 5_000;
const SPARSE_CHUNK_THRESHOLD: usize = 1_000;

#[derive(Clone, Debug)]
pub struct CoordinatorConfig {
    pub max_ws_slots: usize,
    pub background_rest_poll_interval: Duration,
    pub min_stagger_gap: Duration,
    pub focused_rest_poll_interval: Duration,
    pub tier2_refresh_interval: Duration,
    pub tab_tier2_refresh_interval: Duration,
    pub perp_snapshots_interval: Duration,
    pub vault_details_ttl: Duration,
    pub swap_unsubscribe_grace: Duration,
    pub focus_ws_debounce: Duration,
    pub linger_ws_ttl: Duration,
    pub idle_zero_pane_grace: Duration,
    pub max_concurrent_tier1_fetches: usize,
    pub max_concurrent_bulk_fetches: usize,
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
            tab_tier2_refresh_interval: Duration::from_secs(300),
            perp_snapshots_interval: Duration::from_secs(60),
            vault_details_ttl: Duration::from_secs(600),
            swap_unsubscribe_grace: Duration::from_millis(50),
            focus_ws_debounce: Duration::from_millis(200),
            linger_ws_ttl: Duration::from_secs(8),
            idle_zero_pane_grace: Duration::from_secs(10),
            max_concurrent_tier1_fetches: 2,
            max_concurrent_bulk_fetches: 2,
            enable_background_timers: true,
        }
    }
}

impl CoordinatorConfig {
    pub fn deterministic_test() -> Self {
        Self {
            swap_unsubscribe_grace: Duration::ZERO,
            focus_ws_debounce: Duration::ZERO,
            linger_ws_ttl: Duration::ZERO,
            idle_zero_pane_grace: Duration::ZERO,
            enable_background_timers: false,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PaneInterestId(pub u64);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PaneInterest {
    pub visible: bool,
    pub inspected: Option<DetailTarget>,
    pub active_tab: DomainTab,
    pub orders_subtab: OrdersSubTab,
    pub history_window: HistoryWindow,
    pub focus_seq: u64,
}

impl PaneInterest {
    pub fn ws_target_addr(&self) -> Option<EvmAddress> {
        self.inspected
            .as_ref()
            .and_then(DetailTarget::ws_target_addr)
    }

    pub const fn needs_history(&self) -> bool {
        matches!(self.active_tab, DomainTab::Activity | DomainTab::Analytics)
            || (matches!(self.active_tab, DomainTab::Orders)
                && matches!(self.orders_subtab, OrdersSubTab::HistoricalOrders))
    }

    pub const fn needs_tab_tier2_orders(&self) -> bool {
        matches!(self.active_tab, DomainTab::Orders)
            && matches!(self.orders_subtab, OrdersSubTab::HistoricalOrders)
    }

    pub const fn needs_tab_tier2_analytics(&self) -> bool {
        matches!(self.active_tab, DomainTab::Analytics)
    }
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
    pub linger_ws: Vec<EvmAddress>,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LingerEntry {
    unfocused_at_ms: i64,
    parent_wallet: Option<EvmAddress>,
}

struct UserWsHandle {
    token: CancellationToken,
    handles: Vec<JoinHandle<()>>,
}

struct HistoryInflightTask {
    id: u64,
    token: CancellationToken,
    waiters: AHashSet<PaneInterestId>,
    target_start_ms: i64,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct ActiveTasks {
    user_bundles: AHashMap<EvmAddress, UserWsHandle>,
    fast_ctx_task: Option<(CancellationToken, JoinHandle<()>)>,
    desired_ws: AHashSet<EvmAddress>,
    earliest_attach_at: Option<tokio::time::Instant>,
    pending_attach_handle: Option<JoinHandle<()>>,
    debounce_wakeup_handle: Option<JoinHandle<()>>,
    linger_wakeup_handle: Option<JoinHandle<()>>,
    history_inflight: AHashMap<(EvmAddress, HistoryTableKind), HistoryInflightTask>,
    next_inflight_id: u64,
    background_handles: Vec<JoinHandle<()>>,
}

pub struct CoordinatorState {
    pub venue_loaded: bool,
    pub panes: AHashMap<PaneInterestId, PaneInterest>,
    pub allocation: WsSlotAllocationSnapshot,
    pub ws_stream_health: AHashMap<EvmAddress, StreamHealth>,
    pub wallets: AHashMap<EvmAddress, WalletAccountState>,
    pub wallet_histories: AHashMap<EvmAddress, WalletHistoryState>,
    pub wallet_core_revs: AHashMap<EvmAddress, u64>,
    pub wallet_hist_revs: AHashMap<EvmAddress, u64>,
    pub latest_fast_ctxs: Arc<[HyperliquidAssetContext]>,
    pub perp_snapshots: Vec<PerpMarketSnapshot>,
    pub activity_ring: VecDeque<ActivityEvent>,
    pub activity_seq: u64,
    pub vault_details_cache: AHashMap<EvmAddress, (i64, Option<Arc<HyperliquidVaultDetails>>)>,
    pub rest_rr_cursor: usize,
    pub gap_resync_count: u64,
    history_access_seq: u64,
    focus_pending_since_ms: AHashMap<EvmAddress, i64>,
    linger_entries: AHashMap<EvmAddress, LingerEntry>,
    sub_account_parents: AHashMap<EvmAddress, EvmAddress>,
    core_tier2_fetched_ms: AHashMap<EvmAddress, i64>,
    tab_tier2_orders_fetched_ms: AHashMap<EvmAddress, i64>,
    tab_tier2_analytics_fetched_ms: AHashMap<EvmAddress, i64>,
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
            wallet_histories: AHashMap::new(),
            wallet_core_revs: AHashMap::new(),
            wallet_hist_revs: AHashMap::new(),
            latest_fast_ctxs: Arc::from([]),
            perp_snapshots: Vec::new(),
            activity_ring: VecDeque::with_capacity(ACTIVITY_RING_CAP),
            activity_seq: 0,
            vault_details_cache: AHashMap::new(),
            rest_rr_cursor: 0,
            gap_resync_count: 0,
            history_access_seq: 0,
            focus_pending_since_ms: AHashMap::new(),
            linger_entries: AHashMap::new(),
            sub_account_parents: AHashMap::new(),
            core_tier2_fetched_ms: AHashMap::new(),
            tab_tier2_orders_fetched_ms: AHashMap::new(),
            tab_tier2_analytics_fetched_ms: AHashMap::new(),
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

    fn is_addr_ws_active(&self, addr: EvmAddress) -> bool {
        self.allocation.permanent_ws.contains(&addr)
            || self.allocation.temp_focus_ws.contains(&addr)
            || self.allocation.linger_ws.contains(&addr)
    }

    fn touch_history_mut(
        &mut self,
        addr: EvmAddress,
        doc: &AddressBookDocument,
    ) -> &mut WalletHistoryState {
        self.history_access_seq = self.history_access_seq.saturating_add(1);
        let seq = self.history_access_seq;
        if !self.wallet_histories.contains_key(&addr)
            && self.wallet_histories.len() >= MAX_CACHED_WALLET_HISTORIES
        {
            self.evict_histories_lru(doc, Some(addr));
        }
        let hist = self.wallet_histories.entry(addr).or_default();
        hist.last_accessed_seq = seq;
        hist
    }

    fn evict_histories_lru(&mut self, doc: &AddressBookDocument, protect: Option<EvmAddress>) {
        let pinned = collect_pinned_history_addrs(self, doc, protect);
        let target_len = if protect.is_some() {
            MAX_CACHED_WALLET_HISTORIES.saturating_sub(1)
        } else {
            MAX_CACHED_WALLET_HISTORIES
        };
        while self.wallet_histories.len() > target_len {
            let victim = self
                .wallet_histories
                .iter()
                .filter(|(addr, _)| !pinned.contains(*addr))
                .min_by_key(|(addr, h)| (h.last_accessed_seq, **addr))
                .map(|(&addr, _)| addr);
            let Some(v) = victim else {
                break;
            };
            self.wallet_histories.remove(&v);
        }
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
    tier1_semaphore: Arc<Semaphore>,
    bulk_semaphore: Arc<Semaphore>,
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
        let max_tier1 = config.max_concurrent_tier1_fetches.max(1);
        let max_bulk = config.max_concurrent_bulk_fetches.max(1);
        let coord = Arc::new(Self {
            config: CoordinatorConfig {
                max_ws_slots,
                max_concurrent_tier1_fetches: max_tier1,
                max_concurrent_bulk_fetches: max_bulk,
                ..config
            },
            runtime,
            clock: clock.unwrap_or_else(|| Arc::new(SystemWalletClock)),
            address_book: Arc::clone(&address_book),
            sources,
            state: RwLock::new(CoordinatorState::new(initial_loaded, max_ws_slots)),
            tasks: Mutex::new(ActiveTasks::default()),
            tier1_semaphore: Arc::new(Semaphore::new(max_tier1)),
            bulk_semaphore: Arc::new(Semaphore::new(max_bulk)),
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

    pub fn active_ws_addresses(&self) -> Vec<EvmAddress> {
        let mut addrs: Vec<EvmAddress> = self.tasks.lock().user_bundles.keys().copied().collect();
        addrs.sort();
        addrs
    }

    pub fn inflight_history_count(&self) -> usize {
        self.tasks.lock().history_inflight.len()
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
        self.state.write().panes.insert(id, initial.clone());
        self.reconcile_slots();
        self.schedule_pane_hydration(id, &initial);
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
                    *slot = interest.clone();
                    true
                }
                Some(_) => false,
                None => {
                    st.panes.insert(id, interest.clone());
                    true
                }
            }
        };
        if changed {
            self.reconcile_slots();
            self.schedule_pane_hydration(id, &interest);
        }
    }

    fn unregister_pane(self: &Arc<Self>, id: PaneInterestId) {
        let removed = self.state.write().panes.remove(&id).is_some();
        self.prune_pane_history_waiters(id, &AHashSet::new());
        if removed {
            self.reconcile_slots();
        }
    }

    pub fn is_venue_loaded(&self) -> bool {
        self.state.read().venue_loaded
    }

    pub fn set_venue_loaded(self: &Arc<Self>, loaded: bool) {
        let (changed, panes_snapshot) = {
            let mut st = self.state.write();
            if st.venue_loaded == loaded {
                (false, Vec::new())
            } else {
                st.venue_loaded = loaded;
                let panes = if loaded {
                    st.panes
                        .iter()
                        .map(|(&id, interest)| (id, interest.clone()))
                        .collect()
                } else {
                    Vec::new()
                };
                (true, panes)
            }
        };
        if changed {
            self.reconcile_slots();
            for (id, interest) in panes_snapshot {
                self.schedule_pane_hydration(id, &interest);
            }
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
        } else if alloc.temp_focus_ws.contains(&address) || alloc.linger_ws.contains(&address) {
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
        let now_ms = self.clock.now_ms();
        let debounce_ms = self.config.focus_ws_debounce.as_millis() as i64;
        let linger_ttl_ms = self.config.linger_ws_ttl.as_millis() as i64;

        let (desired_alloc, should_run_streams, next_debounce_ms, next_linger_ms, wallets_bumped) = {
            let mut st = self.state.write();
            let top_addrs: AHashSet<EvmAddress> = doc.wallets.iter().map(|w| w.address).collect();

            for w in &doc.wallets {
                st.wallets
                    .entry(w.address)
                    .or_insert_with(|| WalletAccountState::new(w.address));
                st.wallet_core_revs.entry(w.address).or_insert(1);
                st.wallet_hist_revs.entry(w.address).or_insert(1);
            }

            let active_panes = !st.panes.is_empty();
            let run_streams = st.venue_loaded && active_panes;

            let prev_temp: Vec<EvmAddress> = st.allocation.temp_focus_ws.clone();
            let prev_temp_or_linger: AHashSet<EvmAddress> = st
                .allocation
                .temp_focus_ws
                .iter()
                .chain(st.allocation.linger_ws.iter())
                .copied()
                .collect();

            let mut permanent_ws = Vec::new();
            let mut temp_focus_ws = Vec::new();
            let mut linger_ws = Vec::new();
            let mut rest_focused = Vec::new();
            let mut rest_background = Vec::new();
            let mut next_debounce: Option<i64> = None;
            let mut next_linger: Option<i64> = None;
            let mut wallets_bumped = false;

            let mut active_sub_addrs: AHashSet<EvmAddress> = AHashSet::new();

            if run_streams {
                for w in &doc.wallets {
                    if w.stream_mode == WalletStreamMode::RealtimeWs && permanent_ws.len() < max_ws
                    {
                        permanent_ws.push(w.address);
                    }
                }
                let perm_set: AHashSet<EvmAddress> = permanent_ws.iter().copied().collect();

                let mut focused_map: AHashMap<EvmAddress, u64> = AHashMap::new();
                let mut new_sub_seeds: Vec<(EvmAddress, EvmAddress)> = Vec::new();
                for interest in st.panes.values() {
                    if !interest.visible {
                        continue;
                    }
                    match &interest.inspected {
                        Some(DetailTarget::Wallet { address }) => {
                            if top_addrs.contains(address) && !perm_set.contains(address) {
                                focused_map
                                    .entry(*address)
                                    .and_modify(|seq| {
                                        if interest.focus_seq > *seq {
                                            *seq = interest.focus_seq;
                                        }
                                    })
                                    .or_insert(interest.focus_seq);
                            }
                        }
                        Some(DetailTarget::SubAccount { parent, sub }) => {
                            if top_addrs.contains(parent) {
                                if !top_addrs.contains(sub) {
                                    active_sub_addrs.insert(*sub);
                                    new_sub_seeds.push((*parent, *sub));
                                }
                                if !perm_set.contains(sub) {
                                    focused_map
                                        .entry(*sub)
                                        .and_modify(|seq| {
                                            if interest.focus_seq > *seq {
                                                *seq = interest.focus_seq;
                                            }
                                        })
                                        .or_insert(interest.focus_seq);
                                }
                            }
                        }
                        Some(DetailTarget::Bundle(_)) | None => {}
                    }
                }
                for (parent, sub) in new_sub_seeds {
                    st.sub_account_parents.insert(sub, parent);
                    if !st.wallets.contains_key(&sub) {
                        let seed = st
                            .wallets
                            .get(&parent)
                            .and_then(|p| {
                                p.sub_accounts
                                    .iter()
                                    .find(|s| s.sub_account_user == sub)
                                    .map(WalletAccountState::from_sub_account)
                            })
                            .unwrap_or_else(|| WalletAccountState::new(sub));
                        st.wallets.insert(sub, seed);
                        st.wallet_core_revs.entry(sub).or_insert(1);
                        st.wallet_hist_revs.entry(sub).or_insert(1);
                        wallets_bumped = true;
                    }
                }

                st.focus_pending_since_ms
                    .retain(|addr, _| focused_map.contains_key(addr));

                let mut promoted_candidates: Vec<(EvmAddress, u64)> = Vec::new();
                let mut debouncing_candidates: Vec<EvmAddress> = Vec::new();

                for (&addr, &seq) in &focused_map {
                    if prev_temp_or_linger.contains(&addr) || debounce_ms <= 0 {
                        st.focus_pending_since_ms.remove(&addr);
                        promoted_candidates.push((addr, seq));
                    } else {
                        let since = *st.focus_pending_since_ms.entry(addr).or_insert(now_ms);
                        let elapsed = now_ms.saturating_sub(since);
                        if elapsed >= debounce_ms {
                            st.focus_pending_since_ms.remove(&addr);
                            promoted_candidates.push((addr, seq));
                        } else {
                            let rem = debounce_ms - elapsed;
                            next_debounce = Some(match next_debounce {
                                Some(prev) => prev.min(rem),
                                None => rem,
                            });
                            debouncing_candidates.push(addr);
                        }
                    }
                }
                promoted_candidates.sort_by_key(|&(addr, seq)| (Reverse(seq), addr));
                debouncing_candidates.sort();

                let free_after_perm = max_ws.saturating_sub(permanent_ws.len());
                let mut temp_set = AHashSet::new();
                let mut rest_focus_set = AHashSet::new();

                for (addr, _) in promoted_candidates {
                    if temp_focus_ws.len() < free_after_perm {
                        temp_focus_ws.push(addr);
                        temp_set.insert(addr);
                        st.linger_entries.remove(&addr);
                    } else {
                        rest_focused.push(addr);
                        rest_focus_set.insert(addr);
                    }
                }
                for addr in debouncing_candidates {
                    if rest_focus_set.insert(addr) {
                        rest_focused.push(addr);
                    }
                }

                for addr in prev_temp {
                    if perm_set.contains(&addr) || temp_set.contains(&addr) {
                        continue;
                    }
                    let parent_opt = st.sub_account_parents.get(&addr).copied();
                    let still_valid = top_addrs.contains(&addr)
                        || parent_opt.is_some_and(|p| top_addrs.contains(&p));
                    if still_valid && linger_ttl_ms > 0 {
                        st.linger_entries.entry(addr).or_insert(LingerEntry {
                            unfocused_at_ms: now_ms,
                            parent_wallet: parent_opt,
                        });
                    }
                }

                st.linger_entries.retain(|addr, entry| {
                    if perm_set.contains(addr) || temp_set.contains(addr) {
                        return false;
                    }
                    let valid = top_addrs.contains(addr)
                        || entry.parent_wallet.is_some_and(|p| top_addrs.contains(&p));
                    if !valid || linger_ttl_ms <= 0 {
                        return false;
                    }
                    now_ms.saturating_sub(entry.unfocused_at_ms) < linger_ttl_ms
                });

                let mut linger_candidates: Vec<(EvmAddress, LingerEntry)> =
                    st.linger_entries.iter().map(|(&a, &e)| (a, e)).collect();
                linger_candidates
                    .sort_by_key(|&(addr, entry)| (Reverse(entry.unfocused_at_ms), addr));

                let free_after_temp =
                    max_ws.saturating_sub(permanent_ws.len() + temp_focus_ws.len());
                let mut linger_set = AHashSet::new();
                for (idx, (addr, entry)) in linger_candidates.into_iter().enumerate() {
                    if idx < free_after_temp {
                        linger_ws.push(addr);
                        linger_set.insert(addr);
                        if entry.parent_wallet.is_some() && !top_addrs.contains(&addr) {
                            active_sub_addrs.insert(addr);
                        }
                        let rem = linger_ttl_ms - now_ms.saturating_sub(entry.unfocused_at_ms);
                        if rem > 0 {
                            next_linger = Some(match next_linger {
                                Some(prev) => prev.min(rem),
                                None => rem,
                            });
                        }
                    } else {
                        st.linger_entries.remove(&addr);
                    }
                }

                for w in &doc.wallets {
                    if !perm_set.contains(&w.address)
                        && !temp_set.contains(&w.address)
                        && !linger_set.contains(&w.address)
                        && !rest_focus_set.contains(&w.address)
                    {
                        rest_background.push(w.address);
                    }
                }
            } else {
                st.focus_pending_since_ms.clear();
                st.linger_entries.clear();
                for w in &doc.wallets {
                    rest_background.push(w.address);
                }
            }

            let stale_subs: Vec<(EvmAddress, EvmAddress)> = st
                .sub_account_parents
                .iter()
                .filter(|(sub, _)| !top_addrs.contains(*sub) && !active_sub_addrs.contains(*sub))
                .map(|(&sub, &parent)| (sub, parent))
                .collect();
            for (sub, parent) in stale_subs {
                if writeback_sub_account_locked(&mut st, parent, sub) {
                    wallets_bumped = true;
                }
                st.sub_account_parents.remove(&sub);
            }

            st.wallets
                .retain(|addr, _| top_addrs.contains(addr) || active_sub_addrs.contains(addr));
            st.wallet_core_revs
                .retain(|addr, _| top_addrs.contains(addr) || active_sub_addrs.contains(addr));
            st.wallet_hist_revs
                .retain(|addr, _| top_addrs.contains(addr) || active_sub_addrs.contains(addr));

            let active_ws_count = permanent_ws.len() + temp_focus_ws.len() + linger_ws.len();
            let alloc = WsSlotAllocationSnapshot {
                permanent_ws,
                temp_focus_ws,
                linger_ws,
                rest_focused,
                rest_background,
                active_ws_count,
                max_ws_slots: max_ws,
            };
            st.allocation = alloc.clone();
            (
                alloc,
                run_streams,
                next_debounce,
                next_linger,
                wallets_bumped,
            )
        };

        let mut desired_ws = AHashSet::with_capacity(desired_alloc.active_ws_count);
        for &a in &desired_alloc.permanent_ws {
            desired_ws.insert(a);
        }
        for &a in &desired_alloc.temp_focus_ws {
            desired_ws.insert(a);
        }
        for &a in &desired_alloc.linger_ws {
            desired_ws.insert(a);
        }

        let (detached_addrs, newly_attached) = {
            let mut tasks = self.tasks.lock();
            tasks.desired_ws = desired_ws;

            let to_detach: Vec<EvmAddress> = tasks
                .user_bundles
                .keys()
                .copied()
                .filter(|addr| !tasks.desired_ws.contains(addr))
                .collect();
            for &addr in &to_detach {
                if let Some(bundle) = tasks.user_bundles.remove(&addr) {
                    bundle.token.cancel();
                    for h in bundle.handles {
                        h.abort();
                    }
                }
            }
            if !to_detach.is_empty() && !self.config.swap_unsubscribe_grace.is_zero() {
                let fence = tokio::time::Instant::now() + self.config.swap_unsubscribe_grace;
                tasks.earliest_attach_at = Some(match tasks.earliest_attach_at {
                    Some(prev) => prev.max(fence),
                    None => fence,
                });
            }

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

            let has_pending_attach = self.sources.wallet_source.is_some()
                && tasks
                    .desired_ws
                    .iter()
                    .any(|addr| !tasks.user_bundles.contains_key(addr));

            let mut attached_now = Vec::new();
            if has_pending_attach {
                let now_inst = tokio::time::Instant::now();
                if let Some(deadline) = tasks.earliest_attach_at
                    && deadline > now_inst
                {
                    if let Some(old_h) = tasks.pending_attach_handle.take() {
                        old_h.abort();
                    }
                    let coord = Arc::clone(self);
                    let token = self.root_token.child_token();
                    tasks.pending_attach_handle = Some(self.runtime.spawn(async move {
                        tokio::select! {
                            () = token.cancelled() => return,
                            () = tokio::time::sleep_until(deadline) => {}
                        }
                        coord.flush_desired_ws_attachments();
                    }));
                } else {
                    tasks.earliest_attach_at = None;
                    if let Some(old_h) = tasks.pending_attach_handle.take() {
                        old_h.abort();
                    }
                    let missing: Vec<EvmAddress> = tasks
                        .desired_ws
                        .iter()
                        .copied()
                        .filter(|addr| !tasks.user_bundles.contains_key(addr))
                        .collect();
                    for addr in missing {
                        let token = self.root_token.child_token();
                        let handles = self.spawn_user_ws_bundle(addr, token.clone());
                        tasks
                            .user_bundles
                            .insert(addr, UserWsHandle { token, handles });
                        attached_now.push(addr);
                    }
                }
            } else if let Some(old_h) = tasks.pending_attach_handle.take() {
                old_h.abort();
            }

            if let Some(old_h) = tasks.debounce_wakeup_handle.take() {
                old_h.abort();
            }
            if let Some(delay_ms) = next_debounce_ms {
                let coord = Arc::clone(self);
                let token = self.root_token.child_token();
                let dur = Duration::from_millis(delay_ms.max(1) as u64);
                tasks.debounce_wakeup_handle = Some(self.runtime.spawn(async move {
                    tokio::select! {
                        () = token.cancelled() => return,
                        () = tokio::time::sleep(dur) => {}
                    }
                    coord.reconcile_slots();
                }));
            }

            if let Some(old_h) = tasks.linger_wakeup_handle.take() {
                old_h.abort();
            }
            if let Some(delay_ms) = next_linger_ms {
                let coord = Arc::clone(self);
                let token = self.root_token.child_token();
                let dur = Duration::from_millis(delay_ms.max(1) as u64);
                tasks.linger_wakeup_handle = Some(self.runtime.spawn(async move {
                    tokio::select! {
                        () = token.cancelled() => return,
                        () = tokio::time::sleep(dur) => {}
                    }
                    coord.reconcile_slots();
                }));
            }

            (to_detach, attached_now)
        };

        if !detached_addrs.is_empty() {
            let mut st = self.state.write();
            for addr in detached_addrs {
                if let Some(hist) = st.wallet_histories.get_mut(&addr) {
                    hist.mark_ws_disconnected();
                }
            }
        }

        if !newly_attached.is_empty() {
            self.trigger_ws_promotion_right_tail_catchup(&newly_attached);
        }

        if wallets_bumped {
            self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        }
        self.slots_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }

    fn flush_desired_ws_attachments(self: &Arc<Self>) {
        if self.shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        let attached_now = {
            let mut tasks = self.tasks.lock();
            let now_inst = tokio::time::Instant::now();
            if let Some(deadline) = tasks.earliest_attach_at
                && deadline > now_inst
            {
                return;
            }
            tasks.earliest_attach_at = None;
            tasks.pending_attach_handle = None;
            let missing: Vec<EvmAddress> = tasks
                .desired_ws
                .iter()
                .copied()
                .filter(|addr| !tasks.user_bundles.contains_key(addr))
                .collect();
            let mut attached = Vec::with_capacity(missing.len());
            for addr in missing {
                let token = self.root_token.child_token();
                let handles = self.spawn_user_ws_bundle(addr, token.clone());
                tasks
                    .user_bundles
                    .insert(addr, UserWsHandle { token, handles });
                attached.push(addr);
            }
            attached
        };
        if !attached_now.is_empty() {
            self.trigger_ws_promotion_right_tail_catchup(&attached_now);
            self.slots_gen.fetch_add(1, Ordering::AcqRel);
            self.wake_all();
        }
    }

    fn trigger_ws_promotion_right_tail_catchup(self: &Arc<Self>, attached: &[EvmAddress]) {
        if !self.is_venue_loaded() || self.sources.wallet_source.is_none() {
            return;
        }
        let ws_connected_at_ms = self.clock.now_ms();
        let mut jobs: Vec<(EvmAddress, HistoryTableKind, i64)> = Vec::new();
        {
            let st = self.state.read();
            for &addr in attached {
                if let Some(hist) = st.wallet_histories.get(&addr) {
                    for table in HistoryTableKind::ALL {
                        let wm = hist.watermark(table);
                        if let Some(prev_end) = wm.covered_end_ms
                            && !wm.ws_continuous
                        {
                            jobs.push((addr, table, prev_end));
                        }
                    }
                }
            }
        }
        for (addr, table, prev_end) in jobs {
            let coord = Arc::clone(self);
            let token = self.root_token.child_token();
            self.runtime.spawn(async move {
                coord
                    .catch_up_right_tail(addr, table, prev_end, ws_connected_at_ms, token)
                    .await;
            });
        }
    }

    fn schedule_pane_hydration(self: &Arc<Self>, pane_id: PaneInterestId, interest: &PaneInterest) {
        if self.shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        if !interest.visible || !self.is_venue_loaded() {
            self.prune_pane_history_waiters(pane_id, &AHashSet::new());
            return;
        }
        let Some(target) = &interest.inspected else {
            self.prune_pane_history_waiters(pane_id, &AHashSet::new());
            return;
        };

        let book_snap = self.address_book.snapshot();
        let doc = &book_snap.document;
        let now_ms = self.clock.now_ms();
        let tier2_ttl_ms = self.config.tier2_refresh_interval.as_millis() as i64;
        let tab_tier2_ttl_ms = self.config.tab_tier2_refresh_interval.as_millis() as i64;
        let focused_poll_ms = self.config.focused_rest_poll_interval.as_millis() as i64;

        let target_addrs = {
            let st = self.state.read();
            resolve_target_addrs_from_state(target, doc, &st)
        };

        let mut needed_tier1: Vec<EvmAddress> = Vec::new();
        let mut needed_core_tier2: Vec<EvmAddress> = Vec::new();
        let mut needed_orders_tier2: Vec<EvmAddress> = Vec::new();
        let mut needed_analytics_tier2: Vec<EvmAddress> = Vec::new();
        let mut needed_history_keys: AHashSet<(EvmAddress, HistoryTableKind)> = AHashSet::new();

        {
            let st = self.state.read();
            for &addr in &target_addrs {
                let is_ws = st.is_addr_ws_active(addr);
                let last_sync = st.wallets.get(&addr).and_then(|w| w.last_sync_ms);
                let tier1_stale =
                    last_sync.is_none_or(|ts| now_ms.saturating_sub(ts) >= focused_poll_ms);
                if (!is_ws && tier1_stale) || last_sync.is_none() {
                    needed_tier1.push(addr);
                }

                let core_stale = st
                    .core_tier2_fetched_ms
                    .get(&addr)
                    .is_none_or(|&ts| now_ms.saturating_sub(ts) >= tier2_ttl_ms);
                if core_stale {
                    needed_core_tier2.push(addr);
                }

                if interest.needs_tab_tier2_orders() {
                    let orders_stale = st
                        .tab_tier2_orders_fetched_ms
                        .get(&addr)
                        .is_none_or(|&ts| now_ms.saturating_sub(ts) >= tab_tier2_ttl_ms);
                    if orders_stale {
                        needed_orders_tier2.push(addr);
                    }
                }

                if interest.needs_tab_tier2_analytics() {
                    let analytics_stale = st
                        .tab_tier2_analytics_fetched_ms
                        .get(&addr)
                        .is_none_or(|&ts| now_ms.saturating_sub(ts) >= tab_tier2_ttl_ms);
                    if analytics_stale {
                        needed_analytics_tier2.push(addr);
                    }
                }

                if interest.needs_history() {
                    if interest.active_tab == DomainTab::Orders {
                        needed_history_keys.insert((addr, HistoryTableKind::Fills));
                    } else {
                        for table in HistoryTableKind::ALL {
                            needed_history_keys.insert((addr, table));
                        }
                    }
                }
            }
        }

        self.prune_pane_history_waiters(pane_id, &needed_history_keys);

        if self.sources.wallet_source.is_none() {
            return;
        }

        for addr in needed_tier1 {
            let coord = Arc::clone(self);
            self.runtime.spawn(async move {
                coord.fetch_wallet_tier1(addr).await;
            });
        }
        for addr in needed_core_tier2 {
            let coord = Arc::clone(self);
            self.runtime.spawn(async move {
                coord.fetch_wallet_core_tier2(addr).await;
            });
        }
        for addr in needed_orders_tier2 {
            let coord = Arc::clone(self);
            self.runtime.spawn(async move {
                coord.fetch_wallet_orders_history_tier2(addr).await;
            });
        }
        for addr in needed_analytics_tier2 {
            let coord = Arc::clone(self);
            self.runtime.spawn(async move {
                coord.fetch_wallet_analytics_tier2(addr).await;
            });
        }

        for &(addr, table) in &needed_history_keys {
            self.enqueue_singleflight_history(pane_id, addr, table, interest.history_window);
        }
    }

    fn prune_pane_history_waiters(
        &self,
        pane_id: PaneInterestId,
        keep: &AHashSet<(EvmAddress, HistoryTableKind)>,
    ) {
        let mut tasks = self.tasks.lock();
        let mut to_cancel = Vec::new();
        for (&key, entry) in &mut tasks.history_inflight {
            if !keep.contains(&key) {
                entry.waiters.remove(&pane_id);
                if entry.waiters.is_empty() {
                    to_cancel.push(key);
                }
            }
        }
        for key in to_cancel {
            if let Some(entry) = tasks.history_inflight.remove(&key) {
                entry.token.cancel();
                entry.handle.abort();
            }
        }
    }

    fn enqueue_singleflight_history(
        self: &Arc<Self>,
        pane_id: PaneInterestId,
        address: EvmAddress,
        table: HistoryTableKind,
        window: HistoryWindow,
    ) {
        let now_ms = self.clock.now_ms();
        let target_start_ms = clamped_target_start_ms(now_ms, window);
        let needs_work = {
            let st = self.state.read();
            let wm = st
                .wallet_histories
                .get(&address)
                .map(|h| *h.watermark(table))
                .unwrap_or_default();
            let need_left = !wm.satisfies_start(target_start_ms);
            let need_right = wm
                .covered_end_ms
                .is_some_and(|e| !wm.ws_continuous && e < now_ms);
            need_left || need_right
        };
        if !needs_work {
            return;
        }

        let key = (address, table);
        let mut tasks = self.tasks.lock();
        let mut inherited_waiters = AHashSet::new();
        if let Some(existing) = tasks.history_inflight.get_mut(&key) {
            if existing.target_start_ms <= target_start_ms {
                existing.waiters.insert(pane_id);
                return;
            }
            if let Some(old) = tasks.history_inflight.remove(&key) {
                inherited_waiters = old.waiters;
                old.token.cancel();
                old.handle.abort();
            }
        }
        inherited_waiters.insert(pane_id);
        tasks.next_inflight_id = tasks.next_inflight_id.saturating_add(1);
        let task_id = tasks.next_inflight_id;
        let token = self.root_token.child_token();
        let child = token.clone();
        let coord = Arc::clone(self);
        let handle = self.runtime.spawn(async move {
            let _ = coord
                .ensure_history_table_inner(address, table, window, child)
                .await;
            let mut t = coord.tasks.lock();
            if t.history_inflight
                .get(&key)
                .is_some_and(|e| e.id == task_id)
            {
                t.history_inflight.remove(&key);
            }
        });
        tasks.history_inflight.insert(
            key,
            HistoryInflightTask {
                id: task_id,
                token,
                waiters: inherited_waiters,
                target_start_ms,
                handle,
            },
        );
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
            let _permit = self.tier1_semaphore.acquire().await.ok()?;
            Some(src.perpetual_state(core_perp, address).await)
        };
        let spot_fut = async {
            let _permit = self.tier1_semaphore.acquire().await.ok()?;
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
                        entry.sub_writeback_ts = entry.sub_writeback_ts.max(now_ms);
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
                        entry.sub_writeback_ts = entry.sub_writeback_ts.max(now_ms);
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

    pub async fn fetch_wallet_core_tier2(self: &Arc<Self>, address: EvmAddress) {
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
            fees_res,
        ) = futures::join!(
            self.run_bulk(src.open_orders(routes.clone(), address)),
            self.run_bulk(src.user_vault_equities(routes.clone(), address)),
            self.run_bulk(src.user_abstraction(core_perp.clone(), address)),
            self.run_bulk(src.delegator_summary(core_perp.clone(), address)),
            self.run_bulk(src.delegations(core_perp.clone(), address)),
            self.run_bulk(src.delegator_rewards(core_perp.clone(), address)),
            self.run_bulk(src.sub_accounts(routes, address)),
            self.run_bulk(src.user_fees(core_perp.clone(), address)),
        );

        let now_ms = self.clock.now_ms();
        let need_borrow_lend = {
            let mut st = self.state.write();
            st.core_tier2_fetched_ms.insert(address, now_ms);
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
            let need_bl = matches!(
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

            record_endpoint(&mut entry.faults, EndpointKind::UserFees, &fees_res, now_ms);
            if let Ok(fees) = fees_res {
                entry.fees = Some(fees);
            }

            entry.last_sync_ms = Some(now_ms);
            st.bump_wallet_both_revs(address);
            need_bl
        };

        if need_borrow_lend {
            let bl_res = self
                .run_bulk(src.borrow_lend_user_state(core_perp, address))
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

        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }

    pub async fn fetch_wallet_orders_history_tier2(self: &Arc<Self>, address: EvmAddress) {
        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        if !self.is_venue_loaded() {
            return;
        }
        let routes = self.hl_routes();
        let (hist_orders_res, twap_slices_res) = futures::join!(
            self.run_bulk(src.historical_orders(routes.clone(), address)),
            self.run_bulk(src.user_twap_slice_fills(routes, address)),
        );
        let now_ms = self.clock.now_ms();
        let book_snap = self.address_book.snapshot();
        {
            let mut st = self.state.write();
            st.tab_tier2_orders_fetched_ms.insert(address, now_ms);
            let entry = st
                .wallets
                .entry(address)
                .or_insert_with(|| WalletAccountState::new(address));
            record_endpoint(
                &mut entry.faults,
                EndpointKind::HistoricalOrders,
                &hist_orders_res,
                now_ms,
            );
            record_endpoint(
                &mut entry.faults,
                EndpointKind::TwapSliceFills,
                &twap_slices_res,
                now_ms,
            );
            if let Ok(slices) = twap_slices_res {
                entry.twap_slice_fills = slices;
            }
            if let Ok(page) = hist_orders_res {
                let hist = st.touch_history_mut(address, &book_snap.document);
                hist.historical_orders = page.items;
            }
            st.bump_wallet_both_revs(address);
        }
        self.wallets_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();
    }

    pub async fn fetch_wallet_analytics_tier2(self: &Arc<Self>, address: EvmAddress) {
        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        if !self.is_venue_loaded() {
            return;
        }
        let routes = self.hl_routes();
        let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let (portfolio_res, role_res) = futures::join!(
            self.run_bulk(src.user_portfolio(routes, address)),
            self.run_bulk(src.user_role(core_perp, address)),
        );
        let now_ms = self.clock.now_ms();
        let vault_addrs = {
            let mut st = self.state.write();
            st.tab_tier2_analytics_fetched_ms.insert(address, now_ms);
            let entry = st
                .wallets
                .entry(address)
                .or_insert_with(|| WalletAccountState::new(address));
            record_endpoint(
                &mut entry.faults,
                EndpointKind::Portfolio,
                &portfolio_res,
                now_ms,
            );
            if let Ok(port) = portfolio_res {
                entry.portfolio = Some(port);
            }
            record_endpoint(&mut entry.faults, EndpointKind::UserRole, &role_res, now_ms);
            if let Ok(role) = role_res {
                entry.role = Some(role);
            }
            let vaults: Vec<EvmAddress> = entry
                .vault_equities
                .iter()
                .map(|v| v.vault_address)
                .collect();
            st.bump_wallet_both_revs(address);
            vaults
        };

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

    pub async fn fetch_wallet_tier2(self: &Arc<Self>, address: EvmAddress) {
        self.fetch_wallet_core_tier2(address).await;
        futures::join!(
            self.fetch_wallet_orders_history_tier2(address),
            self.fetch_wallet_analytics_tier2(address),
        );
    }

    pub async fn ensure_history_window(
        self: &Arc<Self>,
        address: EvmAddress,
        window: HistoryWindow,
    ) -> bool {
        let token = self.root_token.child_token();
        let (a, b, c) = futures::join!(
            self.ensure_history_table_inner(
                address,
                HistoryTableKind::Fills,
                window,
                token.clone()
            ),
            self.ensure_history_table_inner(
                address,
                HistoryTableKind::Funding,
                window,
                token.clone()
            ),
            self.ensure_history_table_inner(address, HistoryTableKind::Ledger, window, token),
        );
        a || b || c
    }

    pub async fn ensure_history_table_once(
        self: &Arc<Self>,
        address: EvmAddress,
        table: HistoryTableKind,
        window: HistoryWindow,
    ) -> bool {
        let token = self.root_token.child_token();
        self.ensure_history_table_inner(address, table, window, token)
            .await
    }

    async fn ensure_history_table_inner(
        self: &Arc<Self>,
        address: EvmAddress,
        table: HistoryTableKind,
        window: HistoryWindow,
        cancel: CancellationToken,
    ) -> bool {
        if self.sources.wallet_source.is_none() || !self.is_venue_loaded() {
            return false;
        }
        let now_ms = self.clock.now_ms();
        let target_start_ms = clamped_target_start_ms(now_ms, window);

        let (initial_wm, is_ws_active) = {
            let st = self.state.read();
            let wm = st
                .wallet_histories
                .get(&address)
                .map(|h| *h.watermark(table))
                .unwrap_or_default();
            (wm, st.is_addr_ws_active(address))
        };

        let mut fetched_any = false;

        if let Some(prev_end) = initial_wm.covered_end_ms
            && !initial_wm.ws_continuous
            && prev_end < now_ms
            && self
                .catch_up_right_tail(address, table, prev_end, now_ms, cancel.clone())
                .await
        {
            fetched_any = true;
        }

        if cancel.is_cancelled() || self.shutdown_flag.load(Ordering::Acquire) {
            return fetched_any;
        }

        let current_wm = {
            let st = self.state.read();
            st.wallet_histories
                .get(&address)
                .map(|h| *h.watermark(table))
                .unwrap_or_default()
        };

        if current_wm.satisfies_start(target_start_ms) {
            if is_ws_active && !current_wm.ws_continuous && current_wm.covered_end_ms.is_some() {
                let mut st = self.state.write();
                if let Some(h) = st.wallet_histories.get_mut(&address) {
                    h.watermark_mut(table).ws_continuous = true;
                }
            }
            return fetched_any;
        }

        let mut cursor_right = current_wm.covered_start_ms.unwrap_or(now_ms);
        if cursor_right <= target_start_ms {
            return fetched_any;
        }
        let mut chunk_span =
            INITIAL_HISTORY_CHUNK_MS.min(cursor_right.saturating_sub(target_start_ms).max(1));

        while cursor_right > target_start_ms {
            if cancel.is_cancelled() || self.shutdown_flag.load(Ordering::Acquire) {
                break;
            }
            let at_cap = {
                let st = self.state.read();
                st.wallet_histories.get(&address).is_some_and(|h| {
                    h.watermark(table).exhausted_left
                        || h.table_len(table) >= MAX_SESSION_HISTORY_ITEMS
                })
            };
            if at_cap {
                let mut st = self.state.write();
                if let Some(h) = st.wallet_histories.get_mut(&address) {
                    h.watermark_mut(table).exhausted_left = true;
                }
                break;
            }

            let chunk_left = cursor_right.saturating_sub(chunk_span).max(target_start_ms);
            let span = cursor_right.saturating_sub(chunk_left);
            fetched_any = true;
            let res = self
                .fetch_history_chunk(address, table, chunk_left, cursor_right)
                .await;
            if cancel.is_cancelled() || self.shutdown_flag.load(Ordering::Acquire) {
                break;
            }

            let book_snap = self.address_book.snapshot();
            let now_merge_ms = self.clock.now_ms();
            match res {
                Err(err) => {
                    let mut st = self.state.write();
                    let entry = st
                        .wallets
                        .entry(address)
                        .or_insert_with(|| WalletAccountState::new(address));
                    entry.faults.set_failed(
                        table.endpoint_kind(),
                        err.to_string(),
                        now_merge_ms,
                        err.is_retryable(),
                    );
                    st.bump_wallet_both_revs(address);
                    drop(st);
                    self.wallets_gen.fetch_add(1, Ordering::AcqRel);
                    self.wake_all();
                    break;
                }
                Ok(chunk) => {
                    let item_count = chunk.len();
                    let truncated = chunk.truncated;
                    if truncated && span > MIN_HISTORY_CHUNK_MS {
                        chunk_span = (span / 2).max(MIN_HISTORY_CHUNK_MS);
                        continue;
                    }
                    let exhausted_after = {
                        let mut st = self.state.write();
                        let ws_active_now = st.is_addr_ws_active(address);
                        if let Some(entry) = st.wallets.get_mut(&address) {
                            entry.faults.set_fresh(table.endpoint_kind(), now_merge_ms);
                        }
                        let hist = st.touch_history_mut(address, &book_snap.document);
                        chunk.merge_into(hist, now_merge_ms);
                        let wm = hist.watermark_mut(table);
                        wm.covered_end_ms = Some(match wm.covered_end_ms {
                            Some(prev) => prev.max(cursor_right),
                            None => cursor_right,
                        });
                        if truncated {
                            wm.covered_start_ms = Some(match wm.covered_start_ms {
                                Some(prev) => prev.min(chunk_left),
                                None => chunk_left,
                            });
                            wm.exhausted_left = true;
                        } else if !wm.exhausted_left {
                            wm.covered_start_ms = Some(match wm.covered_start_ms {
                                Some(prev) => prev.min(chunk_left),
                                None => chunk_left,
                            });
                        }
                        if ws_active_now && wm.covered_end_ms.is_some_and(|e| e >= now_ms) {
                            wm.ws_continuous = true;
                        }
                        let exhausted =
                            wm.exhausted_left || hist.table_len(table) >= MAX_SESSION_HISTORY_ITEMS;
                        if exhausted {
                            hist.watermark_mut(table).exhausted_left = true;
                        }
                        st.bump_wallet_hist_rev(address);
                        exhausted
                    };
                    self.wallets_gen.fetch_add(1, Ordering::AcqRel);
                    self.wake_all();

                    if exhausted_after {
                        break;
                    }
                    cursor_right = chunk_left;
                    if item_count < SPARSE_CHUNK_THRESHOLD {
                        chunk_span = chunk_span.saturating_mul(2).min(MAX_HISTORY_CHUNK_MS);
                    }
                }
            }
        }

        fetched_any
    }

    async fn catch_up_right_tail(
        self: &Arc<Self>,
        address: EvmAddress,
        table: HistoryTableKind,
        prev_end_ms: i64,
        target_end_ms: i64,
        cancel: CancellationToken,
    ) -> bool {
        if self.sources.wallet_source.is_none() || !self.is_venue_loaded() {
            return false;
        }
        let cutoff = target_end_ms.saturating_sub(MAX_HISTORY_WINDOW_MS).max(0);
        let start_ms = prev_end_ms
            .saturating_sub(RIGHT_TAIL_OVERLAP_MS)
            .max(cutoff)
            .max(0);
        if start_ms > target_end_ms {
            return false;
        }
        let mut cursor_right = target_end_ms;
        let mut chunk_span = (cursor_right.saturating_sub(start_ms)).max(1);
        let mut all_ok = true;
        let mut fetched_any = false;

        while cursor_right > start_ms || (!fetched_any && cursor_right == start_ms) {
            if cancel.is_cancelled() || self.shutdown_flag.load(Ordering::Acquire) {
                all_ok = false;
                break;
            }
            let chunk_left = cursor_right.saturating_sub(chunk_span).max(start_ms);
            let span = cursor_right.saturating_sub(chunk_left);
            fetched_any = true;
            let res = self
                .fetch_history_chunk(address, table, chunk_left, cursor_right)
                .await;
            if cancel.is_cancelled() || self.shutdown_flag.load(Ordering::Acquire) {
                all_ok = false;
                break;
            }
            let book_snap = self.address_book.snapshot();
            let now_ms = self.clock.now_ms();
            match res {
                Err(err) => {
                    all_ok = false;
                    let mut st = self.state.write();
                    if let Some(entry) = st.wallets.get_mut(&address) {
                        entry.faults.set_failed(
                            table.endpoint_kind(),
                            err.to_string(),
                            now_ms,
                            err.is_retryable(),
                        );
                        st.bump_wallet_both_revs(address);
                    }
                    drop(st);
                    self.wallets_gen.fetch_add(1, Ordering::AcqRel);
                    self.wake_all();
                    break;
                }
                Ok(chunk) => {
                    if chunk.truncated && span > MIN_HISTORY_CHUNK_MS {
                        chunk_span = (span / 2).max(MIN_HISTORY_CHUNK_MS);
                        continue;
                    }
                    let truncated = chunk.truncated;
                    {
                        let mut st = self.state.write();
                        if let Some(entry) = st.wallets.get_mut(&address) {
                            entry.faults.set_fresh(table.endpoint_kind(), now_ms);
                        }
                        let hist = st.touch_history_mut(address, &book_snap.document);
                        chunk.merge_into(hist, now_ms);
                        let wm = hist.watermark_mut(table);
                        wm.covered_end_ms = Some(match wm.covered_end_ms {
                            Some(prev) => prev.max(cursor_right),
                            None => cursor_right,
                        });
                        st.bump_wallet_hist_rev(address);
                    }
                    self.wallets_gen.fetch_add(1, Ordering::AcqRel);
                    self.wake_all();
                    if truncated || chunk_left <= start_ms {
                        break;
                    }
                    cursor_right = chunk_left;
                }
            }
        }

        if all_ok {
            let mut st = self.state.write();
            let ws_active = st.is_addr_ws_active(address);
            if let Some(hist) = st.wallet_histories.get_mut(&address) {
                let wm = hist.watermark_mut(table);
                wm.covered_end_ms = Some(match wm.covered_end_ms {
                    Some(prev) => prev.max(target_end_ms),
                    None => target_end_ms,
                });
                if ws_active {
                    wm.ws_continuous = true;
                }
            }
        }
        fetched_any
    }

    async fn fetch_history_chunk(
        &self,
        address: EvmAddress,
        table: HistoryTableKind,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<HistoryChunkPayload, MarketError> {
        let Some(src) = self.sources.wallet_source.clone() else {
            return Err(MarketError::ServiceClosed);
        };
        let routes = self.hl_routes();
        let start = UnixMillis::new(start_ms.max(0)).unwrap_or(UnixMillis::ZERO);
        let end = UnixMillis::new(end_ms.max(0)).unwrap_or(UnixMillis::ZERO);
        match table {
            HistoryTableKind::Fills => {
                let page = self
                    .run_bulk(src.user_fills_by_time(routes, address, start, end))
                    .await?;
                Ok(HistoryChunkPayload {
                    data: HistoryChunkData::Fills(page.items),
                    truncated: page.truncated,
                })
            }
            HistoryTableKind::Funding => {
                let page = self
                    .run_bulk(src.user_funding(routes, address, start, end))
                    .await?;
                Ok(HistoryChunkPayload {
                    data: HistoryChunkData::Funding(page.items),
                    truncated: page.truncated,
                })
            }
            HistoryTableKind::Ledger => {
                let page = self
                    .run_bulk(src.user_ledger(routes, address, start, Some(end)))
                    .await?;
                Ok(HistoryChunkPayload {
                    data: HistoryChunkData::Ledger(page.items),
                    truncated: page.truncated,
                })
            }
        }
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
            .run_bulk(src.user_role(core_perp, address))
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
            if let Ok(snaps) = self.run_bulk(market.all_perp_snapshots(route)).await {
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

    pub fn retry_target(self: &Arc<Self>, target: &DetailTarget) {
        if !self.is_venue_loaded() {
            return;
        }
        let book_snap = self.address_book.snapshot();
        let addrs = {
            let st = self.state.read();
            resolve_target_addrs_from_state(target, &book_snap.document, &st)
        };
        for addr in addrs {
            self.retry_wallet(addr);
        }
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
        if let Some(h) = tasks.pending_attach_handle.take() {
            h.abort();
        }
        if let Some(h) = tasks.debounce_wakeup_handle.take() {
            h.abort();
        }
        if let Some(h) = tasks.linger_wakeup_handle.take() {
            h.abort();
        }
        for (_, inflight) in tasks.history_inflight.drain() {
            inflight.token.cancel();
            inflight.handle.abort();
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
            .run_bulk(src.vault_details(core_perp, vault_address))
            .await
            .ok()?;
        self.state
            .write()
            .vault_details_cache
            .insert(vault_address, (now_ms, res.clone()));
        res
    }

    async fn run_bulk<T>(
        &self,
        fut: impl std::future::Future<Output = Result<T, MarketError>>,
    ) -> Result<T, MarketError> {
        let _permit = self
            .bulk_semaphore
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
        let mut last_membership_gen = self.address_book.membership_gen();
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
                        let next_mgen = coord_book.address_book.membership_gen();
                        if next_mgen != last_membership_gen {
                            last_membership_gen = next_mgen;
                            coord_book.reconcile_slots();
                        }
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
                            {
                                let mut st = self.state.write();
                                st.ws_stream_health.insert(address, health);
                                if matches!(s, StreamState::Closed(_) | StreamState::Reconnecting { .. })
                                    && let Some(hist) = st.wallet_histories.get_mut(&address)
                                {
                                    hist.mark_ws_disconnected();
                                }
                            }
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
        let book_snap = self.address_book.snapshot();
        let mut feed_changed = false;
        {
            let mut st = self.state.write();
            st.ws_stream_health.insert(address, StreamHealth::Connected);
            let mut new_events: Vec<ActivityEvent> = Vec::new();
            let was_fresh = {
                let entry = st
                    .wallets
                    .entry(address)
                    .or_insert_with(|| WalletAccountState::new(address));
                let fresh = entry.faults.status(kind).is_fresh();
                entry.faults.set_fresh(kind, now_ms);
                entry.last_sync_ms = Some(now_ms);
                fresh
            };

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
                    if let Some(entry) = st.wallets.get_mut(&address) {
                        entry.perp_state = Some(*state);
                        entry.sub_writeback_ts = entry.sub_writeback_ts.max(now_ms);
                    }
                }
                HyperliquidWalletUpdate::SpotState { state, .. } => {
                    if let Some(entry) = st.wallets.get_mut(&address) {
                        entry.spot_state = Some(*state);
                        entry.sub_writeback_ts = entry.sub_writeback_ts.max(now_ms);
                    }
                }
                HyperliquidWalletUpdate::OpenOrders {
                    dex,
                    is_snapshot,
                    orders,
                    ..
                } => {
                    if let Some(entry) = st.wallets.get_mut(&address) {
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
                }
                HyperliquidWalletUpdate::UserFills { is_snapshot, fills } => {
                    if !is_snapshot {
                        for fill in &fills {
                            new_events.push(activity_from_fill(fill));
                        }
                    }
                    let hist = st.touch_history_mut(address, &book_snap.document);
                    hist.merge_fills(fills, now_ms);
                    hist.fills_wm.covered_end_ms = Some(match hist.fills_wm.covered_end_ms {
                        Some(prev) => prev.max(now_ms),
                        None => now_ms,
                    });
                }
                HyperliquidWalletUpdate::UserLedger {
                    is_snapshot,
                    events,
                } => {
                    if !is_snapshot {
                        for ev in &events {
                            new_events.push(activity_from_ledger(ev));
                        }
                    }
                    let hist = st.touch_history_mut(address, &book_snap.document);
                    hist.merge_ledger(events, now_ms);
                    hist.ledger_wm.covered_end_ms = Some(match hist.ledger_wm.covered_end_ms {
                        Some(prev) => prev.max(now_ms),
                        None => now_ms,
                    });
                }
                HyperliquidWalletUpdate::UserFundings { events, .. } => {
                    let hist = st.touch_history_mut(address, &book_snap.document);
                    hist.merge_funding(events, now_ms);
                    hist.funding_wm.covered_end_ms = Some(match hist.funding_wm.covered_end_ms {
                        Some(prev) => prev.max(now_ms),
                        None => now_ms,
                    });
                }
                HyperliquidWalletUpdate::UserTwapSliceFills { is_snapshot, fills } => {
                    if let Some(entry) = st.wallets.get_mut(&address) {
                        if is_snapshot {
                            entry.twap_slice_fills = fills;
                        } else {
                            entry.twap_slice_fills.extend(fills);
                        }
                    }
                }
                HyperliquidWalletUpdate::TwapStates { dex, states, .. } => {
                    if let Some(entry) = st.wallets.get_mut(&address) {
                        if let Some(d) = dex {
                            entry.twap_states.retain(|t| t.dex.as_ref() != Some(&d));
                        } else {
                            entry.twap_states.clear();
                        }
                        entry.twap_states.extend(states);
                    }
                }
                HyperliquidWalletUpdate::UserTwapHistory {
                    is_snapshot,
                    history,
                } => {
                    if let Some(entry) = st.wallets.get_mut(&address) {
                        if is_snapshot {
                            entry.twap_history = history;
                        } else {
                            for h in history {
                                new_events.push(activity_from_twap_history(&h));
                                entry.twap_history.push(h);
                            }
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
        let now_ms = self.clock.now_ms();
        let prev_end_ms = {
            let mut st = self.state.write();
            st.gap_resync_count = st.gap_resync_count.saturating_add(1);
            st.ws_stream_health
                .insert(address, StreamHealth::Reconnecting);
            if let Some(hist) = st.wallet_histories.get_mut(&address) {
                match kind {
                    EndpointKind::Fills => {
                        hist.fills_wm.ws_continuous = false;
                        hist.fills_wm.covered_end_ms
                    }
                    EndpointKind::Funding => {
                        hist.funding_wm.ws_continuous = false;
                        hist.funding_wm.covered_end_ms
                    }
                    EndpointKind::Ledger => {
                        hist.ledger_wm.ws_continuous = false;
                        hist.ledger_wm.covered_end_ms
                    }
                    _ => None,
                }
            } else {
                None
            }
        };
        self.slots_gen.fetch_add(1, Ordering::AcqRel);
        self.wake_all();

        let Some(src) = self.sources.wallet_source.clone() else {
            return;
        };
        let routes = self.hl_routes();
        let fallback_start = now_ms
            .saturating_sub(HistoryWindow::D7.duration_ms())
            .max(0);
        let token = self.root_token.child_token();

        match kind {
            EndpointKind::Clearinghouse | EndpointKind::SpotState => {
                self.fetch_wallet_tier1(address).await;
            }
            EndpointKind::OpenOrders => {
                let res = self.run_bulk(src.open_orders(routes, address)).await;
                let mut st = self.state.write();
                if let Some(w) = st.wallets.get_mut(&address) {
                    record_endpoint(&mut w.faults, EndpointKind::OpenOrders, &res, now_ms);
                    if let Ok(orders) = res {
                        w.open_orders = orders;
                    }
                }
            }
            EndpointKind::Fills => {
                let _ = self
                    .catch_up_right_tail(
                        address,
                        HistoryTableKind::Fills,
                        prev_end_ms.unwrap_or(fallback_start),
                        now_ms,
                        token,
                    )
                    .await;
            }
            EndpointKind::Ledger => {
                let _ = self
                    .catch_up_right_tail(
                        address,
                        HistoryTableKind::Ledger,
                        prev_end_ms.unwrap_or(fallback_start),
                        now_ms,
                        token,
                    )
                    .await;
            }
            EndpointKind::Funding => {
                let _ = self
                    .catch_up_right_tail(
                        address,
                        HistoryTableKind::Funding,
                        prev_end_ms.unwrap_or(fallback_start),
                        now_ms,
                        token,
                    )
                    .await;
            }
            EndpointKind::TwapSliceFills => {
                let res = self
                    .run_bulk(src.user_twap_slice_fills(routes, address))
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

enum HistoryChunkData {
    Fills(Vec<HyperliquidUserFill>),
    Funding(Vec<market_model::hyperliquid::HyperliquidFundingEvent>),
    Ledger(Vec<HyperliquidLedgerEvent>),
}

struct HistoryChunkPayload {
    data: HistoryChunkData,
    truncated: bool,
}

impl HistoryChunkPayload {
    fn len(&self) -> usize {
        match &self.data {
            HistoryChunkData::Fills(v) => v.len(),
            HistoryChunkData::Funding(v) => v.len(),
            HistoryChunkData::Ledger(v) => v.len(),
        }
    }

    fn merge_into(self, hist: &mut WalletHistoryState, now_ms: i64) -> bool {
        match self.data {
            HistoryChunkData::Fills(v) => hist.merge_fills(v, now_ms),
            HistoryChunkData::Funding(v) => hist.merge_funding(v, now_ms),
            HistoryChunkData::Ledger(v) => hist.merge_ledger(v, now_ms),
        }
    }
}

fn clamped_target_start_ms(now_ms: i64, window: HistoryWindow) -> i64 {
    let clamped_dur = window.duration_ms().min(MAX_HISTORY_WINDOW_MS);
    now_ms.saturating_sub(clamped_dur).max(0)
}

fn resolve_target_addrs_from_state(
    target: &DetailTarget,
    doc: &AddressBookDocument,
    st: &CoordinatorState,
) -> Vec<EvmAddress> {
    let mut seen = AHashSet::new();
    let mut out = Vec::new();
    match target {
        DetailTarget::Bundle(bid) => {
            if let Some(bundle) = doc.bundle(bid) {
                for &member in &bundle.members {
                    if seen.insert(member) {
                        out.push(member);
                    }
                    if bundle.include_sub_accounts
                        && let Some(w) = st.wallets.get(&member)
                    {
                        for sub in &w.sub_accounts {
                            if seen.insert(sub.sub_account_user) {
                                out.push(sub.sub_account_user);
                            }
                        }
                    }
                }
            }
        }
        DetailTarget::Wallet { address } => {
            out.push(*address);
        }
        DetailTarget::SubAccount { sub, .. } => {
            out.push(*sub);
        }
    }
    out
}

fn collect_pinned_history_addrs(
    st: &CoordinatorState,
    doc: &AddressBookDocument,
    protect: Option<EvmAddress>,
) -> AHashSet<EvmAddress> {
    let mut pinned = AHashSet::new();
    if let Some(a) = protect {
        pinned.insert(a);
    }
    for interest in st.panes.values() {
        if let Some(target) = &interest.inspected {
            for addr in resolve_target_addrs_from_state(target, doc, st) {
                pinned.insert(addr);
            }
        }
    }
    pinned
}

fn writeback_sub_account_locked(
    st: &mut CoordinatorState,
    parent: EvmAddress,
    sub_addr: EvmAddress,
) -> bool {
    let Some(sub_state) = st.wallets.get(&sub_addr).cloned() else {
        return false;
    };
    if sub_state.sub_writeback_ts <= 0 {
        return false;
    }
    let Some(parent_state) = st.wallets.get_mut(&parent) else {
        return false;
    };
    let parent_ts = parent_state.last_sync_ms.unwrap_or(0);
    if sub_state.sub_writeback_ts <= parent_ts {
        return false;
    }
    let Some(slot) = parent_state
        .sub_accounts
        .iter_mut()
        .find(|s| s.sub_account_user == sub_addr)
    else {
        return false;
    };
    if let Some(perp) = sub_state.perp_state {
        slot.clearinghouse_state = perp;
    }
    if let Some(spot) = sub_state.spot_state {
        slot.spot_state = spot;
    }
    st.bump_wallet_both_revs(parent);
    true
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
