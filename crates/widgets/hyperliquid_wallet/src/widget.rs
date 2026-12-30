use std::{cell::RefCell, collections::VecDeque, rc::Rc, sync::Arc, time::Duration};

use ahash::{AHashMap, AHashSet};
use bitflags::bitflags;
use data_core::address::EvmAddress;
use market_model::{
    hyperliquid::HyperliquidUserRole,
    instrument::InstrumentSelection,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    venue::{CapabilityId, VenueId, VenueMask},
};
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::task::AbortHandle;
use ui::{
    controls::{
        feedback::{AlertTone, ToastItem, ToastTone},
        icon::IconName,
        menu::{ContextMenu, MenuEntry, MenuItem},
    },
    math::{LogicalPoint, LogicalSize},
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    services::VenueHostRequest,
};

use crate::{
    address_book::{
        AddressBookDocument, AddressBookError, AddressBookWakerGuard, BundleDraft, BundleEdit,
        BundleId, COLOR_SLOT_COUNT, HyperliquidAddressBookStore, ReorderPlacement, WalletDraft,
        WalletEdit, WalletStreamMode, parse_single_evm_address, parse_tags_csv,
    },
    alerts::{AlertWatermarkState, WalletAlertEngine, resolve_alerts_enabled},
    analytics::{
        ExposureRiskSummary, PortfolioAnalyticsOutput, compute_exposure_risk,
        compute_portfolio_analytics,
    },
    clock::{SystemWalletClock, WalletClock},
    config::{
        ActivitySubTab, AnalyticsSeriesMode, DomainTab, HYPERLIQUID_WALLET_SCHEMA_VERSION,
        HyperliquidWalletConfig, OrdersSubTab, OverviewViewMode, PositionsSubTab, SortDirection,
        SortSpec, TableKind,
    },
    coordinator::{
        CoordinatorConfig, CoordinatorGenerations, CoordinatorSources, CoordinatorWakerGuard,
        HyperliquidWalletCoordinator, PaneInterest, PaneLease, WsSlotAllocationSnapshot,
    },
    engine::{
        MasterCategory, MasterProjection, MasterProjectionQuery, ProjectionScratch, WalletEngine,
    },
    format::{explorer_address_url, explorer_tx_url, format_short_address},
    model::{ACTIVITY_RING_CAP, ActivityEvent, DetailTarget, WalletAccountState},
    sound::{HYPERLIQUID_WALLET_SOUND_CUES, WalletSoundThrottle, play_wallet_sound},
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        analytics::{AnalyticsSyncInput, AnalyticsView, BundleComparisonRow},
        left_list::{LeftListSyncInput, LeftListView},
        master_cards::{MasterCardsSyncInput, MasterCardsView},
        master_table::{MasterTableSyncInput, MasterTableView},
        modals::{ModalsHost, PendingDeleteTarget},
        preview_card::{PREVIEW_HOVER_DWELL_S, PreviewCardView},
        projections::{
            BuildTableRowsInput, LiveFeedProjectionCtx, active_table_kind,
            build_live_feed_rows_from_events, build_table_rows, table_columns,
        },
        shell::{ShellDom, ShellSyncInput},
        table::TableView,
    },
    viewport::{ViewportLayout, ViewportState},
};

pub const WIDGET_ID: WidgetId = WidgetId::new_static("kytrix.hyperliquid_wallet");

bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct DirtyFlags: u32 {
        const SHELL_CHROME = 1 << 0;
        const MASTER_PROJECTION = 1 << 1;
        const LEFT_LIST = 1 << 2;
        const DETAIL_CHROME = 1 << 3;
        const TOOLBAR_STATE = 1 << 4;
        const TABLE_PROJECTION = 1 << 5;
        const TABLE_LAYOUT = 1 << 6;
        const TABLE_VIEWPORT = 1 << 7;
        const TABLE_VALUES = 1 << 8;
        const CHART1_BASE = 1 << 9;
        const CHART2_RISK = 1 << 10;
        const CHART3_BASE = 1 << 11;
        const CHART4_BASE = 1 << 12;
        const MODAL_SYNC = 1 << 13;
        const FAULT_BANNERS = 1 << 14;
        const WS_SUBSCRIPTIONS = 1 << 15;
        const LOCALE_OR_THEME = 1 << 16;
        const LIVE_FEED_APPEND = 1 << 17;
        const MASTER_VIEWPORT = 1 << 18;
    }
}

#[derive(Clone, Debug, Default)]
pub struct HyperliquidWalletWarm {
    pub master_scroll_y: f32,
    pub left_list_scroll_y: f32,
    pub table_scroll_y: f32,
    pub master_search: SmolStr,
    pub left_list_search: SmolStr,
    pub dex_filter: Option<SmolStr>,
    pub per_tab_search: [SmolStr; 4],
    pub feed_category_filter: u8,
    pub alert_watermarks: AlertWatermarkState,
}

pub struct HyperliquidWalletWidget {
    config: HyperliquidWalletConfig,
    warm: HyperliquidWalletWarm,
    address_book: Arc<HyperliquidAddressBookStore>,
    coordinator: Arc<HyperliquidWalletCoordinator>,
    clock: Arc<dyn WalletClock>,
    engine: WalletEngine,
    alert_engine: WalletAlertEngine,
    sound_throttle: WalletSoundThrottle,
    viewport_state: ViewportState,
    viewport: ViewportLayout,
    body_size: LogicalSize,
    last_win_vp: LogicalSize,
    win_pane_margin_w: f32,
    win_pane_margin_h: f32,
    detail_table_margin_h: f32,
    left_list_margin_h: f32,
    last_synced_left_list_h: f32,
    dirty: DirtyFlags,
    pane_lease: Option<PaneLease>,
    book_waker: Option<AddressBookWakerGuard>,
    coord_waker: Option<CoordinatorWakerGuard>,
    preview_dwell_abort: Option<AbortHandle>,
    focus_seq: u64,
    last_book_gen: u64,
    last_coord_gens: CoordinatorGenerations,
    last_wallet_core_revs: AHashMap<EvmAddress, u64>,
    last_wallet_hist_revs: AHashMap<EvmAddress, u64>,
    pending_role_check_wallet: Option<EvmAddress>,
    last_venue_gen: u64,
    last_tz: UtcOffset,
    last_seen_activity_seq: u64,
    last_ingested_activity_seq: u64,
    was_visible: bool,
    detail_target: Option<DetailTarget>,
    detail_tab: DomainTab,
    expanded_sub_wallets: AHashSet<EvmAddress>,
    master_projection: MasterProjection,
    master_proj_rev: u64,
    master_data_rev: u64,
    last_master_proj_cards: Option<bool>,
    left_list_projection: MasterProjection,
    left_list_proj_rev: u64,
    left_list_data_rev: u64,
    left_list_proj_dirty: bool,
    bundle_compare_cache: Vec<BundleComparisonRow>,
    activity_cache: VecDeque<ActivityEvent>,
    pending_live_feed_events: Vec<ActivityEvent>,
    live_feed_incremental_valid: bool,
    analytics_cache: PortfolioAnalyticsOutput,
    exposure_cache: ExposureRiskSummary,
    table_hover_frozen: bool,
    table_sort_deferred: bool,
    table_values_may_resort: bool,
    pending_post_layout_sync: bool,
    pending_resize_viewport_sync: bool,
    scratch: ProjectionScratch,
    actions: ActionSink,
    shell: ShellDom,
    master_table: MasterTableView,
    master_cards: MasterCardsView,
    left_list: LeftListView,
    preview_card: PreviewCardView,
    table: TableView,
    analytics: AnalyticsView,
    modals: ModalsHost,
}

impl HyperliquidWalletWidget {
    pub fn address_book(&self) -> &Arc<HyperliquidAddressBookStore> {
        &self.address_book
    }

    pub fn coordinator(&self) -> &Arc<HyperliquidWalletCoordinator> {
        &self.coordinator
    }

    pub fn engine(&self) -> &WalletEngine {
        &self.engine
    }

    pub const fn body_root(&self) -> NodeId {
        self.shell.body_root()
    }

    pub fn config_ref(&self) -> &HyperliquidWalletConfig {
        &self.config
    }

    pub fn detail_target(&self) -> Option<&DetailTarget> {
        self.detail_target.as_ref()
    }

    pub const fn detail_tab(&self) -> DomainTab {
        self.detail_tab
    }

    pub fn is_detail_open(&self) -> bool {
        self.detail_target.is_some()
    }

    pub const fn viewport_layout(&self) -> ViewportLayout {
        self.viewport
    }

    pub const fn is_table_hover_frozen(&self) -> bool {
        self.table_hover_frozen
    }

    pub const fn shell(&self) -> &ShellDom {
        &self.shell
    }

    pub const fn master_table(&self) -> &MasterTableView {
        &self.master_table
    }

    pub const fn master_cards(&self) -> &MasterCardsView {
        &self.master_cards
    }

    pub const fn left_list(&self) -> &LeftListView {
        &self.left_list
    }

    pub const fn preview_card(&self) -> &PreviewCardView {
        &self.preview_card
    }

    pub const fn table(&self) -> &TableView {
        &self.table
    }

    pub const fn analytics(&self) -> &AnalyticsView {
        &self.analytics
    }

    pub const fn modals(&self) -> &ModalsHost {
        &self.modals
    }

    pub const fn viewport(&self) -> ViewportLayout {
        self.viewport
    }

    pub const fn dirty_flags(&self) -> DirtyFlags {
        self.dirty
    }

    fn current_pane_interest(&self, visible: bool) -> PaneInterest {
        PaneInterest {
            visible,
            inspected: self.detail_target.clone(),
            active_tab: self.detail_tab,
            orders_subtab: self.config.orders_subtab,
            history_window: self.config.history_window,
            focus_seq: self.focus_seq,
        }
    }

    fn sync_active_sub_accounts(&mut self, book: &AddressBookDocument) {
        let mut active = AHashSet::new();
        for &parent in &self.expanded_sub_wallets {
            if let Some(st) = self.engine.state(parent) {
                for sub in &st.sub_accounts {
                    active.insert(sub.sub_account_user);
                }
            }
        }
        if let Some(target) = &self.detail_target {
            match target {
                DetailTarget::SubAccount { sub, .. } => {
                    active.insert(*sub);
                }
                DetailTarget::Bundle(bid) => {
                    if let Some(bundle) = book.bundle(bid)
                        && bundle.include_sub_accounts
                    {
                        for &member in &bundle.members {
                            if let Some(st) = self.engine.state(member) {
                                for sub in &st.sub_accounts {
                                    active.insert(sub.sub_account_user);
                                }
                            }
                        }
                    }
                }
                DetailTarget::Wallet { .. } => {}
            }
        }
        self.engine.set_active_sub_accounts(&active);
    }

    fn reconcile_detail_target(&mut self, book: &AddressBookDocument) -> bool {
        let Some(target) = &self.detail_target else {
            return false;
        };
        let still_valid = match target {
            DetailTarget::Bundle(bid) => book.bundle(bid).is_some(),
            DetailTarget::Wallet { address } => book.wallet(*address).is_some(),
            DetailTarget::SubAccount { parent, .. } => book.wallet(*parent).is_some(),
        };
        if !still_valid {
            self.detail_target = None;
            self.focus_seq = self.focus_seq.saturating_add(1);
            return true;
        }
        false
    }

    fn cancel_preview_dwell(&mut self) {
        if let Some(handle) = self.preview_dwell_abort.take() {
            handle.abort();
        }
    }

    fn schedule_preview_dwell(&mut self, ctx: &WidgetContext<'_>) {
        self.cancel_preview_dwell();
        let dispatcher = ctx.host.dispatcher.clone();
        let dwell_ms = (PREVIEW_HOVER_DWELL_S * 1000.0).ceil() as u64;
        let handle = ctx
            .host
            .runtime
            .spawn(async move {
                tokio::time::sleep(Duration::from_millis(dwell_ms)).await;
                dispatcher.wake();
            })
            .abort_handle();
        self.preview_dwell_abort = Some(handle);
    }

    fn sync_from_shared(&mut self, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.window.reduce_motion() || ctx.ui.theme.config.reduce_motion;

        let book_snap = self.address_book.load();
        if book_snap.generation != self.last_book_gen {
            self.last_book_gen = book_snap.generation;
            self.left_list_proj_dirty = true;
            self.expanded_sub_wallets
                .retain(|addr| book_snap.document.wallet(*addr).is_some());
            if self.reconcile_detail_target(&book_snap.document) {
                self.viewport = self.viewport_state.update(self.viewport.pane_width, false);
                self.table
                    .sync_hover_card(ctx.ui.window, &ctx.ui.theme, None, None);
                self.analytics
                    .handle_hover_leave(ctx.ui.window, &ctx.ui.theme);
                self.shell.dismiss_overflow(ctx.ui.window);
            }
            self.engine.sync_address_book(&book_snap.document);
            self.sync_active_sub_accounts(&book_snap.document);
            self.dirty |= DirtyFlags::SHELL_CHROME
                | DirtyFlags::MASTER_PROJECTION
                | DirtyFlags::LEFT_LIST
                | DirtyFlags::DETAIL_CHROME
                | DirtyFlags::TOOLBAR_STATE
                | DirtyFlags::TABLE_PROJECTION
                | DirtyFlags::TABLE_LAYOUT
                | DirtyFlags::TABLE_VIEWPORT
                | DirtyFlags::CHART1_BASE
                | DirtyFlags::CHART2_RISK
                | DirtyFlags::CHART3_BASE
                | DirtyFlags::CHART4_BASE
                | DirtyFlags::MODAL_SYNC
                | DirtyFlags::FAULT_BANNERS
                | DirtyFlags::WS_SUBSCRIPTIONS;
        }
        drop(book_snap);

        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.last_venue_gen {
            self.last_venue_gen = venue_gen;
            let loaded = ctx.host.venue_states.is_loaded(VenueId::Hyperliquid);
            self.coordinator.set_venue_loaded(loaded);
            self.dirty |=
                DirtyFlags::FAULT_BANNERS | DirtyFlags::MASTER_PROJECTION | DirtyFlags::LEFT_LIST;
        }

        let gens = self.coordinator.generations();
        if gens != self.last_coord_gens {
            if gens.slots_gen != self.last_coord_gens.slots_gen {
                self.left_list_data_rev = self.left_list_data_rev.wrapping_add(1);
                self.dirty |=
                    DirtyFlags::MASTER_PROJECTION | DirtyFlags::LEFT_LIST | DirtyFlags::MODAL_SYNC;
            }
            if gens.wallets_gen != self.last_coord_gens.wallets_gen {
                let mut changed: Vec<(EvmAddress, u64, u64, WalletAccountState)> = Vec::new();
                let mut hist_only_updates: Vec<(EvmAddress, u64)> = Vec::new();
                let mut removed: Vec<EvmAddress> = Vec::new();
                self.coordinator.read_state(|s| {
                    for (&addr, &crev) in &s.wallet_core_revs {
                        let hrev = s.wallet_hist_revs.get(&addr).copied().unwrap_or(0);
                        if self.last_wallet_core_revs.get(&addr).copied() != Some(crev) {
                            if let Some(st) = s.wallets.get(&addr) {
                                changed.push((addr, crev, hrev, st.clone()));
                            }
                        } else if self.last_wallet_hist_revs.get(&addr).copied() != Some(hrev) {
                            hist_only_updates.push((addr, hrev));
                        }
                    }
                    for &addr in self.last_wallet_core_revs.keys() {
                        if !s.wallet_core_revs.contains_key(&addr) {
                            removed.push(addr);
                        }
                    }
                });
                let hist_only_changed = !hist_only_updates.is_empty();
                for (addr, hrev) in hist_only_updates {
                    self.last_wallet_hist_revs.insert(addr, hrev);
                }
                if !changed.is_empty() || !removed.is_empty() {
                    let mut subs_changed_any = !removed.is_empty();
                    for addr in removed {
                        self.last_wallet_core_revs.remove(&addr);
                        self.last_wallet_hist_revs.remove(&addr);
                        self.engine.remove_ephemeral_state(addr);
                    }
                    for (addr, crev, hrev, st) in changed {
                        if self.pending_role_check_wallet == Some(addr)
                            && let Some(role) = st.role
                        {
                            self.pending_role_check_wallet = None;
                            if self.modals.is_manage_open() && self.modals.draft.notice.is_none() {
                                let tr = ctx.host.language.translate();
                                self.apply_role_notice(role, tr);
                            }
                        }
                        let subs_changed = match self.engine.state(addr) {
                            None => !st.sub_accounts.is_empty(),
                            Some(prev) => {
                                prev.sub_accounts.len() != st.sub_accounts.len()
                                    || prev.sub_accounts.iter().zip(st.sub_accounts.iter()).any(
                                        |(a, b)| {
                                            a.sub_account_user != b.sub_account_user
                                                || a.name != b.name
                                        },
                                    )
                            }
                        };
                        if subs_changed {
                            subs_changed_any = true;
                        }
                        self.last_wallet_core_revs.insert(addr, crev);
                        self.last_wallet_hist_revs.insert(addr, hrev);
                        self.engine.upsert_wallet_state(st);
                    }
                    if subs_changed_any {
                        let book = self.address_book.snapshot();
                        self.sync_active_sub_accounts(&book.document);
                        self.left_list_proj_dirty = true;
                    }
                    self.left_list_data_rev = self.left_list_data_rev.wrapping_add(1);
                    self.dirty |= DirtyFlags::MASTER_PROJECTION
                        | DirtyFlags::LEFT_LIST
                        | DirtyFlags::FAULT_BANNERS
                        | DirtyFlags::MODAL_SYNC;
                    if self.detail_target.is_some() {
                        match self.detail_tab {
                            DomainTab::Positions | DomainTab::Orders => {
                                self.dirty |=
                                    DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                            }
                            DomainTab::Activity => {
                                if self.config.activity_subtab != ActivitySubTab::LiveFeed {
                                    self.dirty |=
                                        DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                                }
                            }
                            DomainTab::Analytics => {
                                self.dirty |= DirtyFlags::CHART1_BASE
                                    | DirtyFlags::CHART2_RISK
                                    | DirtyFlags::CHART3_BASE
                                    | DirtyFlags::CHART4_BASE;
                            }
                        }
                    }
                }
                if hist_only_changed && self.detail_target.is_some() {
                    match self.detail_tab {
                        DomainTab::Analytics => {
                            self.dirty |= DirtyFlags::CHART1_BASE
                                | DirtyFlags::CHART2_RISK
                                | DirtyFlags::CHART3_BASE
                                | DirtyFlags::CHART4_BASE;
                        }
                        DomainTab::Activity
                            if self.config.activity_subtab != ActivitySubTab::LiveFeed =>
                        {
                            self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                        }
                        DomainTab::Orders
                            if self.config.orders_subtab == OrdersSubTab::HistoricalOrders =>
                        {
                            self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                        }
                        _ => {}
                    }
                }
            }
            if gens.prices_gen != self.last_coord_gens.prices_gen {
                let (ctxs, snaps) = self
                    .coordinator
                    .read_state(|s| (Arc::clone(&s.latest_fast_ctxs), s.perp_snapshots.clone()));
                if !snaps.is_empty() {
                    self.engine.set_funding_snapshots(&snaps);
                }
                if !ctxs.is_empty() {
                    bump_counter(|c| c.incremental_coin_revals += 1);
                    let delta = self.engine.on_fast_asset_ctxs(&ctxs, now_s, reduce_motion);
                    if !delta.liq_risk_updates.is_empty() {
                        self.evaluate_liq_alerts(ctx, &delta.liq_risk_updates, now_ms);
                    }
                    if delta.changed_coins > 0 {
                        if self.detail_target.is_none() {
                            self.dirty |= DirtyFlags::MASTER_PROJECTION;
                        } else {
                            self.left_list_data_rev = self.left_list_data_rev.wrapping_add(1);
                            self.dirty |= DirtyFlags::LEFT_LIST;
                            match self.detail_tab {
                                DomainTab::Positions => {
                                    if self.table_hover_frozen {
                                        self.table_sort_deferred = true;
                                        self.table_values_may_resort = false;
                                    } else {
                                        self.table_values_may_resort = true;
                                    }
                                    self.dirty |= DirtyFlags::TABLE_VALUES;
                                }
                                DomainTab::Orders | DomainTab::Activity => {
                                    self.dirty |= DirtyFlags::TABLE_VALUES;
                                }
                                DomainTab::Analytics => {
                                    self.dirty |= DirtyFlags::CHART2_RISK;
                                }
                            }
                        }
                    }
                }
            }
            if gens.feed_gen != self.last_coord_gens.feed_gen {
                let mut new_events: Vec<ActivityEvent> = Vec::new();
                self.coordinator.read_state(|s| {
                    for ev in &s.activity_ring {
                        if ev.seq <= self.last_ingested_activity_seq {
                            break;
                        }
                        new_events.push(ev.clone());
                    }
                });
                if !new_events.is_empty() {
                    self.last_ingested_activity_seq = new_events[0].seq;
                    self.evaluate_activity_alerts(ctx, &new_events, now_ms);
                    let keep_old = ACTIVITY_RING_CAP.saturating_sub(new_events.len());
                    if self.activity_cache.capacity() < ACTIVITY_RING_CAP {
                        let extra = ACTIVITY_RING_CAP.saturating_sub(self.activity_cache.len());
                        self.activity_cache.reserve(extra);
                    }
                    self.activity_cache.truncate(keep_old);
                    for ev in new_events.iter().rev() {
                        if self.activity_cache.len() < ACTIVITY_RING_CAP {
                            self.activity_cache.push_front(ev.clone());
                        }
                    }
                    if self.detail_target.is_some()
                        && self.detail_tab == DomainTab::Activity
                        && self.config.activity_subtab == ActivitySubTab::LiveFeed
                    {
                        if self.live_feed_incremental_valid {
                            if self.pending_live_feed_events.is_empty() {
                                self.pending_live_feed_events = new_events;
                            } else {
                                let prev = std::mem::take(&mut self.pending_live_feed_events);
                                new_events.extend(prev);
                                if new_events.len() > ACTIVITY_RING_CAP {
                                    new_events.truncate(ACTIVITY_RING_CAP);
                                }
                                self.pending_live_feed_events = new_events;
                            }
                            self.dirty |= DirtyFlags::LIVE_FEED_APPEND;
                        } else {
                            self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                        }
                    }
                }
            }
            self.last_coord_gens = gens;
        }
    }

    fn evaluate_activity_alerts(
        &mut self,
        ctx: &WidgetContext<'_>,
        events: &[ActivityEvent],
        _now_ms: i64,
    ) {
        let book = self.address_book.load();
        let tr = ctx.host.language.translate();
        let wall_ms = SystemWalletClock.now_ms();
        let mut max_seq = self.last_seen_activity_seq;
        let mut last_wallet: Option<(EvmAddress, SmolStr, bool)> = None;
        for ev in events.iter().rev() {
            if ev.seq <= self.last_seen_activity_seq {
                continue;
            }
            if ev.seq > max_seq {
                max_seq = ev.seq;
            }
            let (label, wallet_alerts) = match &last_wallet {
                Some((addr, lbl, alerts)) if *addr == ev.wallet => (lbl.clone(), *alerts),
                _ => {
                    let lbl = book
                        .document
                        .wallet(ev.wallet)
                        .map(|w| w.display_name())
                        .unwrap_or_else(|| format_short_address(ev.wallet));
                    let enabled = resolve_alerts_enabled(&book.document, ev.wallet, |a| {
                        self.engine.parent_wallet_of(a)
                    });
                    last_wallet = Some((ev.wallet, lbl.clone(), enabled));
                    (lbl, enabled)
                }
            };
            if let Some(em) = self.alert_engine.evaluate_activity(
                ev,
                label.as_str(),
                wallet_alerts,
                &self.config.alerts,
                false,
                tr,
            ) {
                if self.config.alerts.toast_enabled {
                    ctx.push_toast(em.toast);
                }
                if self.config.alerts.sound_enabled {
                    let audio = ctx.host.audio();
                    play_wallet_sound(
                        audio.as_deref(),
                        &mut self.sound_throttle,
                        wall_ms,
                        em.sound,
                        true,
                    );
                }
            }
        }
        self.last_seen_activity_seq = max_seq;
    }

    fn evaluate_liq_alerts(
        &mut self,
        ctx: &WidgetContext<'_>,
        updates: &[(EvmAddress, SmolStr, Option<f64>, f64)],
        _now_ms: i64,
    ) {
        let book = self.address_book.load();
        let tr = ctx.host.language.translate();
        let wall_ms = SystemWalletClock.now_ms();
        for (addr, coin, dist, mark_px) in updates {
            let label = book
                .document
                .wallet(*addr)
                .map(|w| w.display_name())
                .unwrap_or_else(|| format_short_address(*addr));
            let wallet_alerts =
                resolve_alerts_enabled(&book.document, *addr, |a| self.engine.parent_wallet_of(a));
            if let Some(em) = self.alert_engine.evaluate_liq_distance(
                *addr,
                label.as_str(),
                coin.as_str(),
                *dist,
                *mark_px,
                wallet_alerts,
                &self.config.alerts,
                false,
                tr,
            ) {
                if self.config.alerts.toast_enabled {
                    ctx.push_toast(em.toast);
                }
                if self.config.alerts.sound_enabled {
                    let audio = ctx.host.audio();
                    play_wallet_sound(
                        audio.as_deref(),
                        &mut self.sound_throttle,
                        wall_ms,
                        em.sound,
                        true,
                    );
                }
            }
        }
    }

    fn process_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let pending: Vec<ViewAction> = self.actions.borrow_mut().drain(..).collect();
        for action in pending {
            self.handle_action(action, ctx);
        }
    }

    fn handle_action(&mut self, action: ViewAction, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        let now_s = ctx.ui.window.clock_s();
        match action {
            ViewAction::BodyResized { width, height } => {
                if width.is_finite() && height.is_finite() && width > 1.0 && height > 1.0 {
                    self.body_size = LogicalSize::new(ui::math::px(width), ui::math::px(height));
                }
                let next = self
                    .viewport_state
                    .update(width, self.detail_target.is_some());
                if next != self.viewport {
                    let prev = self.viewport;
                    self.viewport = next;
                    if self.detail_target.is_none() {
                        if next.master_toolbar_compact != prev.master_toolbar_compact {
                            self.dirty |= DirtyFlags::SHELL_CHROME;
                        }
                        self.dirty |= DirtyFlags::MASTER_VIEWPORT;
                    } else {
                        if next.left_list_visible != prev.left_list_visible
                            || next.toolbar_tier != prev.toolbar_tier
                        {
                            self.dirty |= DirtyFlags::SHELL_CHROME
                                | DirtyFlags::DETAIL_CHROME
                                | DirtyFlags::TOOLBAR_STATE;
                        }
                        if next.left_list_visible && !prev.left_list_visible {
                            self.dirty |= DirtyFlags::LEFT_LIST;
                        }
                        if next.width_tier != prev.width_tier {
                            self.dirty |= DirtyFlags::TABLE_LAYOUT
                                | DirtyFlags::TABLE_VIEWPORT
                                | DirtyFlags::CHART1_BASE
                                | DirtyFlags::CHART2_RISK
                                | DirtyFlags::CHART3_BASE
                                | DirtyFlags::CHART4_BASE;
                        }
                    }
                }
            }
            ViewAction::OpenDetail(target) => {
                self.open_detail(target, ctx);
            }
            ViewAction::CloseDetail => {
                self.close_detail(ctx);
            }
            ViewAction::SelectDomainTab(tab) => {
                if self.detail_tab != tab {
                    self.detail_tab = tab;
                    self.table_hover_frozen = false;
                    self.table_sort_deferred = false;
                    self.scratch.set_hover_frozen(false, &[]);
                    self.table
                        .sync_hover_card(ctx.ui.window, &ctx.ui.theme, None, None);
                    self.analytics
                        .handle_hover_leave(ctx.ui.window, &ctx.ui.theme);
                    self.shell.dismiss_overflow(ctx.ui.window);
                    self.dirty |= DirtyFlags::SHELL_CHROME
                        | DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::CHART1_BASE
                        | DirtyFlags::CHART2_RISK
                        | DirtyFlags::CHART3_BASE
                        | DirtyFlags::CHART4_BASE
                        | DirtyFlags::WS_SUBSCRIPTIONS;
                }
            }
            ViewAction::SelectTargetCombobox(opt) => {
                if let Some(idx) = opt
                    && let Some(target) = self.shell.resolve_target_combo(idx)
                {
                    self.open_detail(target, ctx);
                }
            }
            ViewAction::LeftListSearchChanged(q) => {
                if self.warm.left_list_search != q {
                    self.warm.left_list_search = q;
                    self.warm.left_list_scroll_y = 0.0;
                    self.left_list.set_scroll_y(ctx.ui.window, 0.0);
                    self.left_list_proj_dirty = true;
                    self.dirty |= DirtyFlags::LEFT_LIST;
                }
            }
            ViewAction::LeftListScrollTo(off) => {
                self.warm.left_list_scroll_y = off;
                self.left_list.set_scroll_y(ctx.ui.window, off);
                self.dirty |= DirtyFlags::LEFT_LIST;
            }
            ViewAction::MasterSearchChanged(q) => {
                if self.warm.master_search != q {
                    self.warm.master_search = q;
                    self.warm.master_scroll_y = 0.0;
                    self.master_table.set_scroll_y(ctx.ui.window, 0.0);
                    self.dirty |= DirtyFlags::MASTER_PROJECTION;
                }
            }
            ViewAction::SetOverviewViewMode(mode) => {
                if self.config.overview_view_mode != mode {
                    self.config.overview_view_mode = mode;
                    ctx.mark_config_dirty();
                    self.preview_card.hide(ctx.ui.window);
                    self.cancel_preview_dwell();
                    self.master_table.cancel_drag(ctx.ui.window);
                    self.master_cards.cancel_drag(ctx.ui.window);
                    self.dirty |= DirtyFlags::SHELL_CHROME | DirtyFlags::MASTER_VIEWPORT;
                }
            }
            ViewAction::SetTagFilter(tag) => {
                if self.config.master_tag_filter != tag {
                    self.config.master_tag_filter = tag;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::SHELL_CHROME | DirtyFlags::MASTER_PROJECTION;
                }
            }
            ViewAction::SetMasterSort(col) => {
                if self.config.master_sort_column != col {
                    self.config.master_sort_column = col;
                    if col.is_some() {
                        self.config.master_sort_dir = SortDirection::Desc;
                    }
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::SHELL_CHROME | DirtyFlags::MASTER_PROJECTION;
                }
            }
            ViewAction::CycleMasterSort(col) => {
                self.config.cycle_master_sort(col);
                ctx.mark_config_dirty();
                self.dirty |= DirtyFlags::SHELL_CHROME | DirtyFlags::MASTER_PROJECTION;
            }
            ViewAction::ToggleMasterCategoryCollapsed(cat) => {
                match cat {
                    MasterCategory::Bundles => {
                        self.config.bundles_collapsed = !self.config.bundles_collapsed;
                    }
                    MasterCategory::Wallets => {
                        self.config.wallets_collapsed = !self.config.wallets_collapsed;
                    }
                }
                ctx.mark_config_dirty();
                self.left_list_proj_dirty = true;
                self.dirty |= DirtyFlags::MASTER_PROJECTION | DirtyFlags::LEFT_LIST;
            }
            ViewAction::ToggleSubExpand(addr) => {
                if !self.expanded_sub_wallets.remove(&addr) {
                    self.expanded_sub_wallets.insert(addr);
                }
                let book = self.address_book.snapshot();
                self.sync_active_sub_accounts(&book.document);
                self.left_list_proj_dirty = true;
                self.dirty |= DirtyFlags::MASTER_PROJECTION
                    | DirtyFlags::LEFT_LIST
                    | DirtyFlags::DETAIL_CHROME;
            }
            ViewAction::ReorderInBand {
                target,
                anchor,
                placement,
            } => {
                self.apply_reorder_in_band(target, anchor, placement);
            }
            ViewAction::OpenContextMenu { target, pos } => {
                self.preview_card.hide(ctx.ui.window);
                self.cancel_preview_dwell();
                self.open_target_context_menu(ctx, target, pos);
            }
            ViewAction::MasterScrollTo(off) => {
                self.warm.master_scroll_y = off;
                self.dirty |= DirtyFlags::MASTER_VIEWPORT;
            }
            ViewAction::MasterTableViewportResized | ViewAction::MasterCardsViewportResized => {
                self.dirty |= DirtyFlags::MASTER_VIEWPORT;
            }
            ViewAction::MasterCardDrag(ev) => {
                if let Some((target, anchor, placement)) =
                    self.master_cards.handle_drag_event(ctx.ui.window, ev)
                {
                    self.apply_reorder_in_band(target, anchor, placement);
                }
            }
            ViewAction::MasterHoverChange { target, point } => {
                if self.detail_target.is_some() {
                    self.preview_card.hide(ctx.ui.window);
                    self.cancel_preview_dwell();
                } else {
                    let book = self.address_book.snapshot();
                    let tr = ctx.host.language.translate();
                    let was_pending = self.preview_card.has_pending();
                    self.preview_card.on_hover_change(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        target,
                        point,
                        now_s,
                        &book.document,
                        &self.engine,
                        tr,
                    );
                    if self.preview_card.has_pending() {
                        if !was_pending {
                            self.schedule_preview_dwell(ctx);
                        }
                    } else {
                        self.cancel_preview_dwell();
                    }
                }
            }
            ViewAction::MasterHoverMove { target, point } => {
                if self.detail_target.is_some() {
                    self.preview_card.hide(ctx.ui.window);
                    self.cancel_preview_dwell();
                } else {
                    let book = self.address_book.snapshot();
                    let tr = ctx.host.language.translate();
                    let was_pending = self.preview_card.has_pending();
                    self.preview_card.on_hover_move(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        &target,
                        point,
                        now_s,
                        &book.document,
                        &self.engine,
                        tr,
                    );
                    if self.preview_card.has_pending() {
                        if !was_pending {
                            self.schedule_preview_dwell(ctx);
                        }
                    } else {
                        self.cancel_preview_dwell();
                    }
                }
            }
            ViewAction::ToggleMasterFilterPopover => {
                let book = self.address_book.snapshot();
                self.shell.toggle_master_filter_popover(
                    &mut ctx.ui,
                    &self.config,
                    &book.document,
                    &ctx.host.language,
                );
            }
            ViewAction::MasterFilterPopoverDismissed => {
                self.shell.on_master_filter_dismissed();
            }
            ViewAction::SetPositionsSubTab(sub) => {
                if self.config.positions_subtab != sub {
                    self.config.positions_subtab = sub;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetDexFilter(dex) => {
                if self.warm.dex_filter != dex {
                    self.warm.dex_filter = dex;
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetDustFilter(dust) => {
                if self.config.dust_filter != dust {
                    self.config.dust_filter = dust;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetCoinSearch(q) => {
                let idx = self.detail_tab.index();
                if self.warm.per_tab_search[idx] != q {
                    self.warm.per_tab_search[idx] = q;
                    self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetOrdersSubTab(sub) => {
                if self.config.orders_subtab != sub {
                    self.config.orders_subtab = sub;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::WS_SUBSCRIPTIONS;
                }
            }
            ViewAction::SetActivitySubTab(sub) => {
                if self.config.activity_subtab != sub {
                    self.config.activity_subtab = sub;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::WS_SUBSCRIPTIONS;
                }
            }
            ViewAction::SetHistoryWindow(win) => {
                if self.config.history_window != win {
                    self.config.history_window = win;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::WS_SUBSCRIPTIONS;
                }
            }
            ViewAction::SetFeedCategory(cat) => {
                if self.warm.feed_category_filter != cat {
                    self.warm.feed_category_filter = cat;
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetAnalyticsRange(r) => {
                if self.config.analytics_range != r {
                    self.config.analytics_range = r;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::CHART1_BASE
                        | DirtyFlags::CHART3_BASE
                        | DirtyFlags::CHART4_BASE;
                }
            }
            ViewAction::SetAnalyticsSeries(s) => {
                if self.config.analytics_series != s {
                    self.config.analytics_series = s;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::CHART1_BASE;
                }
            }
            ViewAction::SetAnalyticsScope(s) => {
                if self.config.analytics_scope != s {
                    self.config.analytics_scope = s;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::CHART1_BASE;
                }
            }
            ViewAction::ToggleAnalyticsDrawdown => {
                self.config.analytics_show_drawdown = !self.config.analytics_show_drawdown;
                ctx.mark_config_dirty();
                self.dirty |=
                    DirtyFlags::DETAIL_CHROME | DirtyFlags::TOOLBAR_STATE | DirtyFlags::CHART1_BASE;
            }
            ViewAction::ToggleOverflowPopover => {
                let book = self.address_book.snapshot();
                let dex_options = self
                    .detail_target
                    .as_ref()
                    .map(|t| self.engine.collect_target_dexes(t, &book.document))
                    .unwrap_or_default();
                let is_single = self
                    .detail_target
                    .as_ref()
                    .is_some_and(DetailTarget::is_single_account);
                self.shell.toggle_overflow_popover(
                    &mut ctx.ui,
                    self.detail_tab,
                    &self.config,
                    self.warm.dex_filter.as_deref(),
                    &dex_options,
                    is_single,
                    &ctx.host.language,
                );
            }
            ViewAction::OverflowPopoverDismissed => {
                self.shell.on_overflow_dismissed();
            }
            ViewAction::ToggleAlertsPopover => {
                if self.detail_target.is_some() {
                    self.modals.dismiss_alerts_popover(ctx.ui.window);
                    return;
                }
                self.shell.dismiss_master_filter(ctx.ui.window);
                let anchor = self.shell.alerts_btn_node();
                self.modals.toggle_alerts_popover(
                    &mut ctx.ui,
                    anchor,
                    &self.config.alerts,
                    &ctx.host.language,
                );
            }
            ViewAction::AlertsPopoverDismissed => {
                self.modals.on_alerts_dismissed();
            }
            ViewAction::ConnectHyperliquid => {
                ctx.request_venue_action(VenueHostRequest::Connect(VenueId::Hyperliquid));
            }
            ViewAction::OpenConnections => {
                ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
            }
            ViewAction::RetryTarget(target) => {
                self.coordinator.retry_target(&target);
            }
            ViewAction::RetryWallet(addr) => {
                self.coordinator.retry_wallet(addr);
            }
            ViewAction::RetryAllFailed => {
                let _ = self.coordinator.retry_failed_wallets();
            }
            ViewAction::TableSortColumn(col) => {
                if let Some(kind) = active_table_kind(
                    self.detail_tab,
                    self.config.positions_subtab,
                    self.config.orders_subtab,
                    self.config.activity_subtab,
                ) && kind != TableKind::LiveFeed
                {
                    let spec = self.config.sort_prefs.toggle_column(kind, col);
                    ctx.mark_config_dirty();
                    self.table_hover_frozen = false;
                    self.table_sort_deferred = false;
                    self.scratch.set_hover_frozen(false, &[]);
                    let q = self.warm.per_tab_search[self.detail_tab.index()].clone();
                    self.table
                        .reproject_only(spec, q.as_str(), &mut self.scratch);
                    self.dirty |= DirtyFlags::TABLE_LAYOUT | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::TableScrollYTo(off) => {
                self.table.set_scroll_y(ctx.ui.window, off);
                self.warm.table_scroll_y = self.table.scroll_y();
                self.dirty |= DirtyFlags::TABLE_VIEWPORT;
            }
            ViewAction::TableScrollXTo(off) => {
                self.table.set_scroll_x(ctx.ui.window, off);
                self.dirty |= DirtyFlags::TABLE_VIEWPORT;
            }
            ViewAction::TableViewportResized { width, height } => {
                self.table.set_viewport(width, height);
                self.dirty |= DirtyFlags::TABLE_LAYOUT | DirtyFlags::TABLE_VIEWPORT;
            }
            ViewAction::TableHoverChange { key, point } => {
                let inside_table = key.is_some();
                if inside_table && !self.table_hover_frozen {
                    let keys = self.table.current_projected_keys();
                    self.scratch.set_hover_frozen(true, &keys);
                    self.table_hover_frozen = true;
                } else if !inside_table && self.table_hover_frozen {
                    self.scratch.set_hover_frozen(false, &[]);
                    self.table_hover_frozen = false;
                    if std::mem::take(&mut self.table_sort_deferred) {
                        let kind = active_table_kind(
                            self.detail_tab,
                            self.config.positions_subtab,
                            self.config.orders_subtab,
                            self.config.activity_subtab,
                        )
                        .unwrap_or(TableKind::Perps);
                        let sort = self.config.sort_prefs.get(kind).unwrap_or(SortSpec {
                            column: default_sort_column(kind),
                            direction: SortDirection::Desc,
                        });
                        let q = self.warm.per_tab_search[self.detail_tab.index()].clone();
                        self.table
                            .reproject_only(sort, q.as_str(), &mut self.scratch);
                        self.dirty |= DirtyFlags::TABLE_VIEWPORT;
                    }
                }
                self.table
                    .sync_hover_card(ctx.ui.window, &ctx.ui.theme, key, point);
            }
            ViewAction::TableHoverMove { key, point } => {
                if !self.table_hover_frozen {
                    let keys = self.table.current_projected_keys();
                    self.scratch.set_hover_frozen(true, &keys);
                    self.table_hover_frozen = true;
                }
                self.table
                    .move_hover_card(ctx.ui.window, &ctx.ui.theme, key, point);
            }
            ViewAction::TableRowClick(key) => {
                if let Some(row) = self.table.find_row(key)
                    && let Some(listing) = row.listing.clone()
                {
                    ctx.publish_follow(InstrumentSelection::new(listing));
                }
            }
            ViewAction::TableRowContextMenu { key, pos } => {
                self.open_table_row_context_menu(ctx, key, pos);
            }
            ViewAction::ContextPublishInstrument(listing) => {
                ctx.publish_follow(InstrumentSelection::new(listing));
            }
            ViewAction::ContextFilterCoin(coin) => {
                let idx = self.detail_tab.index();
                self.shell
                    .sync_tab_search_value(ctx.ui.window, self.detail_tab, coin.as_str());
                self.warm.per_tab_search[idx] = coin;
                self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
            }
            ViewAction::ContextClearCoinFilter => {
                let idx = self.detail_tab.index();
                self.shell
                    .sync_tab_search_value(ctx.ui.window, self.detail_tab, "");
                self.warm.per_tab_search[idx] = SmolStr::default();
                self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
            }
            ViewAction::ContextCopyAddress(addr) => {
                ctx.host.set_clipboard(&addr.to_hex());
                ctx.push_toast(ToastItem::new(
                    ToastTone::Success,
                    ctx.text("widget.hyperliquid_wallet.context.copied_address"),
                ));
            }
            ViewAction::ContextCopyCoin(coin) => {
                ctx.host.set_clipboard(coin.as_str());
                let msg = ctx.host.language.translate().format(
                    "widget.hyperliquid_wallet.context.copied_coin",
                    &[("coin", &coin.as_str())],
                );
                ctx.push_toast(ToastItem::new(ToastTone::Success, msg));
            }
            ViewAction::ContextCopyTx(hash) => {
                ctx.host.set_clipboard(&hash.to_hex());
                ctx.push_toast(ToastItem::new(
                    ToastTone::Success,
                    ctx.text("widget.hyperliquid_wallet.context.copied_tx"),
                ));
            }
            ViewAction::ContextOpenAddressExplorer(addr) => {
                let url = explorer_address_url(addr);
                ctx.host.open_url(url.as_str());
            }
            ViewAction::ContextOpenTxExplorer(hash) => {
                let url = explorer_tx_url(hash);
                ctx.host.open_url(url.as_str());
            }
            ViewAction::AnalyticsViewportResized { width, .. } => {
                self.analytics.set_viewport_w(width);
                self.dirty |= DirtyFlags::CHART1_BASE
                    | DirtyFlags::CHART2_RISK
                    | DirtyFlags::CHART3_BASE
                    | DirtyFlags::CHART4_BASE;
            }
            ViewAction::AnalyticsChartHostResized => {
                self.dirty |= DirtyFlags::CHART1_BASE
                    | DirtyFlags::CHART2_RISK
                    | DirtyFlags::CHART3_BASE
                    | DirtyFlags::CHART4_BASE;
            }
            ViewAction::EquityChartHover {
                local_x,
                local_y,
                screen_pos,
            }
            | ViewAction::DrawdownChartHover {
                local_x,
                local_y,
                screen_pos,
            } => {
                let series_mode = self.effective_analytics_series_mode();
                self.analytics.handle_equity_hover(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    local_x,
                    local_y,
                    screen_pos,
                    series_mode,
                    self.last_tz,
                    &ctx.host.language,
                );
            }
            ViewAction::EquityChartLeave
            | ViewAction::DrawdownChartLeave
            | ViewAction::DailyPnlChartLeave
            | ViewAction::CoinPnlChartLeave => {
                self.analytics
                    .handle_hover_leave(ctx.ui.window, &ctx.ui.theme);
            }
            ViewAction::DailyPnlChartHover {
                local_x,
                local_y,
                screen_pos,
            } => {
                self.analytics.handle_daily_hover(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    local_x,
                    local_y,
                    screen_pos,
                    self.last_tz,
                    &ctx.host.language,
                );
            }
            ViewAction::CoinPnlChartHover {
                local_x,
                local_y,
                screen_pos,
            } => {
                self.analytics.handle_coin_hover(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    local_x,
                    local_y,
                    screen_pos,
                    &ctx.host.language,
                );
            }
            ViewAction::CoinPnlBarClick(local_x) => {
                if let Some(coin) = self.analytics.coin_bar_at(local_x) {
                    self.detail_tab = DomainTab::Activity;
                    self.config.activity_subtab = ActivitySubTab::Fills;
                    self.warm.per_tab_search[DomainTab::Activity.index()] = coin;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::SHELL_CHROME
                        | DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::WS_SUBSCRIPTIONS;
                }
            }
            ViewAction::TreemapTileHover(idx) => {
                self.analytics.set_treemap_hover(idx);
                self.dirty |= DirtyFlags::CHART2_RISK;
            }
            ViewAction::TreemapTileClick(idx) => {
                if let Some(coin) = self.analytics.treemap_coin_at(idx) {
                    self.detail_tab = DomainTab::Positions;
                    self.config.positions_subtab = PositionsSubTab::Perps;
                    self.shell.sync_tab_search_value(
                        ctx.ui.window,
                        DomainTab::Positions,
                        coin.as_str(),
                    );
                    self.warm.per_tab_search[DomainTab::Positions.index()] = coin;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::SHELL_CHROME
                        | DirtyFlags::DETAIL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::WS_SUBSCRIPTIONS;
                }
            }
            ViewAction::OpenManageModal => {
                self.modals.draft.active_tab = 0;
                self.modals.draft.notice = None;
                self.open_or_sync_manage_modal(ctx, now_ms);
            }
            ViewAction::OpenManageModalEditWallet(addr) => {
                let book = self.address_book.load();
                let found = book.document.wallet(addr).cloned();
                drop(book);
                if let Some(w) = found {
                    self.modals.draft.editing_wallet = Some(addr);
                    self.modals.draft.edit_alias = w.alias;
                    self.modals.draft.edit_tags = SmolStr::new(w.tags.join(", "));
                    self.modals.draft.edit_note = w.note;
                    self.modals.draft.edit_color = w.color_slot;
                    self.modals.draft.edit_alerts = w.alerts_enabled;
                    self.modals
                        .open_edit_wallet_modal(&mut ctx.ui, addr, &ctx.host.language);
                }
            }
            ViewAction::OpenManageModalEditBundle(id) => {
                let book_snap = self.address_book.snapshot();
                if let Some(b) = book_snap.document.bundle(&id) {
                    self.modals.draft.editing_bundle = Some(Some(b.id.clone()));
                    self.modals.draft.bundle_name = b.name.clone();
                    self.modals.draft.bundle_color = b.color_slot;
                    self.modals.draft.bundle_include_subs = b.include_sub_accounts;
                    self.modals.draft.bundle_members = b.members.clone();
                    self.modals.draft.bundle_search = SmolStr::default();
                    self.modals.draft.bundle_error = None;
                    self.modals.open_bundle_modal(
                        &mut ctx.ui,
                        &book_snap.document,
                        &ctx.host.language,
                    );
                }
            }
            ViewAction::CloseManageModal(seq) => {
                self.modals.on_manage_dismissed(seq);
                self.pending_role_check_wallet = None;
            }
            ViewAction::ManageModalTab(tab) => {
                self.modals.draft.active_tab = tab.min(1);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::ManageAddDraftChanged(val) => {
                self.modals.draft.add_input = val;
            }
            ViewAction::ManageAddWalletSubmit => {
                let tr = ctx.host.language.translate();
                match parse_single_evm_address(self.modals.draft.add_input.as_str()) {
                    Err(_) => {
                        self.modals.draft.notice = Some((
                            AlertTone::Danger,
                            tr.text("widget.hyperliquid_wallet.manage.invalid_single_address"),
                        ));
                    }
                    Ok(addr) => {
                        let mut draft = WalletDraft::new(addr);
                        draft.created_at_ms = now_ms;
                        match self.address_book.add_wallet(draft) {
                            Ok(_) => {
                                self.modals.draft.notice = None;
                                self.modals.clear_add_input(ctx.ui.window);
                                if let Some(st) = self.engine.state(addr)
                                    && let Some(role) = st.role
                                {
                                    self.pending_role_check_wallet = None;
                                    self.apply_role_notice(role, tr);
                                } else {
                                    self.pending_role_check_wallet = Some(addr);
                                }
                                let coord = Arc::clone(&self.coordinator);
                                ctx.host.runtime.spawn(async move {
                                    let _ = coord.fetch_user_role_once(addr).await;
                                });
                            }
                            Err(AddressBookError::DuplicateAddress(_)) => {
                                self.modals.draft.notice = Some((
                                    AlertTone::Warning,
                                    tr.text("widget.hyperliquid_wallet.error.duplicate_address"),
                                ));
                            }
                            Err(AddressBookError::WalletLimitReached { max }) => {
                                self.modals.draft.notice = Some((
                                    AlertTone::Warning,
                                    tr.format(
                                        "widget.hyperliquid_wallet.error.wallet_limit_reached",
                                        &[("limit", &max)],
                                    ),
                                ));
                            }
                            Err(err) => {
                                self.modals.draft.notice =
                                    Some((AlertTone::Danger, SmolStr::new(err.to_string())));
                            }
                        }
                    }
                }
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::ToggleWalletAlerts(addr) => {
                let current = self
                    .address_book
                    .load()
                    .document
                    .wallet(addr)
                    .is_some_and(|w| w.alerts_enabled);
                let _ = self.address_book.set_alerts_enabled(addr, !current);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::ManageEditDraftAlias(v) => self.modals.draft.edit_alias = v,
            ViewAction::ManageEditDraftTags(v) => self.modals.draft.edit_tags = v,
            ViewAction::ManageEditDraftNote(v) => self.modals.draft.edit_note = v,
            ViewAction::ManageEditDraftColor(c) => {
                self.modals.draft.edit_color = c % COLOR_SLOT_COUNT;
                self.modals
                    .sync_edit_wallet_color(ctx.ui.window, &ctx.ui.theme);
            }
            ViewAction::ManageEditToggleAlerts => {
                self.modals.draft.edit_alerts = !self.modals.draft.edit_alerts;
                self.modals
                    .sync_edit_wallet_alerts(ctx.ui.window, &ctx.ui.theme);
            }
            ViewAction::ManageEditSave => {
                if let Some(addr) = self.modals.draft.editing_wallet.take() {
                    let edit = WalletEdit {
                        alias: self.modals.draft.edit_alias.clone(),
                        note: self.modals.draft.edit_note.clone(),
                        tags: parse_tags_csv(self.modals.draft.edit_tags.as_str()),
                        color_slot: self.modals.draft.edit_color,
                        alerts_enabled: self.modals.draft.edit_alerts,
                    };
                    let _ = self.address_book.update_wallet(addr, edit);
                }
                self.modals.close_edit_wallet_modal(ctx.ui.window);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::ManageEditCancel => {
                self.modals.close_edit_wallet_modal(ctx.ui.window);
            }
            ViewAction::CloseEditWalletModal(seq) => {
                self.modals.on_edit_wallet_dismissed(seq);
            }
            ViewAction::ManageListScrollDelta(d) => {
                let total = self.address_book.load().document.wallets.len();
                let dpr = ctx.ui.window.scale().value();
                self.modals.scroll_manage_by(d, total, dpr);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::ManageListScrollTo(off) => {
                let total = self.address_book.load().document.wallets.len();
                let dpr = ctx.ui.window.scale().value();
                self.modals.set_manage_scroll_px(off, total, dpr);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::ManageListViewportResized { height } => {
                self.modals.set_manage_list_viewport_h(height);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::OpenCreateBundleModal => {
                let book_snap = self.address_book.snapshot();
                self.modals.draft.editing_bundle = Some(None);
                self.modals.draft.bundle_name = SmolStr::default();
                self.modals.draft.bundle_color =
                    (book_snap.document.bundles.len() as u8) % COLOR_SLOT_COUNT;
                self.modals.draft.bundle_include_subs = false;
                self.modals.draft.bundle_members.clear();
                self.modals.draft.bundle_search = SmolStr::default();
                self.modals.draft.bundle_error = None;
                self.modals
                    .open_bundle_modal(&mut ctx.ui, &book_snap.document, &ctx.host.language);
            }
            ViewAction::BundleDraftName(v) => self.modals.draft.bundle_name = v,
            ViewAction::BundleDraftColor(c) => {
                self.modals.draft.bundle_color = c % COLOR_SLOT_COUNT;
                self.modals.sync_bundle_color(ctx.ui.window, &ctx.ui.theme);
            }
            ViewAction::BundleDraftToggleIncludeSubs => {
                self.modals.draft.bundle_include_subs = !self.modals.draft.bundle_include_subs;
                self.modals
                    .sync_bundle_include_subs(ctx.ui.window, &ctx.ui.theme);
            }
            ViewAction::BundleDraftSearchChanged(q) => {
                if self.modals.draft.bundle_search != q {
                    self.modals.draft.bundle_search = q;
                    self.modals
                        .sync_bundle_members_filter(ctx.ui.window, &ctx.ui.theme);
                }
            }
            ViewAction::BundleDraftToggleMember(addr) => {
                if let Some(pos) = self
                    .modals
                    .draft
                    .bundle_members
                    .iter()
                    .position(|a| *a == addr)
                {
                    self.modals.draft.bundle_members.remove(pos);
                } else {
                    self.modals.draft.bundle_members.push(addr);
                }
                self.modals.sync_bundle_member_toggle(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    addr,
                    &ctx.host.language,
                );
            }
            ViewAction::BundleDraftSave => {
                if let Some(id_opt) = self.modals.draft.editing_bundle.clone() {
                    let result = match id_opt {
                        None => self.address_book.create_bundle(BundleDraft {
                            name: self.modals.draft.bundle_name.clone(),
                            color_slot: self.modals.draft.bundle_color,
                            members: self.modals.draft.bundle_members.clone(),
                            include_sub_accounts: self.modals.draft.bundle_include_subs,
                        }),
                        Some(id) => self.address_book.update_bundle(
                            &id,
                            BundleEdit {
                                name: self.modals.draft.bundle_name.clone(),
                                color_slot: self.modals.draft.bundle_color,
                                members: self.modals.draft.bundle_members.clone(),
                                include_sub_accounts: self.modals.draft.bundle_include_subs,
                            },
                        ),
                    };
                    match result {
                        Ok(_) => {
                            self.modals.close_bundle_modal(ctx.ui.window);
                            self.dirty |= DirtyFlags::MODAL_SYNC;
                        }
                        Err(AddressBookError::InvalidBundleName) => {
                            self.modals.draft.bundle_error = Some((
                                AlertTone::Danger,
                                ctx.text("widget.hyperliquid_wallet.error.bundle_name_required"),
                            ));
                            self.modals
                                .sync_bundle_modal_error(ctx.ui.window, &ctx.ui.theme);
                        }
                        Err(AddressBookError::BundleLimitReached { max }) => {
                            let msg = ctx.host.language.translate().format(
                                "widget.hyperliquid_wallet.error.bundle_limit_reached",
                                &[("limit", &max)],
                            );
                            self.modals.draft.bundle_error = Some((AlertTone::Warning, msg));
                            self.modals
                                .sync_bundle_modal_error(ctx.ui.window, &ctx.ui.theme);
                        }
                        Err(err) => {
                            self.modals.draft.bundle_error =
                                Some((AlertTone::Danger, SmolStr::new(err.to_string())));
                            self.modals
                                .sync_bundle_modal_error(ctx.ui.window, &ctx.ui.theme);
                        }
                    }
                }
            }
            ViewAction::BundleDraftCancel => {
                self.modals.close_bundle_modal(ctx.ui.window);
            }
            ViewAction::CloseBundleModal(seq) => {
                self.modals.on_bundle_modal_dismissed(seq);
            }
            ViewAction::TogglePinWallet(addr) => {
                let current = self
                    .address_book
                    .load()
                    .document
                    .wallet(addr)
                    .is_some_and(|w| w.pinned);
                let _ = self.address_book.set_pinned(addr, !current);
            }
            ViewAction::TogglePinBundle(id) => {
                let current = self
                    .address_book
                    .load()
                    .document
                    .bundle(&id)
                    .is_some_and(|b| b.pinned);
                let _ = self.address_book.set_bundle_pinned(&id, !current);
            }
            ViewAction::RequestUpgradeWs(addr) => {
                match self
                    .address_book
                    .set_stream_mode(addr, WalletStreamMode::RealtimeWs)
                {
                    Ok(_) => {
                        self.coordinator.reconcile_slots();
                    }
                    Err(AddressBookError::WsSlotLimitReached { .. }) => {
                        let book = self.address_book.snapshot();
                        self.modals.open_swap_picker(
                            &mut ctx.ui,
                            addr,
                            &book.document,
                            &self.engine,
                            &ctx.host.language,
                        );
                    }
                    Err(_) => {}
                }
            }
            ViewAction::RequestDowngradeRest(addr) => {
                let _ = self
                    .address_book
                    .set_stream_mode(addr, WalletStreamMode::RestPoll);
                self.coordinator.reconcile_slots();
            }
            ViewAction::ConfirmSwapWsSlot { upgrade, downgrade } => {
                let _ = self.address_book.swap_ws_slot(upgrade, downgrade);
                self.modals.close_swap_picker(ctx.ui.window);
                self.coordinator.reconcile_slots();
            }
            ViewAction::CloseSwapModal(seq) => {
                self.modals.on_swap_dismissed(seq);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::CancelSwapModal => {
                self.modals.close_swap_picker(ctx.ui.window);
                self.dirty |= DirtyFlags::MODAL_SYNC;
            }
            ViewAction::RequestDeleteWallet(addr) => {
                let label = self
                    .address_book
                    .load()
                    .document
                    .wallet(addr)
                    .map_or_else(|| format_short_address(addr), |w| w.display_name());
                self.modals.open_delete_confirm(
                    &mut ctx.ui,
                    PendingDeleteTarget::Wallet {
                        address: addr,
                        label,
                    },
                    &ctx.host.language,
                );
            }
            ViewAction::RequestDeleteBundle(id) => {
                let name = self
                    .address_book
                    .load()
                    .document
                    .bundle(&id)
                    .map_or_else(|| SmolStr::new(id.as_str()), |b| b.name.clone());
                self.modals.open_delete_confirm(
                    &mut ctx.ui,
                    PendingDeleteTarget::Bundle { id, name },
                    &ctx.host.language,
                );
            }
            ViewAction::ConfirmDelete(target) => {
                self.modals.close_delete_confirm(ctx.ui.window);
                match target {
                    PendingDeleteTarget::Wallet { address, .. } => {
                        let _ = self.address_book.remove_wallet(address);
                    }
                    PendingDeleteTarget::Bundle { id, .. } => {
                        let _ = self.address_book.delete_bundle(&id);
                    }
                }
            }
            ViewAction::CancelDelete => {
                self.modals.close_delete_confirm(ctx.ui.window);
            }
            ViewAction::AlertToggleMaster => {
                self.config.alerts.enabled = !self.config.alerts.enabled;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertToggleToast => {
                self.config.alerts.toast_enabled = !self.config.alerts.toast_enabled;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertToggleSound => {
                self.config.alerts.sound_enabled = !self.config.alerts.sound_enabled;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertToggleLargeFill => {
                self.config.alerts.large_fill = !self.config.alerts.large_fill;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertTogglePositionFlip => {
                self.config.alerts.position_flip = !self.config.alerts.position_flip;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertToggleLiquidation => {
                self.config.alerts.liquidation = !self.config.alerts.liquidation;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertToggleLiqDistance => {
                self.config.alerts.liq_distance_warning = !self.config.alerts.liq_distance_warning;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertToggleTwap => {
                self.config.alerts.twap_lifecycle = !self.config.alerts.twap_lifecycle;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertToggleLargeTransfer => {
                self.config.alerts.large_transfer = !self.config.alerts.large_transfer;
                self.sync_alerts_after_change(ctx);
            }
            ViewAction::AlertSetMinNotional(usd) => {
                self.config.alerts.min_notional_usd = usd;
                self.config.alerts.sanitize();
                ctx.mark_config_dirty();
            }
            ViewAction::AlertSetLiqDistancePct(pct) => {
                self.config.alerts.liq_distance_threshold_pct = pct;
                self.config.alerts.sanitize();
                ctx.mark_config_dirty();
            }
        }
    }

    fn open_detail(&mut self, target: DetailTarget, ctx: &mut WidgetContext<'_>) {
        self.preview_card.hide(ctx.ui.window);
        self.cancel_preview_dwell();
        self.modals.dismiss_alerts_popover(ctx.ui.window);
        self.shell.dismiss_master_filter(ctx.ui.window);
        self.master_table.cancel_drag(ctx.ui.window);
        self.master_cards.cancel_drag(ctx.ui.window);

        if self.detail_target.as_ref() == Some(&target) {
            return;
        }
        let was_closed = self.detail_target.is_none();
        self.detail_target = Some(target);
        if was_closed {
            self.pending_post_layout_sync = true;
            ctx.ui.window.request_post_layout_sync();
        }
        self.focus_seq = self.focus_seq.saturating_add(1);
        self.viewport = self.viewport_state.update(self.viewport.pane_width, true);
        let book = self.address_book.snapshot();
        self.sync_active_sub_accounts(&book.document);

        self.table_hover_frozen = false;
        self.table_sort_deferred = false;
        self.scratch.set_hover_frozen(false, &[]);
        self.table
            .sync_hover_card(ctx.ui.window, &ctx.ui.theme, None, None);
        self.analytics
            .handle_hover_leave(ctx.ui.window, &ctx.ui.theme);

        self.dirty |= DirtyFlags::SHELL_CHROME
            | DirtyFlags::DETAIL_CHROME
            | DirtyFlags::LEFT_LIST
            | DirtyFlags::TOOLBAR_STATE
            | DirtyFlags::TABLE_PROJECTION
            | DirtyFlags::TABLE_LAYOUT
            | DirtyFlags::TABLE_VIEWPORT
            | DirtyFlags::CHART1_BASE
            | DirtyFlags::CHART2_RISK
            | DirtyFlags::CHART3_BASE
            | DirtyFlags::CHART4_BASE
            | DirtyFlags::FAULT_BANNERS
            | DirtyFlags::WS_SUBSCRIPTIONS;
    }

    fn close_detail(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.detail_target.is_none() {
            return;
        }
        self.detail_target = None;
        self.pending_post_layout_sync = true;
        ctx.ui.window.request_post_layout_sync();
        self.focus_seq = self.focus_seq.saturating_add(1);
        self.viewport = self.viewport_state.update(self.viewport.pane_width, false);
        let book = self.address_book.snapshot();
        self.sync_active_sub_accounts(&book.document);

        self.table_hover_frozen = false;
        self.table_sort_deferred = false;
        self.scratch.set_hover_frozen(false, &[]);
        self.table
            .sync_hover_card(ctx.ui.window, &ctx.ui.theme, None, None);
        self.analytics
            .handle_hover_leave(ctx.ui.window, &ctx.ui.theme);
        self.shell.dismiss_overflow(ctx.ui.window);

        self.dirty |= DirtyFlags::SHELL_CHROME
            | DirtyFlags::MASTER_PROJECTION
            | DirtyFlags::FAULT_BANNERS
            | DirtyFlags::WS_SUBSCRIPTIONS;
    }

    fn apply_reorder_in_band(
        &mut self,
        target: DetailTarget,
        anchor: DetailTarget,
        placement: ReorderPlacement,
    ) {
        match (target, anchor) {
            (DetailTarget::Wallet { address: src }, DetailTarget::Wallet { address: anc }) => {
                let _ = self
                    .address_book
                    .reorder_wallet_within_band(src, anc, placement);
            }
            (DetailTarget::Bundle(src), DetailTarget::Bundle(anc)) => {
                let _ = self
                    .address_book
                    .reorder_bundle_within_band(&src, &anc, placement);
            }
            _ => {}
        }
    }

    fn effective_analytics_series_mode(&self) -> AnalyticsSeriesMode {
        if self
            .detail_target
            .as_ref()
            .is_some_and(DetailTarget::is_bundle)
        {
            AnalyticsSeriesMode::CumulativePnl
        } else {
            self.config.analytics_series
        }
    }

    fn apply_role_notice(&mut self, role: HyperliquidUserRole, tr: &i18n::translate::Translate) {
        match role {
            HyperliquidUserRole::Agent { .. } => {
                self.modals.draft.notice = Some((
                    AlertTone::Warning,
                    tr.text("widget.hyperliquid_wallet.manage.role_check_agent_warning"),
                ));
            }
            HyperliquidUserRole::Missing => {
                self.modals.draft.notice = Some((
                    AlertTone::Warning,
                    tr.text("widget.hyperliquid_wallet.manage.role_check_missing_warning"),
                ));
            }
            _ => {}
        }
    }

    fn sync_alerts_after_change(&mut self, ctx: &mut WidgetContext<'_>) {
        ctx.mark_config_dirty();
        self.shell
            .sync_alerts_button(ctx.ui.window, self.config.alerts.enabled, &ctx.ui.theme);
        self.modals
            .sync_alerts_popover(ctx.ui.window, &ctx.ui.theme, &self.config.alerts);
    }

    fn open_or_sync_manage_modal(&mut self, ctx: &mut WidgetContext<'_>, now_ms: i64) {
        let book = self.address_book.snapshot();
        let slots = self.coordinator.slot_snapshot();
        let coord = Arc::clone(&self.coordinator);
        let stream_fn = |addr: EvmAddress| coord.effective_stream_status(addr);
        self.modals.open_manage_modal(
            &mut ctx.ui,
            &book.document,
            &slots,
            &stream_fn,
            now_ms,
            &ctx.host.language,
        );
    }

    fn open_target_context_menu(
        &self,
        ctx: &mut WidgetContext<'_>,
        target: DetailTarget,
        pos: LogicalPoint,
    ) {
        match target {
            DetailTarget::Bundle(bundle_id) => {
                self.open_bundle_context_menu(ctx, bundle_id, pos);
            }
            DetailTarget::Wallet { address } => {
                self.open_wallet_context_menu(ctx, address, pos);
            }
            DetailTarget::SubAccount { parent, sub } => {
                self.open_sub_account_context_menu(ctx, parent, sub, pos);
            }
        }
    }

    fn open_wallet_context_menu(
        &self,
        ctx: &mut WidgetContext<'_>,
        address: EvmAddress,
        pos: LogicalPoint,
    ) {
        let tr = ctx.host.language.translate();
        let book = self.address_book.load();
        let Some(entry) = book.document.wallet(address) else {
            return;
        };
        let is_ws = entry.stream_mode == WalletStreamMode::RealtimeWs;
        let is_pinned = entry.pinned;

        let items = vec![
            MenuEntry::Item(
                MenuItem::new(
                    "open",
                    tr.text("widget.hyperliquid_wallet.overview.open_detail"),
                )
                .icon(IconName::ChevronRight),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new(
                    if is_ws { "downgrade" } else { "upgrade" },
                    if is_ws {
                        tr.text("widget.hyperliquid_wallet.context.downgrade_rest")
                    } else {
                        tr.text("widget.hyperliquid_wallet.context.upgrade_ws")
                    },
                )
                .icon(if is_ws {
                    IconName::WifiSlash
                } else {
                    IconName::PlugsConnected
                }),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "pin",
                    if is_pinned {
                        tr.text("widget.hyperliquid_wallet.context.unpin_wallet")
                    } else {
                        tr.text("widget.hyperliquid_wallet.context.pin_wallet")
                    },
                )
                .icon(if is_pinned {
                    IconName::Pin
                } else {
                    IconName::PinFill
                }),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new(
                    "copy",
                    tr.text("widget.hyperliquid_wallet.context.copy_address"),
                )
                .icon(IconName::Copy),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "explorer",
                    tr.text("widget.hyperliquid_wallet.context.open_explorer"),
                )
                .icon(IconName::ExternalLink),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "retry",
                    tr.text("widget.hyperliquid_wallet.context.retry_wallet"),
                )
                .icon(IconName::Refresh),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new(
                    "edit",
                    tr.text("widget.hyperliquid_wallet.context.edit_wallet"),
                )
                .icon(IconName::PencilSimpleLine),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "delete",
                    tr.text("widget.hyperliquid_wallet.context.delete_wallet"),
                )
                .icon(IconName::Trash)
                .danger(true),
            ),
        ];

        let actions = Rc::clone(&self.actions);
        let dispatcher = ctx.host.dispatcher.clone();
        ContextMenu::new(items).open_at(&mut ctx.ui, pos, move |id| {
            let act = match id.as_str() {
                "open" => ViewAction::OpenDetail(DetailTarget::Wallet { address }),
                "upgrade" => ViewAction::RequestUpgradeWs(address),
                "downgrade" => ViewAction::RequestDowngradeRest(address),
                "pin" => ViewAction::TogglePinWallet(address),
                "copy" => ViewAction::ContextCopyAddress(address),
                "explorer" => ViewAction::ContextOpenAddressExplorer(address),
                "retry" => ViewAction::RetryWallet(address),
                "edit" => ViewAction::OpenManageModalEditWallet(address),
                "delete" => ViewAction::RequestDeleteWallet(address),
                _ => return,
            };
            push_action(&actions, &dispatcher, act);
        });
    }

    fn open_bundle_context_menu(
        &self,
        ctx: &mut WidgetContext<'_>,
        bundle_id: BundleId,
        pos: LogicalPoint,
    ) {
        let tr = ctx.host.language.translate();
        let is_pinned = self
            .address_book
            .load()
            .document
            .bundle(&bundle_id)
            .is_some_and(|b| b.pinned);
        let items = vec![
            MenuEntry::Item(
                MenuItem::new(
                    "open",
                    tr.text("widget.hyperliquid_wallet.overview.open_detail"),
                )
                .icon(IconName::ChevronRight),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new(
                    "pin",
                    if is_pinned {
                        tr.text("widget.hyperliquid_wallet.context.unpin_wallet")
                    } else {
                        tr.text("widget.hyperliquid_wallet.context.pin_wallet")
                    },
                )
                .icon(if is_pinned {
                    IconName::Pin
                } else {
                    IconName::PinFill
                }),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "edit",
                    tr.text("widget.hyperliquid_wallet.manage.bundle_edit"),
                )
                .icon(IconName::PencilSimpleLine),
            ),
            MenuEntry::Item(
                MenuItem::new("delete", tr.text("widget.hyperliquid_wallet.manage.delete"))
                    .icon(IconName::Trash)
                    .danger(true),
            ),
        ];
        let actions = Rc::clone(&self.actions);
        let dispatcher = ctx.host.dispatcher.clone();
        ContextMenu::new(items).open_at(&mut ctx.ui, pos, move |id| {
            let act = match id.as_str() {
                "open" => ViewAction::OpenDetail(DetailTarget::Bundle(bundle_id.clone())),
                "pin" => ViewAction::TogglePinBundle(bundle_id.clone()),
                "edit" => ViewAction::OpenManageModalEditBundle(bundle_id.clone()),
                "delete" => ViewAction::RequestDeleteBundle(bundle_id.clone()),
                _ => return,
            };
            push_action(&actions, &dispatcher, act);
        });
    }

    fn open_sub_account_context_menu(
        &self,
        ctx: &mut WidgetContext<'_>,
        parent: EvmAddress,
        sub: EvmAddress,
        pos: LogicalPoint,
    ) {
        let tr = ctx.host.language.translate();
        let items = vec![
            MenuEntry::Item(
                MenuItem::new(
                    "open",
                    tr.text("widget.hyperliquid_wallet.overview.open_detail"),
                )
                .icon(IconName::ChevronRight),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new(
                    "copy",
                    tr.text("widget.hyperliquid_wallet.context.copy_address"),
                )
                .icon(IconName::Copy),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "explorer",
                    tr.text("widget.hyperliquid_wallet.context.open_explorer"),
                )
                .icon(IconName::ExternalLink),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "retry",
                    tr.text("widget.hyperliquid_wallet.context.retry_wallet"),
                )
                .icon(IconName::Refresh),
            ),
        ];
        let actions = Rc::clone(&self.actions);
        let dispatcher = ctx.host.dispatcher.clone();
        ContextMenu::new(items).open_at(&mut ctx.ui, pos, move |id| {
            let act = match id.as_str() {
                "open" => ViewAction::OpenDetail(DetailTarget::SubAccount { parent, sub }),
                "copy" => ViewAction::ContextCopyAddress(sub),
                "explorer" => ViewAction::ContextOpenAddressExplorer(sub),
                "retry" => ViewAction::RetryTarget(DetailTarget::SubAccount { parent, sub }),
                _ => return,
            };
            push_action(&actions, &dispatcher, act);
        });
    }

    fn open_table_row_context_menu(
        &self,
        ctx: &mut WidgetContext<'_>,
        key: crate::model::RowKey,
        pos: LogicalPoint,
    ) {
        let Some(row) = self.table.find_row(key).cloned() else {
            return;
        };
        let tr = ctx.host.language.translate();
        let mut items = Vec::new();
        if let (Some(_), Some(coin)) = (&row.listing, &row.coin) {
            items.push(MenuEntry::Item(
                MenuItem::new(
                    "publish",
                    tr.format(
                        "widget.hyperliquid_wallet.context.publish_instrument",
                        &[("coin", &coin.as_str())],
                    ),
                )
                .icon(IconName::Link),
            ));
        }
        if let Some(coin) = &row.coin {
            items.push(MenuEntry::Item(
                MenuItem::new(
                    "filter_coin",
                    tr.format(
                        "widget.hyperliquid_wallet.context.filter_coin",
                        &[("coin", &coin.as_str())],
                    ),
                )
                .icon(IconName::Filter),
            ));
            if !self.warm.per_tab_search[self.detail_tab.index()].is_empty() {
                items.push(MenuEntry::Item(
                    MenuItem::new(
                        "clear_filter",
                        tr.text("widget.hyperliquid_wallet.context.clear_coin_filter"),
                    )
                    .icon(IconName::FilterOff),
                ));
            }
            items.push(MenuEntry::Item(
                MenuItem::new(
                    "copy_coin",
                    tr.format(
                        "widget.hyperliquid_wallet.context.copy_coin",
                        &[("coin", &coin.as_str())],
                    ),
                )
                .icon(IconName::Copy),
            ));
        }
        items.push(MenuEntry::Divider);
        items.push(MenuEntry::Item(
            MenuItem::new(
                "copy_addr",
                tr.text("widget.hyperliquid_wallet.context.copy_address"),
            )
            .icon(IconName::Copy),
        ));
        items.push(MenuEntry::Item(
            MenuItem::new(
                "open_addr",
                tr.text("widget.hyperliquid_wallet.context.open_explorer"),
            )
            .icon(IconName::ExternalLink),
        ));
        if row.tx_hash.is_some() {
            items.push(MenuEntry::Item(
                MenuItem::new(
                    "copy_tx",
                    tr.text("widget.hyperliquid_wallet.context.copy_tx"),
                )
                .icon(IconName::Copy),
            ));
            items.push(MenuEntry::Item(
                MenuItem::new(
                    "open_tx",
                    tr.text("widget.hyperliquid_wallet.context.open_tx_explorer"),
                )
                .icon(IconName::ExternalLink),
            ));
        }

        let actions = Rc::clone(&self.actions);
        let dispatcher = ctx.host.dispatcher.clone();
        ContextMenu::new(items).open_at(&mut ctx.ui, pos, move |id| {
            let act = match id.as_str() {
                "publish" => match row.listing.clone() {
                    Some(lk) => ViewAction::ContextPublishInstrument(lk),
                    None => return,
                },
                "filter_coin" => match row.coin.clone() {
                    Some(c) => ViewAction::ContextFilterCoin(c),
                    None => return,
                },
                "clear_filter" => ViewAction::ContextClearCoinFilter,
                "copy_coin" => match row.coin.clone() {
                    Some(c) => ViewAction::ContextCopyCoin(c),
                    None => return,
                },
                "copy_addr" => ViewAction::ContextCopyAddress(row.wallet),
                "open_addr" => ViewAction::ContextOpenAddressExplorer(row.wallet),
                "copy_tx" => match row.tx_hash {
                    Some(h) => ViewAction::ContextCopyTx(h),
                    None => return,
                },
                "open_tx" => match row.tx_hash {
                    Some(h) => ViewAction::ContextOpenTxExplorer(h),
                    None => return,
                },
                _ => return,
            };
            push_action(&actions, &dispatcher, act);
        });
    }

    fn flush_dirty(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.dirty.is_empty() {
            return;
        }
        let mut dirty = self.dirty;
        self.dirty = DirtyFlags::empty();

        if dirty == DirtyFlags::LIVE_FEED_APPEND {
            let new_events = std::mem::take(&mut self.pending_live_feed_events);
            if self.live_feed_incremental_valid
                && !new_events.is_empty()
                && let Some(target) = self.detail_target.as_ref()
                && self.detail_tab == DomainTab::Activity
                && self.config.activity_subtab == ActivitySubTab::LiveFeed
            {
                let book_snap = self.address_book.snapshot();
                let book = &book_snap.document;
                if !book.wallets.is_empty() {
                    let new_rows = build_live_feed_rows_from_events(
                        &new_events,
                        LiveFeedProjectionCtx {
                            target,
                            book,
                            engine: &self.engine,
                            feed_category: self.warm.feed_category_filter,
                            tz: self.last_tz,
                            tr: ctx.host.language.translate(),
                        },
                        &mut self.scratch,
                    );
                    if !new_rows.is_empty() {
                        let sort = SortSpec {
                            column: default_sort_column(TableKind::LiveFeed),
                            direction: SortDirection::Desc,
                        };
                        let q = self.warm.per_tab_search[DomainTab::Activity.index()].clone();
                        self.table.prepend_live_feed_rows(
                            new_rows,
                            ACTIVITY_RING_CAP,
                            sort,
                            q.as_str(),
                            &mut self.scratch,
                        );
                        let now_s = ctx.ui.window.clock_s();
                        self.table.sync_viewport_and_rows(
                            &mut ctx.ui,
                            self.engine.flash_mut(),
                            self.viewport.width_tier,
                            "widget.hyperliquid_wallet.empty.no_activity",
                            now_s,
                            &ctx.host.language,
                        );
                    }
                }
                return;
            }
            dirty = DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
        }

        if dirty.contains(DirtyFlags::LIVE_FEED_APPEND) {
            dirty.remove(DirtyFlags::LIVE_FEED_APPEND);
            self.pending_live_feed_events.clear();
            dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
        }

        if dirty.contains(DirtyFlags::WS_SUBSCRIPTIONS)
            && let Some(lease) = &self.pane_lease
        {
            lease.update(self.current_pane_interest(ctx.is_visible()));
        }

        let now_ms = self.clock.now_ms();
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.window.reduce_motion() || ctx.ui.theme.config.reduce_motion;
        let book_snap = self.address_book.snapshot();
        let book = &book_snap.document;
        let need_slot_snap = dirty.contains(DirtyFlags::MODAL_SYNC);
        let slot_snap = if need_slot_snap {
            self.coordinator.slot_snapshot()
        } else {
            WsSlotAllocationSnapshot::default()
        };
        let coord = Arc::clone(&self.coordinator);
        let stream_fn = |addr: EvmAddress| coord.effective_stream_status(addr);

        let dex_options = if dirty.intersects(
            DirtyFlags::SHELL_CHROME | DirtyFlags::DETAIL_CHROME | DirtyFlags::TOOLBAR_STATE,
        ) {
            self.detail_target
                .as_ref()
                .map(|t| self.engine.collect_target_dexes(t, book))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let venue_loaded = self.coordinator.is_venue_loaded();
        let (failed_wallet_count, focused_first_fault) =
            if dirty.contains(DirtyFlags::FAULT_BANNERS) {
                let mut count = 0usize;
                for w in &book.wallets {
                    if self
                        .engine
                        .state(w.address)
                        .is_some_and(|s| s.faults.has_failures())
                    {
                        count += 1;
                    }
                }
                let first_fault = self
                    .detail_target
                    .as_ref()
                    .and_then(DetailTarget::ws_target_addr)
                    .and_then(|a| self.engine.state(a))
                    .and_then(|st| {
                        st.faults
                            .failed_endpoints()
                            .into_iter()
                            .next()
                            .map(|(k, err)| (SmolStr::new_static(k.display_name()), err))
                    });
                (count, first_fault)
            } else {
                (0, None)
            };

        let shell_input = ShellSyncInput {
            config: &self.config,
            book,
            book_gen: book_snap.generation,
            engine: &self.engine,
            detail_target: self.detail_target.as_ref(),
            detail_tab: self.detail_tab,
            expanded_sub_wallets: &self.expanded_sub_wallets,
            viewport: self.viewport,
            master_search: self.warm.master_search.as_str(),
            dex_filter: self.warm.dex_filter.as_deref(),
            dex_options: &dex_options,
            coin_search: self.warm.per_tab_search[self.detail_tab.index()].as_str(),
            feed_category: self.warm.feed_category_filter,
            venue_loaded,
            failed_wallet_count,
            focused_first_fault,
            lang: &ctx.host.language,
        };

        if dirty.intersects(
            DirtyFlags::SHELL_CHROME | DirtyFlags::DETAIL_CHROME | DirtyFlags::TOOLBAR_STATE,
        ) {
            self.shell.sync_layout_and_chrome(&mut ctx.ui, &shell_input);
        }

        if dirty.contains(DirtyFlags::FAULT_BANNERS) {
            self.shell
                .sync_fault_banners(ctx.ui.window, &ctx.ui.theme, &shell_input);
        }

        if self.detail_target.is_none() {
            let need_proj = dirty.contains(DirtyFlags::MASTER_PROJECTION);
            let need_vp = dirty.contains(DirtyFlags::MASTER_VIEWPORT);
            if !book.wallets.is_empty() && (need_proj || need_vp) {
                let show_cards = self.config.overview_view_mode == OverviewViewMode::Cards;
                self.master_table.set_visible(ctx.ui.window, !show_cards);
                self.master_cards.set_visible(ctx.ui.window, show_cards);

                if !self.pending_post_layout_sync {
                    if need_proj {
                        self.master_data_rev = self.master_data_rev.wrapping_add(1);
                    }
                    let mode_sub_diff = self.last_master_proj_cards != Some(show_cards)
                        && !self.expanded_sub_wallets.is_empty();
                    if need_proj || self.last_master_proj_cards.is_none() || mode_sub_diff {
                        self.last_master_proj_cards = Some(show_cards);
                        self.master_proj_rev = self.master_proj_rev.wrapping_add(1);
                        self.engine.project_master(
                            &MasterProjectionQuery {
                                book,
                                sort_col: self.config.master_sort_column,
                                sort_dir: self.config.master_sort_dir,
                                tag_filter: self.config.master_tag_filter.as_deref(),
                                search_query: self.warm.master_search.as_str(),
                                bundles_collapsed: self.config.bundles_collapsed,
                                wallets_collapsed: self.config.wallets_collapsed,
                                expanded_subs: (!show_cards).then_some(&self.expanded_sub_wallets),
                                include_section_headers: true,
                            },
                            &mut self.master_projection,
                        );
                    }

                    if show_cards {
                        let can_reorder = self.config.master_sort_column.is_none()
                            && self.config.master_tag_filter.is_none()
                            && self.warm.master_search.trim().is_empty();
                        self.master_cards.sync(
                            &mut ctx.ui,
                            MasterCardsSyncInput {
                                book,
                                engine: &mut self.engine,
                                projection: &self.master_projection,
                                proj_rev: self.master_proj_rev,
                                data_rev: self.master_data_rev,
                                can_reorder_manual: can_reorder,
                                stream_lookup: &stream_fn,
                                now_ms,
                                now_s,
                                reduce_motion,
                                scroll_y: self.warm.master_scroll_y,
                                stage_size: self.body_size,
                                lang: &ctx.host.language,
                            },
                        );
                    } else {
                        self.master_table.sync(
                            &mut ctx.ui,
                            MasterTableSyncInput {
                                book,
                                engine: &mut self.engine,
                                projection: &self.master_projection,
                                proj_rev: self.master_proj_rev,
                                data_rev: self.master_data_rev,
                                sort_col: self.config.master_sort_column,
                                sort_dir: self.config.master_sort_dir,
                                tier: self.viewport.master_table_tier,
                                stream_lookup: &stream_fn,
                                now_ms,
                                now_s,
                                reduce_motion,
                                scroll_y: self.warm.master_scroll_y,
                                lang: &ctx.host.language,
                            },
                        );
                    }
                    if need_proj {
                        self.preview_card.refresh_if_visible(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            book,
                            &self.engine,
                            ctx.host.language.translate(),
                        );
                    }
                }
            }
        } else if let Some(target) = self.detail_target.clone() {
            let left_vis = self.viewport.left_list_visible;
            self.left_list.set_visible(ctx.ui.window, left_vis);
            if left_vis && !self.pending_post_layout_sync && dirty.contains(DirtyFlags::LEFT_LIST) {
                if self.left_list_proj_dirty {
                    self.left_list_proj_dirty = false;
                    self.left_list_proj_rev = self.left_list_proj_rev.wrapping_add(1);
                    self.left_list_data_rev = self.left_list_data_rev.wrapping_add(1);
                    self.engine.project_master(
                        &MasterProjectionQuery {
                            book,
                            sort_col: None,
                            sort_dir: SortDirection::Desc,
                            tag_filter: None,
                            search_query: self.warm.left_list_search.as_str(),
                            bundles_collapsed: self.config.bundles_collapsed,
                            wallets_collapsed: self.config.wallets_collapsed,
                            expanded_subs: Some(&self.expanded_sub_wallets),
                            include_section_headers: true,
                        },
                        &mut self.left_list_projection,
                    );
                }
                self.left_list.sync(
                    &mut ctx.ui,
                    LeftListSyncInput {
                        book,
                        engine: &self.engine,
                        projection: &self.left_list_projection,
                        proj_rev: self.left_list_proj_rev,
                        data_rev: self.left_list_data_rev,
                        active_target: Some(&target),
                        search_query: self.warm.left_list_search.as_str(),
                        stream_lookup: &stream_fn,
                        now_ms,
                        scroll_y: self.warm.left_list_scroll_y,
                        lang: &ctx.host.language,
                    },
                );
            }

            let is_empty_bundle = matches!(
                &target,
                DetailTarget::Bundle(bid) if book.bundle(bid).is_some_and(|b| b.members.is_empty())
            );
            if !is_empty_bundle {
                match self.detail_tab {
                    DomainTab::Positions | DomainTab::Orders | DomainTab::Activity => {
                        let full_proj = dirty.contains(DirtyFlags::TABLE_PROJECTION);
                        let values_only = !full_proj && dirty.contains(DirtyFlags::TABLE_VALUES);
                        let need_layout = dirty.contains(DirtyFlags::TABLE_LAYOUT);
                        let need_vp =
                            dirty.contains(DirtyFlags::TABLE_VIEWPORT) || full_proj || values_only;
                        let allow_resort = std::mem::take(&mut self.table_values_may_resort);

                        if full_proj || values_only || need_layout || need_vp {
                            let kind = active_table_kind(
                                self.detail_tab,
                                self.config.positions_subtab,
                                self.config.orders_subtab,
                                self.config.activity_subtab,
                            )
                            .unwrap_or(TableKind::Perps);
                            let mut empty_key = "widget.hyperliquid_wallet.empty.no_positions";
                            if full_proj || values_only {
                                let activity_slice = self.activity_cache.make_contiguous();
                                let (rows, staking, ekey) = self.coordinator.read_state(|s| {
                                    build_table_rows(
                                        BuildTableRowsInput {
                                            tab: self.detail_tab,
                                            pos_sub: self.config.positions_subtab,
                                            ord_sub: self.config.orders_subtab,
                                            act_sub: self.config.activity_subtab,
                                            target: &target,
                                            book,
                                            engine: &self.engine,
                                            histories: &s.wallet_histories,
                                            activity_ring: activity_slice,
                                            dex_filter: self.warm.dex_filter.as_deref(),
                                            dust: self.config.dust_filter,
                                            feed_category: self.warm.feed_category_filter,
                                            now_ms,
                                            tz: self.last_tz,
                                            tr: ctx.host.language.translate(),
                                        },
                                        &mut self.scratch,
                                    )
                                });
                                empty_key = ekey;
                                self.table.sync_staking_summary(
                                    ctx.ui.window,
                                    &ctx.ui.theme,
                                    &staking,
                                );
                                let sort = self.config.sort_prefs.get(kind).unwrap_or(SortSpec {
                                    column: default_sort_column(kind),
                                    direction: SortDirection::Desc,
                                });
                                let q = self.warm.per_tab_search[self.detail_tab.index()].clone();
                                if full_proj {
                                    bump_counter(|c| c.full_projections += 1);
                                    let cols = table_columns(
                                        self.detail_tab,
                                        self.config.positions_subtab,
                                        self.config.orders_subtab,
                                        self.config.activity_subtab,
                                        !target.is_single_account(),
                                    );
                                    self.table.set_data_and_project(
                                        ctx.ui.window,
                                        kind,
                                        cols,
                                        rows,
                                        sort,
                                        q.as_str(),
                                        &mut self.scratch,
                                    );
                                    self.live_feed_incremental_valid = self.detail_tab
                                        == DomainTab::Activity
                                        && self.config.activity_subtab == ActivitySubTab::LiveFeed;
                                } else {
                                    self.table.update_values_preserving_order(
                                        rows,
                                        sort,
                                        q.as_str(),
                                        allow_resort,
                                        &mut self.scratch,
                                    );
                                }
                            }
                            if need_layout || full_proj {
                                self.table.sync_layout_and_header(
                                    &mut ctx.ui,
                                    self.viewport.width_tier,
                                    &ctx.host.language,
                                    !need_vp,
                                );
                            }
                            if need_vp {
                                self.table.sync_viewport_and_rows(
                                    &mut ctx.ui,
                                    self.engine.flash_mut(),
                                    self.viewport.width_tier,
                                    empty_key,
                                    now_s,
                                    &ctx.host.language,
                                );
                            }
                        }
                    }
                    DomainTab::Analytics
                        if dirty.intersects(
                            DirtyFlags::CHART1_BASE
                                | DirtyFlags::CHART2_RISK
                                | DirtyFlags::CHART3_BASE
                                | DirtyFlags::CHART4_BASE,
                        ) =>
                    {
                        self.recompute_analytics_cache(&target, book, now_ms);
                        let series_mode = self.effective_analytics_series_mode();
                        let an_in = AnalyticsSyncInput {
                            is_single_wallet: target.is_single_account(),
                            series_mode,
                            show_drawdown: self.config.analytics_show_drawdown,
                            width_tier: self.viewport.width_tier,
                            output: &self.analytics_cache,
                            exposure: &self.exposure_cache,
                            wallet_rows: &self.bundle_compare_cache,
                            tz: self.last_tz,
                            lang: &ctx.host.language,
                        };
                        self.analytics.sync_all(&mut ctx.ui, &an_in);
                    }
                    _ => {}
                }
            }
        }

        if dirty.contains(DirtyFlags::MODAL_SYNC) && self.modals.is_manage_open() {
            self.modals.sync_manage_modal(
                &mut ctx.ui,
                book,
                &slot_snap,
                &stream_fn,
                now_ms,
                &ctx.host.language,
            );
        }
    }

    fn recompute_analytics_cache(
        &mut self,
        target: &DetailTarget,
        book: &AddressBookDocument,
        now_ms: i64,
    ) {
        let addrs = self.engine.resolve_target_addresses(target, book);
        let mut states_ref = Vec::with_capacity(addrs.len());
        let mut single_portfolio = None;

        self.bundle_compare_cache.clear();
        for &addr in &addrs {
            if let Some(st) = self.engine.state(addr) {
                if addrs.len() == 1 {
                    single_portfolio = st.portfolio.as_ref();
                }
                states_ref.push(st);
            }
            if addrs.len() > 1 {
                let display_name = book
                    .wallet(addr)
                    .map(|w| w.display_name())
                    .unwrap_or_else(|| format_short_address(addr));
                let metrics = self.engine.account_metrics(addr).unwrap_or_default();
                self.bundle_compare_cache.push(BundleComparisonRow {
                    display_name,
                    metrics,
                });
            }
        }
        let price_fn = |k: &str| self.engine.mark_price(k);
        self.analytics_cache = self.coordinator.read_state(|s| {
            if addrs.len() == 1 {
                let hist = s.wallet_histories.get(&addrs[0]);
                let fills = hist.map_or(&[][..], |h| h.fills.as_slice());
                let funding = hist.map_or(&[][..], |h| h.funding.as_slice());
                let ledger = hist.map_or(&[][..], |h| h.ledger.as_slice());
                compute_portfolio_analytics(
                    fills,
                    funding,
                    ledger,
                    single_portfolio,
                    self.config.analytics_range,
                    self.config.analytics_scope,
                    now_ms,
                    &price_fn,
                )
            } else {
                let mut all_fills = Vec::new();
                let mut all_funding = Vec::new();
                let mut all_ledger = Vec::new();
                for &addr in &addrs {
                    if let Some(hist) = s.wallet_histories.get(&addr) {
                        all_fills.extend(hist.fills.iter().cloned());
                        all_funding.extend(hist.funding.iter().cloned());
                        all_ledger.extend(hist.ledger.iter().cloned());
                    }
                }
                compute_portfolio_analytics(
                    &all_fills,
                    &all_funding,
                    &all_ledger,
                    None,
                    self.config.analytics_range,
                    self.config.analytics_scope,
                    now_ms,
                    &price_fn,
                )
            }
        });
        self.exposure_cache = compute_exposure_risk(states_ref, &price_fn);
    }
}

const fn default_sort_column(kind: TableKind) -> u8 {
    match kind {
        TableKind::Perps => 2,
        TableKind::Spot => 5,
        TableKind::VaultsAndStaking | TableKind::BorrowLend => 1,
        TableKind::OpenOrders => 2,
        TableKind::Twap => 3,
        TableKind::HistoricalOrders
        | TableKind::LiveFeed
        | TableKind::Fills
        | TableKind::Funding
        | TableKind::Ledger => 0,
    }
}

impl Widget for HyperliquidWalletWidget {
    type Config = HyperliquidWalletConfig;
    type Warm = HyperliquidWalletWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WIDGET_ID,
        "widget.names.hyperliquid_wallet",
        WidgetCategory::Wallets,
        IconName::BrandHyperliquid,
        HYPERLIQUID_WALLET_SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.hyperliquid_wallet")
    .with_instrument_role(InstrumentRole::PublishOnly(
        InstrumentCapabilitySpec::new(CapabilityId::Tickers).with_venue(VenueId::Hyperliquid),
    ))
    .with_min_size(360.0, 280.0)
    .with_sound_cues(HYPERLIQUID_WALLET_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        config.sanitize();
        let warm = init.warm.unwrap_or_default();

        let address_book = ctx
            .host
            .services
            .get_or_insert_with(|| Arc::new(HyperliquidAddressBookStore::in_memory_empty()));
        let sources = CoordinatorSources {
            wallet_source: ctx.host.service::<dyn HyperliquidWalletSource>(),
            market_source: ctx.host.service::<dyn MarketDataSource>(),
            catalog: ctx.host.service::<dyn CatalogReader>(),
            venue_directory: ctx.host.service::<dyn VenueDirectory>(),
        };
        let clock: Arc<dyn WalletClock> = ctx
            .host
            .service::<dyn WalletClock>()
            .unwrap_or_else(|| Arc::new(SystemWalletClock));
        let book_for_coord = Arc::clone(&address_book);
        let clock_for_coord = Arc::clone(&clock);
        let coordinator = ctx.host.services.get_or_insert_with(|| {
            HyperliquidWalletCoordinator::new(
                CoordinatorConfig::default(),
                ctx.host.runtime.clone(),
                book_for_coord,
                sources,
                Some(clock_for_coord),
            )
        });
        if ctx.host.venue_states.is_loaded(VenueId::Hyperliquid) {
            coordinator.set_venue_loaded(true);
        }

        let book_snap = address_book.snapshot();
        let mut engine = WalletEngine::new();
        engine.sync_address_book(&book_snap.document);

        let book_waker = Some(address_book.register_waker(ctx.host.dispatcher.clone()));
        let coord_waker = Some(coordinator.register_waker(ctx.host.dispatcher.clone()));

        let pane_lease = Some(coordinator.register_pane(PaneInterest {
            visible: ctx.is_visible(),
            inspected: None,
            active_tab: DomainTab::Positions,
            orders_subtab: config.orders_subtab,
            history_window: config.history_window,
            focus_seq: 1,
        }));

        let actions: ActionSink = Rc::new(RefCell::new(Vec::with_capacity(16)));
        let dispatcher = ctx.host.dispatcher.clone();

        let shell = ShellDom::mount(
            init.header_slot,
            init.body_slot,
            &mut ctx.ui,
            &ctx.host.language,
            &config,
            Rc::clone(&actions),
            dispatcher.clone(),
        );
        let body_root = shell.body_root();

        let mut master_table = MasterTableView::mount(
            shell.master_table_host(),
            &mut ctx.ui,
            &ctx.host.language,
            &actions,
            &dispatcher,
        );
        master_table.attach_escape_handler(ctx.ui.window, body_root);
        master_table.set_scroll_y(ctx.ui.window, warm.master_scroll_y);

        let init_show_cards = config.overview_view_mode == OverviewViewMode::Cards;
        master_table.set_visible(ctx.ui.window, !init_show_cards);
        let mut master_cards = MasterCardsView::mount(
            shell.master_cards_host(),
            &mut ctx.ui,
            &ctx.host.language,
            &actions,
            &dispatcher,
        );
        master_cards.attach_escape_handler(ctx.ui.window, body_root);
        master_cards.set_visible(ctx.ui.window, init_show_cards);

        let mut left_list = LeftListView::mount(
            shell.left_list_host(),
            &mut ctx.ui,
            &ctx.host.language,
            &actions,
            &dispatcher,
        );
        left_list.set_scroll_y(ctx.ui.window, warm.left_list_scroll_y);

        let preview_card = PreviewCardView::mount(&mut ctx.ui, body_root);

        let mut table = TableView::mount(
            shell.table_host(),
            &mut ctx.ui,
            &ctx.host.language,
            Rc::clone(&actions),
            dispatcher.clone(),
        );
        table.set_scroll_y(ctx.ui.window, warm.table_scroll_y);

        let analytics = AnalyticsView::mount(
            shell.analytics_host(),
            &mut ctx.ui,
            &ctx.host.language,
            Rc::clone(&actions),
            dispatcher.clone(),
        );
        let modals = ModalsHost::new(Rc::clone(&actions), dispatcher);

        let mut viewport_state = ViewportState::default();
        let init_vp = ctx.ui.window.viewport();
        let init_w = init_vp.width.0.max(360.0);
        let viewport = viewport_state.update(init_w, false);
        let alert_engine = WalletAlertEngine::from_watermarks(warm.alert_watermarks.clone());
        let last_tz = ctx.host.current_time_zone(ctx.reactive);
        let last_venue_gen = ctx.host.venue_tracker_generation();

        let mut widget = Self {
            config,
            warm,
            address_book,
            coordinator,
            clock,
            engine,
            alert_engine,
            sound_throttle: WalletSoundThrottle::new(),
            viewport_state,
            viewport,
            body_size: init_vp,
            last_win_vp: init_vp,
            win_pane_margin_w: 0.0,
            win_pane_margin_h: 0.0,
            detail_table_margin_h: 66.0,
            left_list_margin_h: 33.0,
            last_synced_left_list_h: 0.0,
            dirty: DirtyFlags::all() - DirtyFlags::LOCALE_OR_THEME,
            pane_lease,
            book_waker,
            coord_waker,
            preview_dwell_abort: None,
            focus_seq: 1,
            last_book_gen: book_snap.generation,
            last_coord_gens: CoordinatorGenerations::default(),
            last_wallet_core_revs: AHashMap::new(),
            last_wallet_hist_revs: AHashMap::new(),
            pending_role_check_wallet: None,
            last_venue_gen,
            last_tz,
            last_seen_activity_seq: 0,
            last_ingested_activity_seq: 0,
            was_visible: ctx.is_visible(),
            detail_target: None,
            detail_tab: DomainTab::Positions,
            expanded_sub_wallets: AHashSet::new(),
            master_projection: MasterProjection::default(),
            master_proj_rev: 0,
            master_data_rev: 1,
            last_master_proj_cards: None,
            left_list_projection: MasterProjection::default(),
            left_list_proj_rev: 0,
            left_list_data_rev: 1,
            left_list_proj_dirty: true,
            bundle_compare_cache: Vec::new(),
            activity_cache: VecDeque::new(),
            pending_live_feed_events: Vec::new(),
            live_feed_incremental_valid: false,
            analytics_cache: PortfolioAnalyticsOutput::default(),
            exposure_cache: ExposureRiskSummary::default(),
            table_hover_frozen: false,
            table_sort_deferred: false,
            table_values_may_resort: false,
            pending_post_layout_sync: false,
            pending_resize_viewport_sync: false,
            scratch: ProjectionScratch::new(),
            actions,
            shell,
            master_table,
            master_cards,
            left_list,
            preview_card,
            table,
            analytics,
            modals,
        };
        widget.sync_from_shared(ctx);
        widget.flush_dirty(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let visible = ctx.is_visible();
        if visible != self.was_visible {
            self.was_visible = visible;
            if let Some(lease) = &self.pane_lease {
                lease.update(self.current_pane_interest(visible));
            }
            if !visible {
                self.preview_card.hide(ctx.ui.window);
                self.cancel_preview_dwell();
                return;
            }
            self.dirty |= DirtyFlags::MASTER_PROJECTION | DirtyFlags::LEFT_LIST;
        }
        if !visible {
            return;
        }

        if self.preview_card.has_pending() {
            let now_s = ctx.ui.window.clock_s();
            if self
                .preview_card
                .next_dwell_deadline_s()
                .is_some_and(|dl| now_s >= dl)
            {
                let book = self.address_book.snapshot();
                self.preview_card.tick_dwell(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    now_s,
                    &book.document,
                    &self.engine,
                    ctx.host.language.translate(),
                );
                if !self.preview_card.has_pending() {
                    self.cancel_preview_dwell();
                }
            }
        } else if self.preview_card.is_visible() && ctx.ui.window.active_tooltip().is_some() {
            self.preview_card.hide(ctx.ui.window);
        }

        let win_vp = ctx.ui.window.viewport();
        if (win_vp.width.0 - self.last_win_vp.width.0).abs() > 0.5
            || (win_vp.height.0 - self.last_win_vp.height.0).abs() > 0.5
        {
            let full_width = self.last_win_vp.width.0 > 1.0
                && (self.body_size.width.0 + self.win_pane_margin_w - self.last_win_vp.width.0)
                    .abs()
                    <= 4.0;
            self.last_win_vp = win_vp;
            if full_width && win_vp.width.0.is_finite() && win_vp.width.0 > 1.0 {
                self.actions.borrow_mut().retain(|act| {
                    !matches!(
                        act,
                        ViewAction::BodyResized { .. }
                            | ViewAction::MasterTableViewportResized
                            | ViewAction::MasterCardsViewportResized
                            | ViewAction::TableViewportResized { .. }
                    )
                });
                let est_w = (win_vp.width.0 - self.win_pane_margin_w).max(1.0);
                let est_h = (win_vp.height.0 - self.win_pane_margin_h).max(1.0);
                self.body_size = LogicalSize::new(ui::math::px(est_w), ui::math::px(est_h));
                let next = self
                    .viewport_state
                    .update(est_w, self.detail_target.is_some());
                let prev = self.viewport;
                self.viewport = next;
                if self.detail_target.is_none() {
                    if next.master_toolbar_compact != prev.master_toolbar_compact {
                        self.dirty |= DirtyFlags::SHELL_CHROME;
                    }
                    self.pending_resize_viewport_sync = true;
                    ctx.ui.window.request_post_layout_sync();
                } else {
                    let est_table_w = if next.left_list_visible {
                        (est_w - crate::viewport::LEFT_LIST_WIDTH_PX - 1.0).max(1.0)
                    } else {
                        est_w
                    };
                    let est_table_h = (est_h - self.detail_table_margin_h).max(1.0);
                    self.table.set_viewport_hint(
                        Some((est_table_w, est_table_h)),
                        next.width_tier == crate::viewport::WidthTier::Narrow,
                    );
                    if next.left_list_visible {
                        let est_ll_h = (est_h - self.left_list_margin_h).max(1.0);
                        self.left_list.set_viewport_height_hint(Some(est_ll_h));
                        self.last_synced_left_list_h = est_ll_h;
                        self.dirty |= DirtyFlags::LEFT_LIST;
                    }
                    if next.left_list_visible != prev.left_list_visible
                        || next.toolbar_tier != prev.toolbar_tier
                    {
                        self.dirty |= DirtyFlags::SHELL_CHROME
                            | DirtyFlags::DETAIL_CHROME
                            | DirtyFlags::TOOLBAR_STATE;
                    }
                    if self.detail_tab != DomainTab::Analytics {
                        self.dirty |= DirtyFlags::TABLE_LAYOUT | DirtyFlags::TABLE_VIEWPORT;
                    } else {
                        self.dirty |= DirtyFlags::CHART1_BASE
                            | DirtyFlags::CHART2_RISK
                            | DirtyFlags::CHART3_BASE
                            | DirtyFlags::CHART4_BASE;
                    }
                    ctx.ui.window.request_post_layout_sync();
                }
            }
        }

        let has_actions = !self.actions.borrow().is_empty();
        let book_changed = self.address_book.generation() != self.last_book_gen;
        let coord_changed = self.coordinator.generations() != self.last_coord_gens;
        let venue_changed = ctx.host.venue_tracker_generation() != self.last_venue_gen;
        let tz = ctx.host.current_time_zone(ctx.reactive);
        let tz_changed = tz != self.last_tz;

        if !has_actions
            && !book_changed
            && !coord_changed
            && !venue_changed
            && !tz_changed
            && self.dirty.is_empty()
        {
            return;
        }

        if tz_changed {
            self.last_tz = tz;
            self.dirty |= DirtyFlags::TABLE_PROJECTION
                | DirtyFlags::TABLE_VIEWPORT
                | DirtyFlags::CHART1_BASE
                | DirtyFlags::CHART3_BASE;
        }
        if book_changed || coord_changed || venue_changed {
            self.sync_from_shared(ctx);
        }
        if has_actions {
            self.process_actions(ctx);
        }
        self.flush_dirty(ctx);
    }

    fn on_layout_ready(&mut self, ctx: &mut WidgetContext<'_>) {
        self.table.set_viewport_hint(None, false);
        self.left_list.set_viewport_height_hint(None);
        let mut drained_table_vp: Option<(f32, f32)> = None;
        let mut drained_master_vp = false;
        self.actions.borrow_mut().retain(|act| match *act {
            ViewAction::BodyResized { .. } => false,
            ViewAction::MasterTableViewportResized | ViewAction::MasterCardsViewportResized => {
                drained_master_vp = true;
                false
            }
            ViewAction::TableViewportResized { width, height } => {
                drained_table_vp = Some((width, height));
                false
            }
            _ => true,
        });
        if let Some((w, h)) = drained_table_vp {
            let (w_changed, h_changed) = self.table.set_viewport(w, h);
            if self.detail_target.is_some() && self.detail_tab != DomainTab::Analytics {
                if w_changed {
                    self.dirty |= DirtyFlags::TABLE_LAYOUT | DirtyFlags::TABLE_VIEWPORT;
                } else if h_changed {
                    self.dirty |= DirtyFlags::TABLE_VIEWPORT;
                }
            }
        }
        let rect = ctx.ui.window.node_screen_rect(self.shell.body_root());
        if rect.size.width.0.is_finite() && rect.size.width.0 > 1.0 {
            let win_vp = ctx.ui.window.viewport();
            self.last_win_vp = win_vp;
            if (win_vp.width.0 - rect.size.width.0).abs() <= 48.0 {
                self.win_pane_margin_w = (win_vp.width.0 - rect.size.width.0).max(0.0);
                self.win_pane_margin_h = (win_vp.height.0 - rect.size.height.0).max(0.0);
            }
            if self.detail_target.is_some() {
                if self.detail_tab != DomainTab::Analytics {
                    let tr_h = ctx
                        .ui
                        .window
                        .node_screen_rect(self.table.root())
                        .size
                        .height
                        .0;
                    if tr_h.is_finite() && tr_h > 1.0 && rect.size.height.0 > tr_h {
                        self.detail_table_margin_h = (rect.size.height.0 - tr_h).max(0.0);
                    }
                }
                if self.viewport.left_list_visible {
                    let ll_h = ctx
                        .ui
                        .window
                        .node_screen_rect(self.left_list.list_root())
                        .size
                        .height
                        .0;
                    if ll_h.is_finite() && ll_h > 1.0 {
                        if rect.size.height.0 > ll_h {
                            self.left_list_margin_h = (rect.size.height.0 - ll_h).max(0.0);
                        }
                        if (ll_h - self.last_synced_left_list_h).abs() > 0.5 {
                            self.last_synced_left_list_h = ll_h;
                            self.dirty |= DirtyFlags::LEFT_LIST;
                        }
                    }
                }
            }
            let size_changed = (rect.size.width.0 - self.body_size.width.0).abs() > 0.5
                || (rect.size.height.0 - self.body_size.height.0).abs() > 0.5;
            self.body_size = rect.size;
            let next = self
                .viewport_state
                .update(rect.size.width.0, self.detail_target.is_some());
            if next != self.viewport {
                let prev = self.viewport;
                self.viewport = next;
                if self.detail_target.is_none() {
                    if next.master_toolbar_compact != prev.master_toolbar_compact {
                        self.dirty |= DirtyFlags::SHELL_CHROME;
                    }
                    self.dirty |= DirtyFlags::MASTER_VIEWPORT;
                } else {
                    if next.left_list_visible != prev.left_list_visible
                        || next.toolbar_tier != prev.toolbar_tier
                    {
                        self.dirty |= DirtyFlags::SHELL_CHROME
                            | DirtyFlags::DETAIL_CHROME
                            | DirtyFlags::TOOLBAR_STATE;
                    }
                    if next.left_list_visible && !prev.left_list_visible {
                        self.dirty |= DirtyFlags::LEFT_LIST;
                    }
                    if next.width_tier != prev.width_tier {
                        self.dirty |= DirtyFlags::TABLE_LAYOUT
                            | DirtyFlags::TABLE_VIEWPORT
                            | DirtyFlags::CHART1_BASE
                            | DirtyFlags::CHART2_RISK
                            | DirtyFlags::CHART3_BASE
                            | DirtyFlags::CHART4_BASE;
                    }
                }
            } else if (size_changed || drained_master_vp) && self.detail_target.is_none() {
                self.dirty |= DirtyFlags::MASTER_VIEWPORT;
            }
        }
        if std::mem::take(&mut self.pending_resize_viewport_sync) {
            if self.detail_target.is_none() {
                self.dirty |= DirtyFlags::MASTER_VIEWPORT;
            } else {
                if self.viewport.left_list_visible {
                    self.dirty |= DirtyFlags::LEFT_LIST;
                }
                if self.detail_tab != DomainTab::Analytics {
                    self.dirty |= DirtyFlags::TABLE_VIEWPORT;
                }
            }
        }
        if std::mem::take(&mut self.pending_post_layout_sync) {
            if self.detail_target.is_none() {
                self.dirty |= DirtyFlags::MASTER_PROJECTION;
            } else {
                self.dirty |= DirtyFlags::LEFT_LIST | DirtyFlags::TABLE_VIEWPORT;
            }
        }
        self.flush_dirty(ctx);
    }

    fn retry(&mut self, _ctx: &mut WidgetContext<'_>) {
        if let Some(target) = &self.detail_target {
            self.coordinator.retry_target(target);
        } else {
            let _ = self.coordinator.retry_failed_wallets();
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        VenueMask::single(VenueId::Hyperliquid)
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.shell.on_theme_or_locale(
            &mut ctx.ui,
            &ctx.host.language,
            self.detail_tab,
            &self.config,
        );
        self.master_table
            .on_theme_or_locale(&mut ctx.ui, &ctx.host.language);
        self.master_cards
            .on_theme_or_locale(&mut ctx.ui, &ctx.host.language);
        self.left_list
            .on_theme_or_locale(&mut ctx.ui, &ctx.host.language);
        self.preview_card.sync_theme(ctx.ui.window, &ctx.ui.theme);
        self.table
            .on_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.analytics
            .on_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.modals
            .on_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.left_list_proj_dirty = true;
        self.left_list_data_rev = self.left_list_data_rev.wrapping_add(1);
        self.dirty |= DirtyFlags::SHELL_CHROME
            | DirtyFlags::DETAIL_CHROME
            | DirtyFlags::MASTER_PROJECTION
            | DirtyFlags::LEFT_LIST
            | DirtyFlags::TOOLBAR_STATE
            | DirtyFlags::TABLE_PROJECTION
            | DirtyFlags::TABLE_LAYOUT
            | DirtyFlags::TABLE_VIEWPORT
            | DirtyFlags::CHART1_BASE
            | DirtyFlags::CHART2_RISK
            | DirtyFlags::CHART3_BASE
            | DirtyFlags::CHART4_BASE
            | DirtyFlags::FAULT_BANNERS
            | DirtyFlags::MODAL_SYNC;
        self.flush_dirty(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.warm.master_scroll_y = match self.config.overview_view_mode {
            OverviewViewMode::Table => self.master_table.scroll_y(),
            OverviewViewMode::Cards => self.master_cards.scroll_y(),
        };
        self.warm.left_list_scroll_y = self.left_list.scroll_y();
        self.warm.table_scroll_y = self.table.scroll_y();
        self.warm.alert_watermarks = self.alert_engine.clone_watermarks();
        Some(self.warm.clone())
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.cancel_preview_dwell();
        self.shell.dismiss_master_filter(ctx.ui.window);
        self.shell.dismiss_overflow(ctx.ui.window);
        self.modals.close_all(ctx.ui.window);
        self.preview_card.unmount(ctx.ui.window);
        self.table.unmount(ctx.ui.window);
        self.analytics.unmount(ctx.ui.window);
        self.pane_lease = None;
        self.book_waker = None;
        self.coord_waker = None;
    }
}
