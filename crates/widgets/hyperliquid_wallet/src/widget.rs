use std::{cell::RefCell, collections::VecDeque, rc::Rc, sync::Arc};

use ahash::AHashMap;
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
use ui::{
    controls::{
        feedback::{AlertTone, ToastItem, ToastTone},
        icon::IconName,
        menu::{ContextMenu, MenuEntry, MenuItem},
        tabs::TabBarHandle,
    },
    math::LogicalPoint,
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
        AddressBookError, AddressBookWakerGuard, BundleDraft, BundleEdit, BundleId,
        COLOR_SLOT_COUNT, HyperliquidAddressBookStore, WalletDraft, WalletEdit, WalletStreamMode,
        parse_single_evm_address, parse_tags_csv,
    },
    alerts::{AlertWatermarkState, WalletAlertEngine},
    analytics::{
        ExposureRiskSummary, PortfolioAnalyticsOutput, compute_exposure_risk,
        compute_portfolio_analytics,
    },
    clock::{SystemWalletClock, WalletClock},
    config::{
        ActiveScope, ActivitySubTab, DomainTab, HYPERLIQUID_WALLET_SCHEMA_VERSION,
        HyperliquidWalletConfig, OrdersSubTab, PositionsSubTab, SortDirection, SortSpec, TableKind,
    },
    coordinator::{
        CoordinatorConfig, CoordinatorGenerations, CoordinatorSources, CoordinatorWakerGuard,
        HyperliquidWalletCoordinator, PaneInterest, PaneLease, WsSlotAllocationSnapshot,
    },
    engine::{OverviewWalletRow, PerpPositionRow, ProjectionScratch, WalletEngine},
    format::{explorer_address_url, explorer_tx_url, format_short_address},
    model::{ACTIVITY_RING_CAP, ActivityEvent, WalletAccountState},
    sound::{HYPERLIQUID_WALLET_SOUND_CUES, WalletSoundThrottle, play_wallet_sound},
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        analytics::{AnalyticsSyncInput, AnalyticsView},
        modals::{ModalsHost, PendingDeleteTarget},
        overview::{OverviewSyncInput, OverviewView},
        projections::{
            LiveFeedProjectionCtx, active_table_kind, build_live_feed_rows_from_events,
            build_table_rows, export_overview_csv, export_table_csv, table_columns,
        },
        shell::{ScopeComboTarget, ShellDom, ShellSyncInput},
        table::TableView,
    },
    viewport::{ViewportLayout, ViewportState},
};

pub const WIDGET_ID: WidgetId = WidgetId::new_static("kytrix.hyperliquid_wallet");

bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct DirtyFlags: u32 {
        const SHELL_CHROME = 1 << 0;
        const SIDEBAR_LIST = 1 << 1;
        const SIDEBAR_VALUES = 1 << 2;
        const TOOLBAR_STATE = 1 << 3;
        const KPI_STRIP = 1 << 4;
        const TABLE_PROJECTION = 1 << 5;
        const TABLE_LAYOUT = 1 << 6;
        const TABLE_VIEWPORT = 1 << 7;
        const TABLE_VALUES = 1 << 8;
        const OVERVIEW_POOL = 1 << 9;
        const CHART1_BASE = 1 << 10;
        const CHART2_RISK = 1 << 11;
        const CHART3_BASE = 1 << 12;
        const CHART4_BASE = 1 << 13;
        const MODAL_SYNC = 1 << 14;
        const FAULT_BANNERS = 1 << 15;
        const WS_SUBSCRIPTIONS = 1 << 16;
        const LOCALE_OR_THEME = 1 << 17;
        const PRIVACY_ONLY = 1 << 18;
        const LIVE_FEED_APPEND = 1 << 19;
    }
}

#[derive(Clone, Debug, Default)]
pub struct HyperliquidWalletWarm {
    pub sidebar_scroll_y: f32,
    pub overview_scroll_y: f32,
    pub table_scroll_y: f32,
    pub sidebar_search: SmolStr,
    pub tag_filter: Option<SmolStr>,
    pub dex_filter: Option<SmolStr>,
    pub coin_filter: Option<SmolStr>,
    pub per_tab_search: [SmolStr; 5],
    pub expanded_subaccounts: Vec<EvmAddress>,
    pub feed_wallet_filter: Option<EvmAddress>,
    pub feed_category_filter: u8,
    pub feed_min_notional_usd: u64,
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
    dirty: DirtyFlags,
    pane_lease: Option<PaneLease>,
    book_waker: Option<AddressBookWakerGuard>,
    coord_waker: Option<CoordinatorWakerGuard>,
    focus_seq: u64,
    last_book_gen: u64,
    last_coord_gens: CoordinatorGenerations,
    last_wallet_core_revs: AHashMap<EvmAddress, u64>,
    last_wallet_hist_revs: AHashMap<EvmAddress, u64>,
    pending_hist_sync: bool,
    pending_role_check_wallet: Option<EvmAddress>,
    last_venue_gen: u64,
    last_tz: UtcOffset,
    last_seen_activity_seq: u64,
    last_ingested_activity_seq: u64,
    was_visible: bool,
    overview_sort_mode: u8,
    overview_rows_cache: Vec<OverviewWalletRow>,
    single_top_positions_cache: Vec<PerpPositionRow>,
    activity_cache: VecDeque<ActivityEvent>,
    pending_live_feed_events: Vec<ActivityEvent>,
    live_feed_incremental_valid: bool,
    analytics_cache: PortfolioAnalyticsOutput,
    exposure_cache: ExposureRiskSummary,
    table_hover_frozen: bool,
    table_sort_deferred: bool,
    table_values_may_resort: bool,
    scratch: ProjectionScratch,
    actions: ActionSink,
    shell: ShellDom,
    overview: OverviewView,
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

    pub const fn viewport_layout(&self) -> ViewportLayout {
        self.viewport
    }

    pub const fn is_table_hover_frozen(&self) -> bool {
        self.table_hover_frozen
    }

    pub const fn header_tab_bar(&self) -> &TabBarHandle {
        self.shell.header_tab_bar()
    }

    pub const fn shell(&self) -> &ShellDom {
        &self.shell
    }

    pub const fn overview(&self) -> &OverviewView {
        &self.overview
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
            focused_wallet: self.config.scope.focused_wallet(),
            active_tab: self.config.active_tab,
            history_window: self.config.history_window,
            focus_seq: self.focus_seq,
        }
    }

    fn sync_from_shared(&mut self, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.window.reduce_motion() || ctx.ui.theme.config.reduce_motion;

        let book_snap = self.address_book.load();
        if book_snap.generation != self.last_book_gen {
            self.last_book_gen = book_snap.generation;
            if self.config.reconcile_scope(&book_snap.document) {
                ctx.mark_config_dirty();
            }
            self.engine.sync_address_book(&book_snap.document);
            self.dirty |= DirtyFlags::SHELL_CHROME
                | DirtyFlags::SIDEBAR_LIST
                | DirtyFlags::TOOLBAR_STATE
                | DirtyFlags::KPI_STRIP
                | DirtyFlags::OVERVIEW_POOL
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
                DirtyFlags::FAULT_BANNERS | DirtyFlags::SIDEBAR_VALUES | DirtyFlags::KPI_STRIP;
        }

        let gens = self.coordinator.generations();
        if gens != self.last_coord_gens {
            if gens.slots_gen != self.last_coord_gens.slots_gen {
                self.dirty |= DirtyFlags::SIDEBAR_VALUES
                    | DirtyFlags::KPI_STRIP
                    | DirtyFlags::OVERVIEW_POOL
                    | DirtyFlags::MODAL_SYNC;
            }
            if gens.wallets_gen != self.last_coord_gens.wallets_gen {
                let mut changed: Vec<(EvmAddress, u64, u64, WalletAccountState)> = Vec::new();
                let mut removed: Vec<EvmAddress> = Vec::new();
                let mut hist_only_changed = false;
                self.coordinator.read_state(|s| {
                    for (&addr, &crev) in &s.wallet_core_revs {
                        let hrev = s.wallet_hist_revs.get(&addr).copied().unwrap_or(0);
                        if self.last_wallet_core_revs.get(&addr).copied() != Some(crev) {
                            if let Some(st) = s.wallets.get(&addr) {
                                changed.push((addr, crev, hrev, st.clone()));
                            }
                        } else if self.last_wallet_hist_revs.get(&addr).copied() != Some(hrev) {
                            hist_only_changed = true;
                        }
                    }
                    for &addr in self.last_wallet_core_revs.keys() {
                        if !s.wallet_core_revs.contains_key(&addr) {
                            removed.push(addr);
                        }
                    }
                });
                if !changed.is_empty() || !removed.is_empty() {
                    let mut list_changed = !removed.is_empty();
                    for addr in removed {
                        self.last_wallet_core_revs.remove(&addr);
                        self.last_wallet_hist_revs.remove(&addr);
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
                            None => true,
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
                            list_changed = true;
                        }
                        self.last_wallet_core_revs.insert(addr, crev);
                        self.last_wallet_hist_revs.insert(addr, hrev);
                        self.engine.upsert_wallet_state(st);
                    }
                    self.dirty |= if list_changed {
                        DirtyFlags::SIDEBAR_LIST
                    } else {
                        DirtyFlags::SIDEBAR_VALUES
                    };
                    self.dirty |=
                        DirtyFlags::KPI_STRIP | DirtyFlags::FAULT_BANNERS | DirtyFlags::MODAL_SYNC;
                    match self.config.active_tab {
                        DomainTab::Overview => {
                            self.dirty |= DirtyFlags::OVERVIEW_POOL;
                        }
                        DomainTab::Positions | DomainTab::Orders => {
                            self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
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
                if hist_only_changed {
                    self.pending_hist_sync = true;
                    match self.config.active_tab {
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
                        self.dirty |= DirtyFlags::SIDEBAR_VALUES | DirtyFlags::KPI_STRIP;
                        match self.config.active_tab {
                            DomainTab::Overview => self.dirty |= DirtyFlags::OVERVIEW_POOL,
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
                    if self.config.active_tab == DomainTab::Activity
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
                    let resolved = book.document.wallet(ev.wallet).map_or_else(
                        || (format_short_address(ev.wallet), true),
                        |w| (w.display_name(), w.alerts_enabled),
                    );
                    last_wallet = Some((ev.wallet, resolved.0.clone(), resolved.1));
                    resolved
                }
            };
            if let Some(em) = self.alert_engine.evaluate_activity(
                ev,
                label.as_str(),
                wallet_alerts,
                &self.config.alerts,
                self.config.privacy_mode,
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
            let (label, wallet_alerts) = book.document.wallet(*addr).map_or_else(
                || (format_short_address(*addr), true),
                |w| (w.display_name(), w.alerts_enabled),
            );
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
        match action {
            ViewAction::SelectDomainTab(tab) => {
                if self.config.active_tab != tab {
                    self.config.active_tab = tab;
                    ctx.mark_config_dirty();
                    self.shell.set_active_tab(ctx.ui.window, tab, &ctx.ui.theme);
                    self.table_hover_frozen = false;
                    self.table_sort_deferred = false;
                    self.scratch.set_hover_frozen(false, &[]);
                    self.table
                        .sync_hover_card(ctx.ui.window, &ctx.ui.theme, None, None);
                    self.analytics
                        .handle_hover_leave(ctx.ui.window, &ctx.ui.theme);
                    self.dirty |= DirtyFlags::SHELL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::OVERVIEW_POOL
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
            ViewAction::BodyResized { width, .. } => {
                let next = self
                    .viewport_state
                    .update(width, self.config.sidebar_collapsed);
                if next != self.viewport {
                    let tier_changed = next.width_tier != self.viewport.width_tier
                        || next.toolbar_tier != self.viewport.toolbar_tier
                        || next.sidebar_visible != self.viewport.sidebar_visible;
                    self.viewport = next;
                    self.dirty |= DirtyFlags::SHELL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::KPI_STRIP
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::OVERVIEW_POOL;
                    if tier_changed {
                        self.dirty |= DirtyFlags::SIDEBAR_LIST
                            | DirtyFlags::CHART1_BASE
                            | DirtyFlags::CHART2_RISK
                            | DirtyFlags::CHART3_BASE
                            | DirtyFlags::CHART4_BASE;
                    }
                }
            }
            ViewAction::ToggleSidebarCollapsed => {
                self.config.sidebar_collapsed = !self.config.sidebar_collapsed;
                ctx.mark_config_dirty();
                self.viewport = self
                    .viewport_state
                    .update(self.viewport.pane_width, self.config.sidebar_collapsed);
                self.dirty |= DirtyFlags::SHELL_CHROME
                    | DirtyFlags::SIDEBAR_LIST
                    | DirtyFlags::TOOLBAR_STATE
                    | DirtyFlags::KPI_STRIP
                    | DirtyFlags::OVERVIEW_POOL
                    | DirtyFlags::TABLE_LAYOUT
                    | DirtyFlags::TABLE_VIEWPORT
                    | DirtyFlags::CHART1_BASE
                    | DirtyFlags::CHART2_RISK
                    | DirtyFlags::CHART3_BASE
                    | DirtyFlags::CHART4_BASE;
            }
            ViewAction::SidebarSearchChanged(q) => {
                if self.warm.sidebar_search != q {
                    self.warm.sidebar_search = q;
                    self.shell.set_sidebar_scroll_y(0.0);
                    self.dirty |= DirtyFlags::SIDEBAR_LIST;
                }
            }
            ViewAction::SelectScopeCombobox(opt) => {
                let next_scope = match opt
                    .and_then(|idx| self.shell.resolve_scope_combo_target(idx))
                {
                    None => ActiveScope::AllWallets,
                    Some(ScopeComboTarget::Bundle(bundle_id)) => ActiveScope::Bundle { bundle_id },
                    Some(ScopeComboTarget::Wallet(address)) => ActiveScope::Wallet {
                        address,
                        sub_account: None,
                        merge_sub_accounts: false,
                    },
                    Some(ScopeComboTarget::SubAccount { master, sub }) => ActiveScope::Wallet {
                        address: master,
                        sub_account: Some(sub),
                        merge_sub_accounts: false,
                    },
                };
                self.apply_scope(next_scope, ctx);
            }
            ViewAction::ClickSidebarBundle(bundle_id) => {
                let next = match &self.config.scope {
                    ActiveScope::Bundle { bundle_id: cur } if cur == &bundle_id => {
                        ActiveScope::AllWallets
                    }
                    _ => ActiveScope::Bundle { bundle_id },
                };
                self.apply_scope(next, ctx);
            }
            ViewAction::ClickSidebarWallet(address) => {
                let next = match &self.config.scope {
                    ActiveScope::Wallet {
                        address: cur,
                        sub_account: None,
                        ..
                    } if *cur == address => ActiveScope::AllWallets,
                    _ => ActiveScope::Wallet {
                        address,
                        sub_account: None,
                        merge_sub_accounts: false,
                    },
                };
                self.apply_scope(next, ctx);
            }
            ViewAction::ClickSidebarSubAccount { master, sub } => {
                let next = match &self.config.scope {
                    ActiveScope::Wallet {
                        address: cur,
                        sub_account: Some(cur_sub),
                        ..
                    } if *cur == master && *cur_sub == sub => ActiveScope::AllWallets,
                    _ => ActiveScope::Wallet {
                        address: master,
                        sub_account: Some(sub),
                        merge_sub_accounts: false,
                    },
                };
                self.apply_scope(next, ctx);
            }
            ViewAction::ToggleSubAccountsExpand(addr) => {
                if let Some(pos) = self
                    .warm
                    .expanded_subaccounts
                    .iter()
                    .position(|a| *a == addr)
                {
                    self.warm.expanded_subaccounts.remove(pos);
                } else {
                    self.warm.expanded_subaccounts.push(addr);
                }
                self.dirty |= DirtyFlags::SIDEBAR_LIST;
            }
            ViewAction::ToggleMergeSubAccounts(addr) => {
                let next = match &self.config.scope {
                    ActiveScope::Wallet {
                        address,
                        sub_account: None,
                        merge_sub_accounts,
                    } if *address == addr => ActiveScope::Wallet {
                        address: addr,
                        sub_account: None,
                        merge_sub_accounts: !merge_sub_accounts,
                    },
                    _ => ActiveScope::Wallet {
                        address: addr,
                        sub_account: None,
                        merge_sub_accounts: true,
                    },
                };
                self.apply_scope(next, ctx);
            }
            ViewAction::OpenSidebarWalletMenu { address, pos } => {
                self.open_wallet_context_menu(ctx, address, pos);
            }
            ViewAction::OpenSidebarBundleMenu { bundle_id, pos } => {
                self.open_bundle_context_menu(ctx, bundle_id, pos);
            }
            ViewAction::SidebarScrollDelta(delta) => {
                self.shell.scroll_sidebar_by(delta);
                self.warm.sidebar_scroll_y = self.shell.sidebar_scroll_y();
                self.dirty |= DirtyFlags::SIDEBAR_VALUES;
            }
            ViewAction::SidebarScrollTo(off) => {
                self.shell.set_sidebar_scroll_y(off);
                self.warm.sidebar_scroll_y = self.shell.sidebar_scroll_y();
                self.dirty |= DirtyFlags::SIDEBAR_VALUES;
            }
            ViewAction::SidebarViewportResized { height } => {
                self.shell.set_sidebar_viewport_h(height);
                self.dirty |= DirtyFlags::SIDEBAR_LIST;
            }
            ViewAction::SetOverviewViewMode(mode) => {
                if self.config.overview_view_mode != mode {
                    self.config.overview_view_mode = mode;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE | DirtyFlags::OVERVIEW_POOL;
                }
            }
            ViewAction::SetTagFilter(tag) => {
                if self.warm.tag_filter != tag {
                    self.warm.tag_filter = tag;
                    self.dirty |= DirtyFlags::OVERVIEW_POOL;
                }
            }
            ViewAction::SetOverviewSort(col) => {
                self.overview_sort_mode = col;
                self.dirty |= DirtyFlags::OVERVIEW_POOL;
            }
            ViewAction::SetPositionsSubTab(sub) => {
                if self.config.positions_subtab != sub {
                    self.config.positions_subtab = sub;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetDexFilter(dex) => {
                if self.warm.dex_filter != dex {
                    self.warm.dex_filter = dex;
                    self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetDustFilter(dust) => {
                if self.config.dust_filter != dust {
                    self.config.dust_filter = dust;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetCoinSearch(q) => {
                let idx = self.config.active_tab.index();
                if self.warm.per_tab_search[idx] != q {
                    self.warm.per_tab_search[idx] = q;
                    self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetOrdersSubTab(sub) => {
                if self.config.orders_subtab != sub {
                    self.config.orders_subtab = sub;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetActivitySubTab(sub) => {
                if self.config.activity_subtab != sub {
                    self.config.activity_subtab = sub;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE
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
                    self.dirty |= DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_VIEWPORT
                        | DirtyFlags::WS_SUBSCRIPTIONS;
                }
            }
            ViewAction::SetFeedCategory(cat) => {
                if self.warm.feed_category_filter != cat {
                    self.warm.feed_category_filter = cat;
                    self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::SetAnalyticsRange(r) => {
                if self.config.analytics_range != r {
                    self.config.analytics_range = r;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::CHART1_BASE
                        | DirtyFlags::CHART3_BASE
                        | DirtyFlags::CHART4_BASE;
                }
            }
            ViewAction::SetAnalyticsSeries(s) => {
                if self.config.analytics_series != s {
                    self.config.analytics_series = s;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE | DirtyFlags::CHART1_BASE;
                }
            }
            ViewAction::SetAnalyticsScope(s) => {
                if self.config.analytics_scope != s {
                    self.config.analytics_scope = s;
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::TOOLBAR_STATE | DirtyFlags::CHART1_BASE;
                }
            }
            ViewAction::ToggleAnalyticsDrawdown => {
                self.config.analytics_show_drawdown = !self.config.analytics_show_drawdown;
                ctx.mark_config_dirty();
                self.dirty |= DirtyFlags::TOOLBAR_STATE | DirtyFlags::CHART1_BASE;
            }
            ViewAction::ExportCsv => {
                let tr = ctx.host.language.translate();
                let csv = match self.config.active_tab {
                    DomainTab::Overview => {
                        export_overview_csv(&self.overview_rows_cache, self.config.privacy_mode, tr)
                    }
                    _ => {
                        let (cols, rows) = self.table.projected_rows_for_csv();
                        export_table_csv(cols, &rows, tr)
                    }
                };
                ctx.host.set_clipboard(&csv);
                ctx.push_toast(ToastItem::new(
                    ToastTone::Success,
                    tr.text("widget.hyperliquid_wallet.toolbar.csv_copied"),
                ));
            }
            ViewAction::ToggleOverflowPopover => {
                self.shell.toggle_overflow_popover(
                    &mut ctx.ui,
                    &self.config,
                    self.viewport.toolbar_tier,
                    &ctx.host.language,
                );
            }
            ViewAction::OverflowPopoverDismissed => {
                self.shell.on_overflow_dismissed();
            }
            ViewAction::ToggleAlertsPopover => {
                self.shell.dismiss_overflow(ctx.ui.window);
                let anchor =
                    if self.viewport.toolbar_tier == crate::viewport::ToolbarTier::UltraNarrow {
                        self.shell.overflow_btn().root()
                    } else {
                        self.shell.alerts_btn().root()
                    };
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
            ViewAction::TogglePrivacy => {
                self.config.privacy_mode = !self.config.privacy_mode;
                ctx.mark_config_dirty();
                self.shell.sync_privacy_button(
                    ctx.ui.window,
                    self.config.privacy_mode,
                    &ctx.ui.theme,
                    &ctx.host.language,
                );
                self.live_feed_incremental_valid = false;
                self.pending_live_feed_events.clear();
                self.dirty |= DirtyFlags::PRIVACY_ONLY;
            }
            ViewAction::ConnectHyperliquid => {
                ctx.request_venue_action(VenueHostRequest::Connect(VenueId::Hyperliquid));
            }
            ViewAction::OpenConnections => {
                ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
            }
            ViewAction::RetryWallet(addr) => {
                self.coordinator.retry_wallet(addr);
            }
            ViewAction::RetryAllFailed => {
                let _ = self.coordinator.retry_failed_wallets();
            }
            ViewAction::InspectWallet(addr) => {
                self.apply_scope(
                    ActiveScope::Wallet {
                        address: addr,
                        sub_account: None,
                        merge_sub_accounts: false,
                    },
                    ctx,
                );
            }
            ViewAction::OverviewScrollTo(off) => {
                self.overview.set_scroll_y(ctx.ui.window, off);
                self.warm.overview_scroll_y = self.overview.scroll_y();
                self.dirty |= DirtyFlags::OVERVIEW_POOL;
            }
            ViewAction::OverviewViewportResized { width, height } => {
                self.overview.set_viewport(width, height);
                self.dirty |= DirtyFlags::OVERVIEW_POOL;
            }
            ViewAction::OverviewCurveHover {
                local_x,
                screen_pos,
                ..
            } => {
                self.overview.handle_curve_hover(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    local_x,
                    screen_pos,
                    self.config.privacy_mode,
                    self.last_tz,
                );
            }
            ViewAction::OverviewCurveLeave => {
                self.overview
                    .handle_curve_leave(ctx.ui.window, &ctx.ui.theme);
            }
            ViewAction::OverviewTopPosClick(listing) => {
                ctx.publish_follow(InstrumentSelection::new(listing));
            }
            ViewAction::TableSortColumn(col) => {
                if let Some(kind) = active_table_kind(
                    self.config.active_tab,
                    self.config.positions_subtab,
                    self.config.orders_subtab,
                    self.config.activity_subtab,
                ) {
                    let spec = self.config.sort_prefs.toggle_column(kind, col);
                    ctx.mark_config_dirty();
                    self.table_hover_frozen = false;
                    self.table_sort_deferred = false;
                    self.scratch.set_hover_frozen(false, &[]);
                    let q = self.warm.per_tab_search[self.config.active_tab.index()].clone();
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
                            self.config.active_tab,
                            self.config.positions_subtab,
                            self.config.orders_subtab,
                            self.config.activity_subtab,
                        )
                        .unwrap_or(TableKind::Perps);
                        let sort = self.config.sort_prefs.get(kind).unwrap_or(SortSpec {
                            column: default_sort_column(kind),
                            direction: SortDirection::Desc,
                        });
                        let q = self.warm.per_tab_search[self.config.active_tab.index()].clone();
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
                let idx = self.config.active_tab.index();
                self.shell.sync_tab_search_value(
                    ctx.ui.window,
                    self.config.active_tab,
                    coin.as_str(),
                );
                self.warm.per_tab_search[idx] = coin;
                self.dirty |= DirtyFlags::TABLE_PROJECTION | DirtyFlags::TABLE_VIEWPORT;
            }
            ViewAction::ContextClearCoinFilter => {
                let idx = self.config.active_tab.index();
                self.shell
                    .sync_tab_search_value(ctx.ui.window, self.config.active_tab, "");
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
                self.analytics.handle_equity_hover(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    local_x,
                    local_y,
                    screen_pos,
                    self.config.analytics_series,
                    self.config.privacy_mode,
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
                    self.config.privacy_mode,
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
                    self.config.privacy_mode,
                    &ctx.host.language,
                );
            }
            ViewAction::CoinPnlBarClick(local_x) => {
                if let Some(coin) = self.analytics.coin_bar_at(local_x) {
                    self.config.active_tab = DomainTab::Activity;
                    self.config.activity_subtab = ActivitySubTab::Fills;
                    self.warm.per_tab_search[DomainTab::Activity.index()] = coin;
                    self.shell
                        .set_active_tab(ctx.ui.window, DomainTab::Activity, &ctx.ui.theme);
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::SHELL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT;
                }
            }
            ViewAction::TreemapTileHover(idx) => {
                self.analytics.set_treemap_hover(idx);
                self.dirty |= DirtyFlags::CHART2_RISK;
            }
            ViewAction::TreemapTileClick(idx) => {
                if let Some(coin) = self.analytics.treemap_coin_at(idx) {
                    self.config.active_tab = DomainTab::Positions;
                    self.config.positions_subtab = PositionsSubTab::Perps;
                    self.shell.sync_tab_search_value(
                        ctx.ui.window,
                        DomainTab::Positions,
                        coin.as_str(),
                    );
                    self.warm.per_tab_search[DomainTab::Positions.index()] = coin;
                    self.shell
                        .set_active_tab(ctx.ui.window, DomainTab::Positions, &ctx.ui.theme);
                    ctx.mark_config_dirty();
                    self.dirty |= DirtyFlags::SHELL_CHROME
                        | DirtyFlags::TOOLBAR_STATE
                        | DirtyFlags::TABLE_PROJECTION
                        | DirtyFlags::TABLE_LAYOUT
                        | DirtyFlags::TABLE_VIEWPORT;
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
                            self.config.privacy_mode,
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

    fn apply_scope(&mut self, next_scope: ActiveScope, ctx: &mut WidgetContext<'_>) {
        if self.config.scope == next_scope {
            return;
        }
        self.config.scope = next_scope;
        self.focus_seq = self.focus_seq.saturating_add(1);
        ctx.mark_config_dirty();
        self.dirty |= DirtyFlags::SIDEBAR_LIST
            | DirtyFlags::TOOLBAR_STATE
            | DirtyFlags::KPI_STRIP
            | DirtyFlags::OVERVIEW_POOL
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
        let has_subs = self
            .engine
            .state(address)
            .is_some_and(|s| !s.sub_accounts.is_empty());

        let mut items = vec![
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
        ];
        if has_subs {
            items.push(MenuEntry::Item(
                MenuItem::new(
                    "merge",
                    tr.text("widget.hyperliquid_wallet.context.merge_subaccounts"),
                )
                .icon(IconName::Layers),
            ));
        }
        items.push(MenuEntry::Divider);
        items.push(MenuEntry::Item(
            MenuItem::new(
                "copy",
                tr.text("widget.hyperliquid_wallet.context.copy_address"),
            )
            .icon(IconName::Copy),
        ));
        items.push(MenuEntry::Item(
            MenuItem::new(
                "explorer",
                tr.text("widget.hyperliquid_wallet.context.open_explorer"),
            )
            .icon(IconName::ExternalLink),
        ));
        items.push(MenuEntry::Item(
            MenuItem::new(
                "retry",
                tr.text("widget.hyperliquid_wallet.context.retry_wallet"),
            )
            .icon(IconName::Refresh),
        ));
        items.push(MenuEntry::Divider);
        items.push(MenuEntry::Item(
            MenuItem::new(
                "edit",
                tr.text("widget.hyperliquid_wallet.context.edit_wallet"),
            )
            .icon(IconName::PencilSimpleLine),
        ));
        items.push(MenuEntry::Item(
            MenuItem::new(
                "delete",
                tr.text("widget.hyperliquid_wallet.context.delete_wallet"),
            )
            .icon(IconName::Trash)
            .danger(true),
        ));

        let actions = Rc::clone(&self.actions);
        let dispatcher = ctx.host.dispatcher.clone();
        ContextMenu::new(items).open_at(&mut ctx.ui, pos, move |id| {
            let act = match id.as_str() {
                "upgrade" => ViewAction::RequestUpgradeWs(address),
                "downgrade" => ViewAction::RequestDowngradeRest(address),
                "pin" => ViewAction::TogglePinWallet(address),
                "merge" => ViewAction::ToggleMergeSubAccounts(address),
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
                    "pin",
                    if is_pinned {
                        tr.text("widget.hyperliquid_wallet.sidebar.unpin")
                    } else {
                        tr.text("widget.hyperliquid_wallet.sidebar.pin")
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
                "pin" => ViewAction::TogglePinBundle(bundle_id.clone()),
                "edit" => ViewAction::OpenManageModalEditBundle(bundle_id.clone()),
                "delete" => ViewAction::RequestDeleteBundle(bundle_id.clone()),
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
            if !self.warm.per_tab_search[self.config.active_tab.index()].is_empty() {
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

    fn sync_pending_wallet_history(&mut self) {
        if !self.pending_hist_sync {
            return;
        }
        self.pending_hist_sync = false;
        let mut updates: Vec<(EvmAddress, u64)> = Vec::new();
        self.coordinator.read_state(|s| {
            for (&addr, &hrev) in &s.wallet_hist_revs {
                if self.last_wallet_hist_revs.get(&addr).copied() != Some(hrev)
                    && let Some(st) = s.wallets.get(&addr)
                {
                    self.engine.update_wallet_history_from(st);
                    updates.push((addr, hrev));
                }
            }
        });
        for (addr, hrev) in updates {
            self.last_wallet_hist_revs.insert(addr, hrev);
        }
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
                && self.config.active_tab == DomainTab::Activity
                && self.config.activity_subtab == ActivitySubTab::LiveFeed
            {
                let book_snap = self.address_book.snapshot();
                let book = &book_snap.document;
                if !book.wallets.is_empty() {
                    let new_rows = build_live_feed_rows_from_events(
                        &new_events,
                        LiveFeedProjectionCtx {
                            scope: &self.config.scope,
                            book,
                            engine: &self.engine,
                            feed_category: self.warm.feed_category_filter,
                            privacy: self.config.privacy_mode,
                            tz: self.last_tz,
                            tr: ctx.host.language.translate(),
                        },
                        &mut self.scratch,
                    );
                    if !new_rows.is_empty() {
                        let sort =
                            self.config
                                .sort_prefs
                                .get(TableKind::Fills)
                                .unwrap_or(SortSpec {
                                    column: default_sort_column(TableKind::Fills),
                                    direction: SortDirection::Desc,
                                });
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

        if dirty == DirtyFlags::PRIVACY_ONLY {
            let book_snap = self.address_book.snapshot();
            let book = &book_snap.document;
            if book.wallets.is_empty() {
                return;
            }
            let agg = self
                .engine
                .compute_scope_aggregate(&self.config.scope, book);
            self.shell.sync_sidebar_privacy(
                ctx.ui.window,
                self.viewport.sidebar_visible,
                self.config.privacy_mode,
            );
            self.shell.sync_kpi_privacy(
                ctx.ui.window,
                agg,
                self.config.privacy_mode,
                &ctx.host.language,
            );
            match self.config.active_tab {
                DomainTab::Overview => {
                    self.overview.sync_privacy(
                        ctx.ui.window,
                        self.config.scope.is_single_wallet(),
                        self.config.overview_view_mode,
                        self.config.privacy_mode,
                        &self.overview_rows_cache,
                        &self.single_top_positions_cache,
                    );
                }
                DomainTab::Analytics => {
                    let an_in = AnalyticsSyncInput {
                        is_single_wallet: self.config.scope.is_single_wallet(),
                        series_mode: self.config.analytics_series,
                        show_drawdown: self.config.analytics_show_drawdown,
                        width_tier: self.viewport.width_tier,
                        privacy: self.config.privacy_mode,
                        output: &self.analytics_cache,
                        exposure: &self.exposure_cache,
                        wallet_rows: &self.overview_rows_cache,
                        tz: self.last_tz,
                        lang: &ctx.host.language,
                    };
                    self.analytics.sync_all(&mut ctx.ui, &an_in);
                }
                DomainTab::Positions | DomainTab::Orders | DomainTab::Activity => {
                    let now_ms = self.clock.now_ms();
                    let now_s = ctx.ui.window.clock_s();
                    let kind = active_table_kind(
                        self.config.active_tab,
                        self.config.positions_subtab,
                        self.config.orders_subtab,
                        self.config.activity_subtab,
                    )
                    .unwrap_or(TableKind::Perps);
                    let activity_slice = self.activity_cache.make_contiguous();
                    let (rows, staking, empty_key) = build_table_rows(
                        self.config.active_tab,
                        self.config.positions_subtab,
                        self.config.orders_subtab,
                        self.config.activity_subtab,
                        &self.config.scope,
                        book,
                        &self.engine,
                        activity_slice,
                        self.warm.dex_filter.as_deref(),
                        self.config.dust_filter,
                        self.warm.feed_category_filter,
                        self.config.privacy_mode,
                        now_ms,
                        self.last_tz,
                        ctx.host.language.translate(),
                        &mut self.scratch,
                    );
                    self.table
                        .sync_staking_summary(ctx.ui.window, &ctx.ui.theme, &staking);
                    let sort = self.config.sort_prefs.get(kind).unwrap_or(SortSpec {
                        column: default_sort_column(kind),
                        direction: SortDirection::Desc,
                    });
                    let q = self.warm.per_tab_search[self.config.active_tab.index()].clone();
                    self.table.update_values_preserving_order(
                        rows,
                        sort,
                        q.as_str(),
                        false,
                        &mut self.scratch,
                    );
                    self.table.sync_viewport_and_rows(
                        &mut ctx.ui,
                        self.engine.flash_mut(),
                        self.viewport.width_tier,
                        empty_key,
                        now_s,
                        &ctx.host.language,
                    );
                    self.live_feed_incremental_valid = self.config.active_tab
                        == DomainTab::Activity
                        && self.config.activity_subtab == ActivitySubTab::LiveFeed;
                }
            }
            return;
        }

        if dirty.contains(DirtyFlags::PRIVACY_ONLY) {
            dirty.remove(DirtyFlags::PRIVACY_ONLY);
            dirty |= DirtyFlags::SIDEBAR_VALUES | DirtyFlags::KPI_STRIP;
            match self.config.active_tab {
                DomainTab::Overview => dirty |= DirtyFlags::OVERVIEW_POOL,
                DomainTab::Positions | DomainTab::Orders | DomainTab::Activity => {
                    dirty |= DirtyFlags::TABLE_VALUES;
                }
                DomainTab::Analytics => {
                    dirty |= DirtyFlags::CHART1_BASE
                        | DirtyFlags::CHART2_RISK
                        | DirtyFlags::CHART3_BASE
                        | DirtyFlags::CHART4_BASE;
                }
            }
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
        let book_snap = self.address_book.snapshot();
        let book = &book_snap.document;
        let need_slot_snap = dirty.intersects(
            DirtyFlags::SHELL_CHROME
                | DirtyFlags::TOOLBAR_STATE
                | DirtyFlags::SIDEBAR_LIST
                | DirtyFlags::SIDEBAR_VALUES
                | DirtyFlags::KPI_STRIP
                | DirtyFlags::MODAL_SYNC,
        );
        let slot_snap = if need_slot_snap {
            self.coordinator.slot_snapshot()
        } else {
            WsSlotAllocationSnapshot::default()
        };
        let coord = Arc::clone(&self.coordinator);
        let stream_fn = |addr: EvmAddress| coord.effective_stream_status(addr);

        let dex_options = if dirty.intersects(DirtyFlags::SHELL_CHROME | DirtyFlags::TOOLBAR_STATE)
        {
            self.engine.collect_scope_dexes(&self.config.scope, book)
        } else {
            Vec::new()
        };
        let agg = if dirty.intersects(
            DirtyFlags::SHELL_CHROME
                | DirtyFlags::TOOLBAR_STATE
                | DirtyFlags::SIDEBAR_LIST
                | DirtyFlags::SIDEBAR_VALUES
                | DirtyFlags::KPI_STRIP,
        ) {
            self.engine
                .compute_scope_aggregate(&self.config.scope, book)
        } else {
            Default::default()
        };
        let focused_addr = self.config.scope.focused_wallet();
        let focused_wallet_state = focused_addr.and_then(|a| self.engine.state(a));
        let focused_stream = if dirty.intersects(DirtyFlags::KPI_STRIP | DirtyFlags::FAULT_BANNERS)
        {
            focused_addr.map(stream_fn)
        } else {
            None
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
                let first_fault = focused_wallet_state.and_then(|st| {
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
            engine: &self.engine,
            agg,
            focused_wallet_state,
            focused_stream: focused_stream.as_ref(),
            stream_lookup: &stream_fn,
            slot_snapshot: &slot_snap,
            viewport: self.viewport,
            sidebar_search: self.warm.sidebar_search.as_str(),
            tag_filter: self.warm.tag_filter.as_deref(),
            dex_filter: self.warm.dex_filter.as_deref(),
            dex_options: &dex_options,
            coin_search: self.warm.per_tab_search[self.config.active_tab.index()].as_str(),
            feed_category: self.warm.feed_category_filter,
            expanded_subs: &self.warm.expanded_subaccounts,
            venue_loaded,
            failed_wallet_count,
            focused_first_fault,
            now_ms,
            lang: &ctx.host.language,
        };

        if dirty.contains(DirtyFlags::SHELL_CHROME) {
            self.shell.sync_shell_visibility(&mut ctx.ui, &shell_input);
        } else if dirty.contains(DirtyFlags::TOOLBAR_STATE) {
            self.shell.sync_toolbar_state(&mut ctx.ui, &shell_input);
        }

        if dirty.contains(DirtyFlags::SIDEBAR_LIST) {
            self.shell.sync_sidebar_list(&mut ctx.ui, &shell_input);
        } else if dirty.contains(DirtyFlags::SIDEBAR_VALUES) {
            self.shell
                .sync_sidebar_values(ctx.ui.window, &ctx.ui.theme, &shell_input);
        }

        if dirty.contains(DirtyFlags::KPI_STRIP) {
            self.shell
                .sync_kpi_strip(ctx.ui.window, &ctx.ui.theme, &shell_input);
        }

        if dirty.contains(DirtyFlags::FAULT_BANNERS) {
            self.shell
                .sync_fault_banners(ctx.ui.window, &ctx.ui.theme, &shell_input);
        }

        if !book.wallets.is_empty() {
            match self.config.active_tab {
                DomainTab::Overview if dirty.contains(DirtyFlags::OVERVIEW_POOL) => {
                    self.overview_rows_cache = self.engine.collect_overview_rows(
                        &self.config.scope,
                        book,
                        self.warm.tag_filter.as_deref(),
                    );
                    match self.overview_sort_mode {
                        1 => self.overview_rows_cache.sort_by(|a, b| {
                            b.metrics.total_equity.total_cmp(&a.metrics.total_equity)
                        }),
                        2 => self
                            .overview_rows_cache
                            .sort_by(|a, b| b.metrics.total_upnl.total_cmp(&a.metrics.total_upnl)),
                        3 => self.overview_rows_cache.sort_by(|a, b| {
                            b.metrics
                                .margin_usage_pct
                                .total_cmp(&a.metrics.margin_usage_pct)
                        }),
                        _ => {}
                    }
                    let single_equity = if self.config.scope.is_single_wallet() {
                        self.recompute_analytics_cache(book, now_ms);
                        self.analytics_cache.equity_series.as_slice()
                    } else {
                        &[]
                    };
                    let single_positions = if self.config.scope.is_single_wallet() {
                        let mut p = self
                            .engine
                            .collect_perp_rows(&self.config.scope, book, None);
                        p.sort_by(|a, b| b.notional_usd.total_cmp(&a.notional_usd));
                        p
                    } else {
                        Vec::new()
                    };
                    self.single_top_positions_cache = single_positions;
                    let ov_in = OverviewSyncInput {
                        is_single_wallet: self.config.scope.is_single_wallet(),
                        view_mode: self.config.overview_view_mode,
                        width_tier: self.viewport.width_tier,
                        privacy: self.config.privacy_mode,
                        rows: &self.overview_rows_cache,
                        stream_lookup: &stream_fn,
                        single_equity_series: single_equity,
                        single_top_positions: &self.single_top_positions_cache,
                        sort_col: self.overview_sort_mode,
                        sort_dir: SortDirection::Desc,
                        now_ms,
                        now_s,
                        tz: self.last_tz,
                        lang: &ctx.host.language,
                    };
                    self.overview
                        .sync(&mut ctx.ui, self.engine.flash_mut(), &ov_in);
                }
                DomainTab::Positions | DomainTab::Orders | DomainTab::Activity => {
                    let full_proj = dirty.contains(DirtyFlags::TABLE_PROJECTION);
                    let values_only = !full_proj && dirty.contains(DirtyFlags::TABLE_VALUES);
                    let need_layout = dirty.contains(DirtyFlags::TABLE_LAYOUT);
                    let need_vp =
                        dirty.contains(DirtyFlags::TABLE_VIEWPORT) || full_proj || values_only;
                    let allow_resort = std::mem::take(&mut self.table_values_may_resort);

                    if full_proj || values_only || need_layout || need_vp {
                        let kind = active_table_kind(
                            self.config.active_tab,
                            self.config.positions_subtab,
                            self.config.orders_subtab,
                            self.config.activity_subtab,
                        )
                        .unwrap_or(TableKind::Perps);
                        let mut empty_key = "widget.hyperliquid_wallet.empty.no_positions";
                        if full_proj || values_only {
                            let needs_hist = matches!(
                                (
                                    self.config.active_tab,
                                    self.config.orders_subtab,
                                    self.config.activity_subtab,
                                ),
                                (DomainTab::Orders, OrdersSubTab::HistoricalOrders, _)
                                    | (
                                        DomainTab::Activity,
                                        _,
                                        ActivitySubTab::Fills
                                            | ActivitySubTab::Funding
                                            | ActivitySubTab::Ledger,
                                    )
                            );
                            if needs_hist {
                                self.sync_pending_wallet_history();
                            }
                            let activity_slice = self.activity_cache.make_contiguous();
                            let (rows, staking, ekey) = build_table_rows(
                                self.config.active_tab,
                                self.config.positions_subtab,
                                self.config.orders_subtab,
                                self.config.activity_subtab,
                                &self.config.scope,
                                book,
                                &self.engine,
                                activity_slice,
                                self.warm.dex_filter.as_deref(),
                                self.config.dust_filter,
                                self.warm.feed_category_filter,
                                self.config.privacy_mode,
                                now_ms,
                                self.last_tz,
                                ctx.host.language.translate(),
                                &mut self.scratch,
                            );
                            empty_key = ekey;
                            self.table
                                .sync_staking_summary(ctx.ui.window, &ctx.ui.theme, &staking);
                            let sort = self.config.sort_prefs.get(kind).unwrap_or(SortSpec {
                                column: default_sort_column(kind),
                                direction: SortDirection::Desc,
                            });
                            let q =
                                self.warm.per_tab_search[self.config.active_tab.index()].clone();
                            if full_proj {
                                bump_counter(|c| c.full_projections += 1);
                                let cols = table_columns(
                                    self.config.active_tab,
                                    self.config.positions_subtab,
                                    self.config.orders_subtab,
                                    self.config.activity_subtab,
                                    !self.config.scope.is_single_wallet(),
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
                                self.live_feed_incremental_valid = self.config.active_tab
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
                            );
                        }
                        if need_vp || need_layout {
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
                    self.recompute_analytics_cache(book, now_ms);
                    self.overview_rows_cache = self.engine.collect_overview_rows(
                        &self.config.scope,
                        book,
                        self.warm.tag_filter.as_deref(),
                    );
                    let an_in = AnalyticsSyncInput {
                        is_single_wallet: self.config.scope.is_single_wallet(),
                        series_mode: self.config.analytics_series,
                        show_drawdown: self.config.analytics_show_drawdown,
                        width_tier: self.viewport.width_tier,
                        privacy: self.config.privacy_mode,
                        output: &self.analytics_cache,
                        exposure: &self.exposure_cache,
                        wallet_rows: &self.overview_rows_cache,
                        tz: self.last_tz,
                        lang: &ctx.host.language,
                    };
                    self.analytics.sync_all(&mut ctx.ui, &an_in);
                }
                _ => {}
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
        book: &crate::address_book::AddressBookDocument,
        now_ms: i64,
    ) {
        self.sync_pending_wallet_history();
        let addrs = self
            .engine
            .resolve_scope_addresses(&self.config.scope, book);
        let mut all_fills = Vec::new();
        let mut all_funding = Vec::new();
        let mut all_ledger = Vec::new();
        let mut states_ref = Vec::with_capacity(addrs.len());
        let mut any_fills_trunc = false;
        let mut any_orders_trunc = false;
        let mut single_portfolio = None;

        for &addr in &addrs {
            if let Some(st) = self.engine.state(addr) {
                all_fills.extend(st.fills.iter().cloned());
                all_funding.extend(st.funding.iter().cloned());
                all_ledger.extend(st.ledger.iter().cloned());
                any_fills_trunc |= st.fills_truncated;
                any_orders_trunc |= st.orders_truncated;
                if addrs.len() == 1 {
                    single_portfolio = st.portfolio.as_ref();
                }
                states_ref.push(st);
            }
        }
        let price_fn = |k: &str| self.engine.mark_price(k);
        self.analytics_cache = compute_portfolio_analytics(
            &all_fills,
            &all_funding,
            &all_ledger,
            single_portfolio,
            self.config.analytics_range,
            self.config.analytics_scope,
            now_ms,
            &price_fn,
            any_fills_trunc,
            any_orders_trunc,
        );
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
        | TableKind::Fills
        | TableKind::Funding
        | TableKind::Ledger
        | TableKind::Overview => 0,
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
        config.reconcile_scope(&book_snap.document);

        let mut engine = WalletEngine::new();
        engine.sync_address_book(&book_snap.document);

        let book_waker = Some(address_book.register_waker(ctx.host.dispatcher.clone()));
        let coord_waker = Some(coordinator.register_waker(ctx.host.dispatcher.clone()));

        let pane_lease = Some(coordinator.register_pane(PaneInterest {
            visible: ctx.is_visible(),
            focused_wallet: config.scope.focused_wallet(),
            active_tab: config.active_tab,
            history_window: config.history_window,
            focus_seq: 1,
        }));

        let actions: ActionSink = Rc::new(RefCell::new(Vec::with_capacity(16)));
        let dispatcher = ctx.host.dispatcher.clone();

        let mut shell = ShellDom::mount(
            init.header_slot,
            init.body_slot,
            &mut ctx.ui,
            &ctx.host.language,
            &config,
            Rc::clone(&actions),
            dispatcher.clone(),
        );
        shell.set_sidebar_scroll_y(warm.sidebar_scroll_y);

        let mut overview = OverviewView::mount(
            shell.overview_host(),
            &mut ctx.ui,
            &ctx.host.language,
            Rc::clone(&actions),
            dispatcher.clone(),
        );
        overview.set_scroll_y(ctx.ui.window, warm.overview_scroll_y);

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
        let init_w = ctx.ui.window.viewport().width.0.max(360.0);
        let viewport = viewport_state.update(init_w, config.sidebar_collapsed);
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
            dirty: DirtyFlags::all() - DirtyFlags::LOCALE_OR_THEME,
            pane_lease,
            book_waker,
            coord_waker,
            focus_seq: 1,
            last_book_gen: book_snap.generation,
            last_coord_gens: CoordinatorGenerations::default(),
            last_wallet_core_revs: AHashMap::new(),
            last_wallet_hist_revs: AHashMap::new(),
            pending_hist_sync: false,
            pending_role_check_wallet: None,
            last_venue_gen,
            last_tz,
            last_seen_activity_seq: 0,
            last_ingested_activity_seq: 0,
            was_visible: ctx.is_visible(),
            overview_sort_mode: 0,
            overview_rows_cache: Vec::new(),
            single_top_positions_cache: Vec::new(),
            activity_cache: VecDeque::new(),
            pending_live_feed_events: Vec::new(),
            live_feed_incremental_valid: false,
            analytics_cache: PortfolioAnalyticsOutput::default(),
            exposure_cache: ExposureRiskSummary::default(),
            table_hover_frozen: false,
            table_sort_deferred: false,
            table_values_may_resort: false,
            scratch: ProjectionScratch::new(),
            actions,
            shell,
            overview,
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
                return;
            }
            self.dirty |= DirtyFlags::SIDEBAR_VALUES | DirtyFlags::KPI_STRIP;
        }
        if !visible {
            return;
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
        let rect = ctx.ui.window.node_screen_rect(self.shell.body_root());
        if rect.size.width.0.is_finite() && rect.size.width.0 > 1.0 {
            let next = self
                .viewport_state
                .update(rect.size.width.0, self.config.sidebar_collapsed);
            if next != self.viewport {
                self.viewport = next;
                self.dirty |= DirtyFlags::SHELL_CHROME
                    | DirtyFlags::SIDEBAR_LIST
                    | DirtyFlags::TOOLBAR_STATE
                    | DirtyFlags::KPI_STRIP
                    | DirtyFlags::OVERVIEW_POOL
                    | DirtyFlags::TABLE_LAYOUT
                    | DirtyFlags::TABLE_VIEWPORT
                    | DirtyFlags::CHART1_BASE
                    | DirtyFlags::CHART2_RISK
                    | DirtyFlags::CHART3_BASE
                    | DirtyFlags::CHART4_BASE;
            }
        }
        self.flush_dirty(ctx);
    }

    fn retry(&mut self, _ctx: &mut WidgetContext<'_>) {
        if let Some(addr) = self.config.scope.focused_wallet() {
            self.coordinator.retry_wallet(addr);
        } else {
            let _ = self.coordinator.retry_failed_wallets();
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        VenueMask::single(VenueId::Hyperliquid)
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.shell
            .on_theme_or_locale(&mut ctx.ui, &ctx.host.language, &self.config);
        self.overview
            .on_theme_or_locale(&mut ctx.ui, &ctx.host.language);
        self.table
            .on_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.analytics
            .on_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.modals
            .on_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.dirty |= DirtyFlags::SHELL_CHROME
            | DirtyFlags::SIDEBAR_LIST
            | DirtyFlags::TOOLBAR_STATE
            | DirtyFlags::KPI_STRIP
            | DirtyFlags::OVERVIEW_POOL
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
        self.warm.sidebar_scroll_y = self.shell.sidebar_scroll_y();
        self.warm.overview_scroll_y = self.overview.scroll_y();
        self.warm.table_scroll_y = self.table.scroll_y();
        self.warm.alert_watermarks = self.alert_engine.clone_watermarks();
        Some(self.warm.clone())
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.shell.dismiss_overflow(ctx.ui.window);
        self.modals.close_all(ctx.ui.window);
        self.overview.unmount(ctx.ui.window);
        self.table.unmount(ctx.ui.window);
        self.analytics.unmount(ctx.ui.window);
        self.pane_lease = None;
        self.book_waker = None;
        self.coord_waker = None;
    }
}
