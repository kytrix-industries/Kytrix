use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashSet;
use audio::hub::AudioHub;
use data_core::address::EvmAddress;
use i18n::locale::Locale;
use market_model::{
    error::VenueLoadState,
    hyperliquid::{HyperliquidLedgerEvent, HyperliquidUserFill},
    ports::{CatalogReader, HyperliquidWalletSource},
    venue::{VenueId, VenueMask},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::feedback::{ToastItem, ToastTone},
    kit::icon::IconName,
    math::{clamp_f32, px},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::VenueHostRequest,
    status::{
        ACTION_CONFIGURE_CREDENTIALS, WidgetStatusState, action_connect_venue, venue_waiting_notice,
    },
};

use crate::{
    alerts::{AlertBatchInput, is_live_feed_ledger_kind},
    charts::EquityChartMode,
    clock::{SystemWalletClock, WalletClock},
    config::{
        HistoryWindow, HyperliquidWalletConfig, OverviewChartMode, SortDirection, WalletEntry,
        next_color_index, parse_tags_csv, sanitize_alias, sanitize_note,
    },
    dialog::{AlertSettingsPopover, ManageWalletsDialog, WalletDraft},
    engine::{
        FastPriceBook, LiveFeedFilter, LiveFeedStore, TableKind, TableQuery, TableSortColumn,
        TableViewProjection, WalletAccountState, WalletDirtyFlags, WalletEngine,
    },
    format::DisplayPrecision,
    service::{DetailHistoryData, HistoryFetchKind, HyperliquidWalletService, WalletServiceEvent},
    sound::HYPERLIQUID_WALLET_SOUND_CUES,
    view::{
        detail::{DetailSyncParams, DetailView, detail_table_kind},
        live_feed::{LiveFeedSyncParams, LiveFeedView},
        overview::{OverviewSyncParams, OverviewView},
        sidebar::SidebarPool,
        table_pool::{TableRowContextData, TableSyncContext},
        types::{
            LayoutMode, LedgerSubTab, OrdersSubTab, PositionsSubTab, PrimaryDetailTab,
            TABLE_ROW_HEIGHT_PX, ViewAction, WorkspaceStage, ls, mount_divider_v, row_w,
        },
    },
};

#[derive(Clone, Debug)]
pub struct WalletWarm {
    pub stage: WorkspaceStage,
    pub detail_tab: PrimaryDetailTab,
    pub pos_sub: PositionsSubTab,
    pub ord_sub: OrdersSubTab,
    pub led_sub: LedgerSubTab,
    pub eq_mode: EquityChartMode,
    pub search_coin: SmolStr,
    pub dex_filter: Option<SmolStr>,
    pub time_bucket: Option<(i64, i64)>,
    pub overview_scroll_y: f32,
    pub analytics_scroll_y: f32,
    pub table_scroll_y: f32,
    pub live_feed_filter: LiveFeedFilter,
    pub sort_col: TableSortColumn,
    pub sort_dir: SortDirection,
    pub precision: DisplayPrecision,
    pub price_book: FastPriceBook,
    pub wallets: Vec<(EvmAddress, WalletAccountState)>,
    pub live_feed: LiveFeedStore,
}

pub struct HyperliquidWalletWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    sidebar_divider: NodeId,
    sidebar: SidebarPool,
    overview: OverviewView,
    live_feed_view: LiveFeedView,
    detail: DetailView,

    actions: Rc<RefCell<Vec<ViewAction>>>,
    config: HyperliquidWalletConfig,
    engine: WalletEngine,
    stage: WorkspaceStage,
    layout_mode: LayoutMode,
    detail_tab: PrimaryDetailTab,
    pos_sub: PositionsSubTab,
    ord_sub: OrdersSubTab,
    led_sub: LedgerSubTab,
    eq_mode: EquityChartMode,
    search_coin: SmolStr,
    dex_filter: Option<SmolStr>,
    time_bucket: Option<(i64, i64)>,
    table_scroll_y: f32,
    sort_col: TableSortColumn,
    sort_dir: SortDirection,
    live_feed_filter: LiveFeedFilter,
    live_feed_indices: Vec<usize>,
    last_live_feed_proj_sig: Option<(
        u64,
        LiveFeedFilter,
        SmolStr,
        TableSortColumn,
        SortDirection,
        u64,
    )>,
    config_tags_rev: u64,
    table_cache: TableViewProjection,

    manage_dialog: Option<ManageWalletsDialog>,
    alerts_popover: AlertSettingsPopover,
    alerts_anchor: Option<NodeId>,

    clock: Arc<dyn WalletClock>,
    audio: Option<Arc<AudioHub>>,
    catalog: Option<Arc<dyn CatalogReader>>,
    wallet_source: Option<Arc<dyn HyperliquidWalletSource>>,
    service: Option<HyperliquidWalletService>,
    wallet_generations: ahash::AHashMap<EvmAddress, u64>,
    loaded_history: ahash::AHashMap<(EvmAddress, HistoryFetchKind), HistoryWindow>,
    suppress_alerts: bool,

    last_catalog_gen: u64,
    last_venue_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_market_scheme: MarketColorScheme,
    last_body_w: f32,
    last_narrow: Option<bool>,
    status_dirty: bool,
    modal_dirty: bool,
}

impl HyperliquidWalletWidget {
    pub fn config_ref(&self) -> &HyperliquidWalletConfig {
        &self.config
    }

    pub fn engine(&self) -> &WalletEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut WalletEngine {
        &mut self.engine
    }

    pub fn service_mut(&mut self) -> Option<&mut HyperliquidWalletService> {
        self.service.as_mut()
    }

    pub const fn stage(&self) -> WorkspaceStage {
        self.stage
    }

    pub const fn detail_tab(&self) -> PrimaryDetailTab {
        self.detail_tab
    }

    pub const fn layout_mode(&self) -> LayoutMode {
        self.layout_mode
    }

    pub const fn is_manage_dialog_open(&self) -> bool {
        self.manage_dialog.is_some()
    }

    pub fn is_alerts_popover_open(&self, ctx: &WidgetContext<'_>) -> bool {
        self.alerts_popover.is_open(ctx.ui.window)
    }

    pub const fn overview(&self) -> &OverviewView {
        &self.overview
    }

    pub const fn detail(&self) -> &DetailView {
        &self.detail
    }

    pub const fn live_feed_view(&self) -> &LiveFeedView {
        &self.live_feed_view
    }

    pub const fn sidebar(&self) -> &SidebarPool {
        &self.sidebar
    }

    fn next_generation(&mut self, address: EvmAddress) -> u64 {
        let entry = self.wallet_generations.entry(address).or_insert(0);
        *entry = entry.wrapping_add(1);
        *entry
    }

    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.catalog.is_none() {
            self.catalog = ctx.host.service::<dyn CatalogReader>();
        }
        if self.wallet_source.is_none() {
            self.wallet_source = ctx.host.service::<dyn HyperliquidWalletSource>();
        }
        if self.service.is_none()
            && let (Some(cat), Some(src)) = (&self.catalog, &self.wallet_source)
        {
            self.service = Some(HyperliquidWalletService::new(
                Arc::clone(cat),
                Arc::clone(src),
                Arc::clone(&self.clock),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn is_venue_ready(&self, ctx: &WidgetContext<'_>) -> bool {
        matches!(
            ctx.host.venue_state(VenueId::Hyperliquid),
            VenueLoadState::Loaded
        )
    }

    fn sync_streams_with_config(&mut self, ctx: &WidgetContext<'_>, force_restart: bool) {
        if !self.is_venue_ready(ctx) {
            if let Some(svc) = self.service.as_mut() {
                svc.stop_all();
            }
            self.wallet_generations.clear();
            self.loaded_history.clear();
            return;
        }
        if !self.ensure_service(ctx) {
            return;
        }
        let wanted: Vec<EvmAddress> = self.config.wallets.iter().map(|w| w.address).collect();
        let wanted_set: AHashSet<EvmAddress> = wanted.iter().copied().collect();

        let existing_keys: Vec<EvmAddress> = self.wallet_generations.keys().copied().collect();
        for addr in existing_keys {
            if !wanted_set.contains(&addr) {
                if let Some(svc) = self.service.as_mut() {
                    svc.stop_wallet(addr);
                }
                self.wallet_generations.remove(&addr);
                self.loaded_history.retain(|(a, _), _| *a != addr);
            }
        }

        if wanted.is_empty() {
            if let Some(svc) = self.service.as_mut() {
                svc.stop_shared_fast_contexts();
                svc.stop_detail_live();
            }
            return;
        }

        for addr in wanted {
            let need_start = force_restart || !self.wallet_generations.contains_key(&addr);
            if need_start {
                let generation = self.next_generation(addr);
                if let Some(svc) = self.service.as_mut() {
                    svc.start_wallet_core(addr, generation);
                }
            }
        }

        match self.stage {
            WorkspaceStage::Detail(addr) if wanted_set.contains(&addr) => {
                let generation = self
                    .wallet_generations
                    .get(&addr)
                    .copied()
                    .unwrap_or_else(|| self.next_generation(addr));
                let need_live = force_restart
                    || self.service.as_mut().is_some_and(|s| {
                        !s.is_stream_active(&crate::service::WalletStreamKey::DetailLive(addr))
                    });
                if need_live && let Some(svc) = self.service.as_mut() {
                    svc.start_detail_live(addr, generation);
                }
                self.ensure_detail_history_for(addr);
            }
            _ => {
                if let Some(svc) = self.service.as_mut() {
                    svc.stop_detail_live();
                }
            }
        }
    }

    fn ensure_detail_history_for(&mut self, addr: EvmAddress) {
        let win = self.config.history_window;
        let generation = self.wallet_generations.get(&addr).copied().unwrap_or(1);
        let kinds = [
            HistoryFetchKind::Fills,
            HistoryFetchKind::Fundings,
            HistoryFetchKind::Ledger,
        ];
        for kind in kinds {
            if self.loaded_history.get(&(addr, kind)) == Some(&win) {
                if let Some(svc) = self.service.as_mut() {
                    svc.cancel_detail_history(addr, kind);
                }
            } else if let Some(svc) = self.service.as_mut() {
                svc.request_detail_history(addr, kind, win, generation);
            }
        }
    }

    fn set_stage(&mut self, next: WorkspaceStage, _ctx: &mut WidgetContext<'_>) {
        if self.stage == next {
            return;
        }
        let prev = self.stage;
        self.stage = next;
        self.table_scroll_y = 0.0;

        if matches!(prev, WorkspaceStage::Detail(_))
            && !matches!(next, WorkspaceStage::Detail(_))
            && let Some(svc) = self.service.as_mut()
        {
            svc.stop_detail_live();
        }
        if let WorkspaceStage::Detail(addr) = next {
            self.time_bucket = None;
            let generation = self.wallet_generations.get(&addr).copied().unwrap_or(1);
            if let Some(svc) = self.service.as_mut() {
                svc.start_detail_live(addr, generation);
            }
            self.ensure_detail_history_for(addr);
        }

        self.engine.dirty.insert(
            WalletDirtyFlags::SIDEBAR
                | WalletDirtyFlags::OVERVIEW
                | WalletDirtyFlags::LIVE_FEED
                | WalletDirtyFlags::DETAIL_KPI
                | WalletDirtyFlags::DETAIL_ANALYTICS
                | WalletDirtyFlags::DETAIL_TABLE
                | WalletDirtyFlags::TOOLBAR,
        );
    }

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let events = match self.service.as_mut() {
            Some(svc) => svc.drain_events(),
            None => return,
        };
        if events.is_empty() {
            return;
        }

        let now_ms = self.clock.now_ms();
        let tr = ctx.host.language.translate();

        for ev in events {
            match ev {
                WalletServiceEvent::PrecisionReady {
                    precision,
                    spot_pairs,
                } => {
                    self.engine.set_precision(precision);
                    self.engine.apply_spot_pairs(&spot_pairs);
                }
                WalletServiceEvent::FastAssetContexts { contexts } => {
                    let active_detail = match self.stage {
                        WorkspaceStage::Detail(addr) => Some(addr),
                        _ => None,
                    };
                    let active_table_price_sensitive =
                        matches!(self.detail_tab, PrimaryDetailTab::Positions)
                            && matches!(
                                self.pos_sub,
                                PositionsSubTab::Perps | PositionsSubTab::Spot
                            );
                    let _ = self.engine.apply_fast_contexts_scoped(
                        &contexts,
                        active_detail,
                        active_table_price_sensitive,
                    );
                }
                WalletServiceEvent::WalletCoreSnapshot {
                    address,
                    generation,
                    perp,
                    spot,
                    vaults,
                    portfolio,
                    fills,
                    ledger,
                    synced_at_ms,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    let (added_fills, added_ledger) = {
                        let Some(state) = self.engine.wallets.get_mut(&address) else {
                            continue;
                        };
                        state.initial_loaded = true;
                        state.degraded = false;
                        state.error = None;
                        state.last_sync_ms = Some(synced_at_ms);
                        state.set_clearinghouse(perp);
                        state.set_spot(spot);
                        state.set_vaults(vaults);
                        state.set_portfolio(portfolio);
                        let af = state.ingest_fills(fills);
                        let al = state.ingest_ledger(ledger);
                        (af, al)
                    };
                    self.record_feed_and_alerts(
                        address,
                        true,
                        &added_fills,
                        &added_ledger,
                        now_ms,
                        tr,
                        ctx,
                    );
                    self.mark_wallet_dirty(address);
                }
                WalletServiceEvent::ClearinghouseUpdate {
                    address,
                    generation,
                    state: perp,
                    ..
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.initial_loaded = true;
                        st.degraded = false;
                        st.error = None;
                        st.last_sync_ms = Some(now_ms);
                        st.set_clearinghouse(perp);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::SpotUpdate {
                    address,
                    generation,
                    state: spot,
                    ..
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.initial_loaded = true;
                        st.degraded = false;
                        st.error = None;
                        st.last_sync_ms = Some(now_ms);
                        st.set_spot(spot);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::UserFillsUpdate {
                    address,
                    generation,
                    is_snapshot,
                    is_backfill,
                    fills,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    let added = if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.ingest_fills(fills)
                    } else {
                        continue;
                    };
                    self.record_feed_and_alerts(
                        address,
                        is_snapshot || is_backfill,
                        &added,
                        &[],
                        now_ms,
                        tr,
                        ctx,
                    );
                    if self.config.overview_chart_mode == OverviewChartMode::ActivityTimeline {
                        self.engine.dirty.insert(WalletDirtyFlags::OVERVIEW);
                    }
                    if self.stage == WorkspaceStage::Detail(address) {
                        self.engine.dirty.insert(
                            WalletDirtyFlags::DETAIL_ANALYTICS | WalletDirtyFlags::DETAIL_TABLE,
                        );
                    }
                }
                WalletServiceEvent::UserLedgerUpdate {
                    address,
                    generation,
                    is_snapshot,
                    is_backfill,
                    events,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    let added = if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.ingest_ledger(events)
                    } else {
                        continue;
                    };
                    self.record_feed_and_alerts(
                        address,
                        is_snapshot || is_backfill,
                        &[],
                        &added,
                        now_ms,
                        tr,
                        ctx,
                    );
                    self.mark_wallet_dirty(address);
                }
                WalletServiceEvent::PortfolioAndVaultsRefreshed {
                    address,
                    generation,
                    portfolio,
                    vaults,
                    synced_at_ms,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.set_portfolio(portfolio);
                        st.set_vaults(vaults);
                        st.last_sync_ms = Some(synced_at_ms);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::WalletCoreStatus {
                    address,
                    generation,
                    degraded,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.degraded = degraded;
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::WalletCoreFailed {
                    address,
                    generation,
                    error,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.error = Some(error);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::DetailLiveSnapshot {
                    address,
                    generation,
                    open_orders,
                    historical_orders,
                    fundings,
                    twap_fills,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.replace_all_open_orders(open_orders);
                        st.set_historical_orders(historical_orders);
                        st.ingest_fundings(fundings);
                        st.ingest_twap_fills(twap_fills);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::OpenOrdersUpdate {
                    address,
                    generation,
                    dex,
                    replace_all,
                    orders,
                    ..
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        if replace_all {
                            st.replace_all_open_orders(orders);
                        } else {
                            st.replace_open_orders(dex, orders);
                        }
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::UserFundingsUpdate {
                    address,
                    generation,
                    events,
                    ..
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.ingest_fundings(events);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::UserTwapFillsUpdate {
                    address,
                    generation,
                    fills,
                    ..
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.ingest_twap_fills(fills);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::DetailLiveFailed {
                    address,
                    generation,
                    error,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.error = Some(error);
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::DetailHistoryLoaded {
                    address,
                    kind,
                    window,
                    generation,
                    data,
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation)
                        || window != self.config.history_window
                    {
                        continue;
                    }
                    self.loaded_history.insert((address, kind), window);
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        match data {
                            DetailHistoryData::Fills(fills) => {
                                st.ingest_fills(fills);
                            }
                            DetailHistoryData::Fundings(events) => {
                                st.ingest_fundings(events);
                            }
                            DetailHistoryData::Ledger(events) => {
                                st.ingest_ledger(events);
                            }
                        }
                        self.mark_wallet_dirty(address);
                    }
                }
                WalletServiceEvent::DetailHistoryFailed {
                    address,
                    generation,
                    error,
                    ..
                } => {
                    if self.wallet_generations.get(&address).copied() != Some(generation) {
                        continue;
                    }
                    if let Some(st) = self.engine.wallets.get_mut(&address) {
                        st.error = Some(error);
                        self.mark_wallet_dirty(address);
                    }
                }
            }
        }
    }

    fn record_feed_and_alerts(
        &mut self,
        address: EvmAddress,
        is_snapshot: bool,
        fills: &[HyperliquidUserFill],
        ledger: &[HyperliquidLedgerEvent],
        now_ms: i64,
        tr: &i18n::translate::Translate,
        ctx: &WidgetContext<'_>,
    ) {
        let mut feed_changed = false;
        for fill in fills {
            if self.engine.live_feed.would_accept_timestamp(fill.timestamp) {
                feed_changed |= self.engine.live_feed.push_fill(fill.clone());
            }
        }
        for ev in ledger {
            if is_live_feed_ledger_kind(ev.kind.as_str())
                && self.engine.live_feed.would_accept_timestamp(ev.timestamp)
            {
                feed_changed |= self.engine.live_feed.push_ledger(ev.clone());
            }
        }
        if feed_changed {
            self.engine.dirty.insert(WalletDirtyFlags::LIVE_FEED);
        }

        if let Some(entry) = self.config.entry(address) {
            let fill_refs: Vec<&HyperliquidUserFill> = fills.iter().collect();
            let ledger_refs: Vec<&HyperliquidLedgerEvent> = ledger.iter().collect();
            let out = self.engine.alerts.evaluate_batch(AlertBatchInput {
                entry,
                config: &self.config,
                is_snapshot,
                suppress_alerts: self.suppress_alerts,
                new_fills: &fill_refs,
                new_ledger: &ledger_refs,
                precision: &self.engine.precision,
                now_ms,
                translate: tr,
            });
            if let Some(toast) = out.toast {
                ctx.push_toast(toast);
            }
            if let Some(tone) = out.tone
                && let Some(audio) = &self.audio
            {
                audio.play_cue(tone.cue_id().as_str());
            }
        }
    }

    fn mark_wallet_dirty(&mut self, address: EvmAddress) {
        self.engine
            .dirty
            .insert(WalletDirtyFlags::SIDEBAR | WalletDirtyFlags::OVERVIEW);
        if self.stage == WorkspaceStage::Detail(address) {
            self.engine.dirty.insert(
                WalletDirtyFlags::DETAIL_KPI
                    | WalletDirtyFlags::DETAIL_ANALYTICS
                    | WalletDirtyFlags::DETAIL_TABLE,
            );
        }
    }

    fn drain_and_apply_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let drained: Vec<ViewAction> = self.actions.borrow_mut().drain(..).collect();
        if drained.is_empty() {
            return;
        }
        let now_ms = self.clock.now_ms();
        let theme = ctx.ui.theme.clone();

        for action in drained {
            match action {
                ViewAction::OpenOverview => self.set_stage(WorkspaceStage::Overview, ctx),
                ViewAction::OpenLiveFeed => self.set_stage(WorkspaceStage::LiveFeed, ctx),
                ViewAction::SelectWallet(addr) => {
                    self.set_stage(WorkspaceStage::Detail(addr), ctx);
                }
                ViewAction::BackFromDetail => self.set_stage(WorkspaceStage::Overview, ctx),
                ViewAction::SelectDetailTab(tab) => {
                    if self.detail_tab != tab {
                        self.detail_tab = tab;
                        self.table_scroll_y = 0.0;
                        self.engine.dirty.insert(
                            WalletDirtyFlags::DETAIL_ANALYTICS
                                | WalletDirtyFlags::DETAIL_TABLE
                                | WalletDirtyFlags::TOOLBAR,
                        );
                    }
                }
                ViewAction::SelectPositionsSubTab(sub) => {
                    if self.pos_sub != sub {
                        self.pos_sub = sub;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::DETAIL_TABLE | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SelectOrdersSubTab(sub) => {
                    if self.ord_sub != sub {
                        self.ord_sub = sub;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::DETAIL_TABLE | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SelectLedgerSubTab(sub) => {
                    if self.led_sub != sub {
                        self.led_sub = sub;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::DETAIL_TABLE | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SetPortfolioRange(range) => {
                    if self.config.portfolio_range != range {
                        self.config.portfolio_range = range;
                        ctx.mark_config_dirty();
                        self.engine.dirty.insert(
                            WalletDirtyFlags::OVERVIEW
                                | WalletDirtyFlags::DETAIL_ANALYTICS
                                | WalletDirtyFlags::TOOLBAR,
                        );
                    }
                }
                ViewAction::SetPortfolioScope(scope) => {
                    if self.config.portfolio_scope != scope {
                        self.config.portfolio_scope = scope;
                        ctx.mark_config_dirty();
                        self.engine.dirty.insert(
                            WalletDirtyFlags::OVERVIEW
                                | WalletDirtyFlags::DETAIL_ANALYTICS
                                | WalletDirtyFlags::TOOLBAR,
                        );
                    }
                }
                ViewAction::SetWalletSortKey(key) => {
                    if self.config.wallet_sort_key != key {
                        self.config.wallet_sort_key = key;
                        ctx.mark_config_dirty();
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::OVERVIEW | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::FlipWalletSortDir => {
                    self.config.wallet_sort_dir = self.config.wallet_sort_dir.flipped();
                    ctx.mark_config_dirty();
                    self.engine
                        .dirty
                        .insert(WalletDirtyFlags::OVERVIEW | WalletDirtyFlags::TOOLBAR);
                }
                ViewAction::SetTagFilter(tag) => {
                    if self.config.tag_filter != tag {
                        self.config.tag_filter = tag;
                        ctx.mark_config_dirty();
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::OVERVIEW | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SetOverviewChartMode(mode) => {
                    if self.config.overview_chart_mode != mode {
                        self.config.overview_chart_mode = mode;
                        ctx.mark_config_dirty();
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::OVERVIEW | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::TogglePrivacy => {
                    self.config.privacy_mode = !self.config.privacy_mode;
                    ctx.mark_config_dirty();
                    match self.stage {
                        WorkspaceStage::Overview => {
                            self.overview.sync_privacy_button(
                                ctx.ui.window,
                                &theme,
                                &ctx.host.language,
                                self.config.privacy_mode,
                            );
                            self.engine
                                .dirty
                                .insert(WalletDirtyFlags::SIDEBAR | WalletDirtyFlags::OVERVIEW);
                        }
                        WorkspaceStage::LiveFeed => {
                            self.engine.dirty.insert(
                                WalletDirtyFlags::SIDEBAR
                                    | WalletDirtyFlags::LIVE_FEED
                                    | WalletDirtyFlags::TOOLBAR,
                            );
                        }
                        WorkspaceStage::Detail(_) => {
                            self.engine.dirty.insert(
                                WalletDirtyFlags::SIDEBAR
                                    | WalletDirtyFlags::DETAIL_KPI
                                    | WalletDirtyFlags::DETAIL_ANALYTICS
                                    | WalletDirtyFlags::DETAIL_TABLE
                                    | WalletDirtyFlags::TOOLBAR,
                            );
                        }
                    }
                }
                ViewAction::SetExplorer(exp) => {
                    if self.config.explorer != exp {
                        self.config.explorer = exp;
                        ctx.mark_config_dirty();
                        self.engine.dirty.insert(WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::ToggleHideSpotDust(hide) => {
                    if self.config.hide_spot_dust != hide {
                        self.config.hide_spot_dust = hide;
                        ctx.mark_config_dirty();
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::DETAIL_TABLE | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SetHistoryWindow(win) => {
                    if self.config.history_window != win {
                        self.config.history_window = win;
                        ctx.mark_config_dirty();
                        if let WorkspaceStage::Detail(addr) = self.stage {
                            self.ensure_detail_history_for(addr);
                        }
                        self.engine.dirty.insert(
                            WalletDirtyFlags::DETAIL_ANALYTICS
                                | WalletDirtyFlags::DETAIL_TABLE
                                | WalletDirtyFlags::TOOLBAR,
                        );
                    }
                }
                ViewAction::SetTimelineWindow(win) => {
                    if self.config.timeline_window != win {
                        self.config.timeline_window = win;
                        ctx.mark_config_dirty();
                        self.engine.dirty.insert(
                            WalletDirtyFlags::OVERVIEW | WalletDirtyFlags::DETAIL_ANALYTICS,
                        );
                    }
                }
                ViewAction::SetTimelineMetric(metric) => {
                    if self.config.timeline_metric != metric {
                        self.config.timeline_metric = metric;
                        ctx.mark_config_dirty();
                        self.engine.dirty.insert(
                            WalletDirtyFlags::OVERVIEW | WalletDirtyFlags::DETAIL_ANALYTICS,
                        );
                    }
                }
                ViewAction::SetEquityChartMode(mode) => {
                    if self.eq_mode != mode {
                        self.eq_mode = mode;
                        self.engine.dirty.insert(WalletDirtyFlags::DETAIL_ANALYTICS);
                    }
                }
                ViewAction::RefreshAll => {
                    self.sync_streams_with_config(ctx, true);
                }
                ViewAction::RefreshWallet(addr) => {
                    if self.config.entry(addr).is_some() {
                        let generation = self.next_generation(addr);
                        if let Some(svc) = self.service.as_mut() {
                            svc.start_wallet_core(addr, generation);
                            if self.stage == WorkspaceStage::Detail(addr) {
                                svc.start_detail_live(addr, generation);
                                self.loaded_history.retain(|(a, _), _| *a != addr);
                                self.ensure_detail_history_for(addr);
                            }
                        }
                    }
                }
                ViewAction::SetFeedWallet(target) => {
                    if self.live_feed_filter.wallet != target {
                        self.live_feed_filter.wallet = target;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::LIVE_FEED | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SetFeedTag(tag) => {
                    if self.live_feed_filter.tag != tag {
                        self.live_feed_filter.tag = tag;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::LIVE_FEED | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SetFeedCategory(cat) => {
                    if self.live_feed_filter.category != cat {
                        self.live_feed_filter.category = cat;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::LIVE_FEED | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SetFeedMinNotional(min_usd) => {
                    if self.live_feed_filter.min_notional_usd != min_usd {
                        self.live_feed_filter.min_notional_usd = min_usd;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::LIVE_FEED | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SetSearchCoin(coin) => {
                    if self.search_coin != coin {
                        self.search_coin = coin;
                        self.table_scroll_y = 0.0;
                        self.engine.dirty.insert(
                            WalletDirtyFlags::LIVE_FEED
                                | WalletDirtyFlags::DETAIL_TABLE
                                | WalletDirtyFlags::TOOLBAR,
                        );
                    }
                }
                ViewAction::SetDexFilter(dex) => {
                    if self.dex_filter != dex {
                        self.dex_filter = dex;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::DETAIL_TABLE | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::ClearTimeBucketFilter => {
                    if self.time_bucket.is_some() {
                        self.time_bucket = None;
                        self.table_scroll_y = 0.0;
                        self.engine
                            .dirty
                            .insert(WalletDirtyFlags::DETAIL_TABLE | WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::ToggleTableSort(col) => {
                    if self.sort_col == col {
                        self.sort_dir = self.sort_dir.flipped();
                    } else {
                        self.sort_col = col;
                        self.sort_dir = SortDirection::Desc;
                    }
                    self.table_scroll_y = 0.0;
                    self.engine
                        .dirty
                        .insert(WalletDirtyFlags::LIVE_FEED | WalletDirtyFlags::DETAIL_TABLE);
                }
                ViewAction::ScrollTable(dy) => {
                    let next = self.table_scroll_y + dy;
                    self.apply_table_scroll(ctx, next);
                }
                ViewAction::SetTableScroll(next_y) => {
                    self.apply_table_scroll(ctx, next_y);
                }
                ViewAction::TableRowClick(row_idx) => {
                    if self.stage == WorkspaceStage::LiveFeed
                        && let Some(&feed_idx) = self.live_feed_indices.get(row_idx)
                        && let Some(entry) = self.engine.live_feed.get(feed_idx)
                    {
                        self.set_stage(WorkspaceStage::Detail(entry.wallet), ctx);
                    }
                }
                ViewAction::TableRightClick {
                    row_index,
                    position,
                } => {
                    self.open_table_context_menu(ctx, row_index, position);
                }
                ViewAction::ScrollOverview(dy) => {
                    let next_y = self.overview.scroll_y() + dy;
                    if self.overview.scroll_only(ctx.ui.window, next_y) {
                        self.engine.dirty.insert(WalletDirtyFlags::OVERVIEW);
                    }
                }
                ViewAction::SetOverviewScroll(next_y) => {
                    if self.overview.scroll_only(ctx.ui.window, next_y) {
                        self.engine.dirty.insert(WalletDirtyFlags::OVERVIEW);
                    }
                }
                ViewAction::ScrollAnalytics(dy) => {
                    self.detail.analytics_mut().scroll_by(ctx.ui.window, dy);
                }
                ViewAction::SetAnalyticsScroll(next_y) => {
                    self.detail
                        .analytics_mut()
                        .set_scroll(ctx.ui.window, next_y);
                }
                ViewAction::OverviewChartHover { slot, position } => {
                    self.overview.handle_chart_hover(
                        ctx.ui.window,
                        &theme,
                        &ctx.host.language,
                        &self.config,
                        &mut self.engine,
                        self.last_time_zone,
                        now_ms,
                        slot,
                        position,
                    );
                }
                ViewAction::OverviewChartLeave(slot) => {
                    self.overview
                        .handle_chart_leave(ctx.ui.window, &theme, slot);
                }
                ViewAction::EquityChartHover(position) => {
                    if let WorkspaceStage::Detail(addr) = self.stage
                        && let Some(w) = self.engine.wallets.get_mut(&addr)
                    {
                        self.detail.analytics_mut().handle_equity_hover(
                            ctx.ui.window,
                            &theme,
                            w,
                            self.eq_mode,
                            self.config.portfolio_range,
                            self.config.portfolio_scope,
                            self.config.privacy_mode,
                            self.last_time_zone,
                            &ctx.host.language,
                            position,
                        );
                    }
                }
                ViewAction::EquityChartLeave | ViewAction::DrawdownChartLeave => {
                    self.detail
                        .analytics_mut()
                        .clear_linked_equity_hover(ctx.ui.window, &theme);
                }
                ViewAction::DrawdownChartHover(position) => {
                    if let WorkspaceStage::Detail(addr) = self.stage
                        && let Some(w) = self.engine.wallets.get_mut(&addr)
                    {
                        self.detail.analytics_mut().handle_drawdown_hover(
                            ctx.ui.window,
                            &theme,
                            w,
                            self.eq_mode,
                            self.config.portfolio_range,
                            self.config.portfolio_scope,
                            self.config.privacy_mode,
                            self.last_time_zone,
                            &ctx.host.language,
                            position,
                        );
                    }
                }
                ViewAction::DailyChartHover(position) => {
                    if let WorkspaceStage::Detail(addr) = self.stage
                        && let Some(w) = self.engine.wallets.get_mut(&addr)
                    {
                        self.detail.analytics_mut().handle_daily_hover(
                            ctx.ui.window,
                            &theme,
                            w,
                            self.config.history_window,
                            now_ms,
                            self.config.privacy_mode,
                            self.last_time_zone,
                            &ctx.host.language,
                            position,
                        );
                    }
                }
                ViewAction::DailyChartLeave => {
                    self.detail
                        .analytics_mut()
                        .clear_daily_hover(ctx.ui.window, &theme);
                }
                ViewAction::CoinChartHover(position) => {
                    if let WorkspaceStage::Detail(addr) = self.stage
                        && let Some(w) = self.engine.wallets.get_mut(&addr)
                    {
                        self.detail.analytics_mut().handle_coin_hover(
                            ctx.ui.window,
                            &theme,
                            w,
                            self.config.history_window,
                            now_ms,
                            self.config.privacy_mode,
                            &ctx.host.language,
                            position,
                        );
                    }
                }
                ViewAction::CoinChartLeave => {
                    self.detail
                        .analytics_mut()
                        .clear_coin_hover(ctx.ui.window, &theme);
                }
                ViewAction::TimelineChartHover(position) => {
                    if let WorkspaceStage::Detail(addr) = self.stage
                        && let Some(w) = self.engine.wallets.get_mut(&addr)
                    {
                        let tl = w.execution_timeline(self.config.timeline_window, now_ms, 24);
                        self.detail.analytics_mut().handle_timeline_hover(
                            ctx.ui.window,
                            &theme,
                            tl,
                            self.config.timeline_metric,
                            self.config.privacy_mode,
                            self.last_time_zone,
                            &ctx.host.language,
                            position,
                        );
                    }
                }
                ViewAction::TimelineChartLeave => {
                    self.detail
                        .analytics_mut()
                        .clear_timeline_hover(ctx.ui.window, &theme);
                }
                ViewAction::TimelineChartClick(position) => {
                    if let Some((start_ms, end_ms)) = self
                        .detail
                        .analytics()
                        .hit_test_timeline_bucket(ctx.ui.window, position)
                    {
                        self.time_bucket = Some((start_ms, end_ms));
                        self.detail_tab = PrimaryDetailTab::Fills;
                        self.table_scroll_y = 0.0;
                        self.engine.dirty.insert(
                            WalletDirtyFlags::DETAIL_TABLE
                                | WalletDirtyFlags::DETAIL_ANALYTICS
                                | WalletDirtyFlags::TOOLBAR,
                        );
                    }
                }
                ViewAction::TreemapHover(hovered) => {
                    self.detail.analytics_mut().handle_treemap_hover(
                        ctx.ui.window,
                        &theme,
                        &ctx.host.language,
                        hovered,
                    );
                }
                ViewAction::CopyText(txt) => {
                    ctx.host.set_clipboard(txt.as_str());
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Success,
                        ctx.text("widget.hyperliquid_wallet.copied_address"),
                    ));
                }
                ViewAction::OpenUrl(url) => {
                    ctx.host.open_url(url.as_str());
                }
                ViewAction::FilterByCoin(coin) => {
                    self.search_coin = coin;
                    self.table_scroll_y = 0.0;
                    self.engine.dirty.insert(
                        WalletDirtyFlags::LIVE_FEED
                            | WalletDirtyFlags::DETAIL_TABLE
                            | WalletDirtyFlags::TOOLBAR,
                    );
                }
                ViewAction::ClearCoinFilter => {
                    if !self.search_coin.is_empty() {
                        self.search_coin = SmolStr::new_static("");
                        self.table_scroll_y = 0.0;
                        self.engine.dirty.insert(
                            WalletDirtyFlags::LIVE_FEED
                                | WalletDirtyFlags::DETAIL_TABLE
                                | WalletDirtyFlags::TOOLBAR,
                        );
                    }
                }
                ViewAction::OpenManageWallets => {
                    if let Some(mut old) = self.manage_dialog.take() {
                        old.close(&mut ctx.ui);
                    }
                    let draft = WalletDraft::new_for_config(&self.config);
                    self.manage_dialog = Some(ManageWalletsDialog::new(draft));
                    self.modal_dirty = true;
                }
                ViewAction::EditWallet(addr) => {
                    if let Some(entry) = self.config.entry(addr) {
                        if let Some(mut old) = self.manage_dialog.take() {
                            old.close(&mut ctx.ui);
                        }
                        let draft = WalletDraft::from_entry(entry);
                        self.manage_dialog = Some(ManageWalletsDialog::new(draft));
                        self.modal_dirty = true;
                    }
                }
                ViewAction::CloseManageWallets => {
                    if let Some(mut dlg) = self.manage_dialog.take() {
                        dlg.close(&mut ctx.ui);
                    }
                    self.modal_dirty = false;
                }
                ViewAction::ToggleAlertsPopover(anchor) => {
                    if self.alerts_popover.is_open(ctx.ui.window) {
                        self.alerts_popover.close(ctx.ui.window);
                        self.alerts_anchor = None;
                    } else {
                        self.alerts_anchor = Some(anchor);
                        self.alerts_popover.open(
                            &mut ctx.ui,
                            anchor,
                            self.config.alerts,
                            &self.actions,
                            &ctx.host.dispatcher,
                            &ctx.host.language,
                        );
                    }
                }
                ViewAction::CloseAlertsPopover => {
                    self.alerts_popover.close(ctx.ui.window);
                    self.alerts_anchor = None;
                }
                ViewAction::UpdateAlertConfig(alerts) => {
                    if self.config.alerts != alerts {
                        self.config.alerts = alerts;
                        ctx.mark_config_dirty();
                        self.engine.dirty.insert(WalletDirtyFlags::TOOLBAR);
                    }
                }
                ViewAction::SubmitAddWallet {
                    address,
                    alias,
                    note,
                    tags_csv,
                    color_index,
                    alerts_enabled,
                } => match self.config.validate_add_address(address.as_str()) {
                    Ok(addr) => {
                        let mut entry = WalletEntry::new(addr);
                        entry.alias = sanitize_alias(alias.as_str());
                        entry.note = sanitize_note(note.as_str());
                        entry.tags = parse_tags_csv(tags_csv.as_str());
                        entry.color_index = color_index;
                        entry.alerts_enabled = alerts_enabled;
                        entry.sanitize();
                        self.config.wallets.push(entry);
                        self.config_tags_rev = self.config_tags_rev.wrapping_add(1);
                        self.engine.sync_config(&self.config);
                        self.sync_streams_with_config(ctx, false);
                        ctx.mark_config_dirty();
                        self.status_dirty = true;
                        if let Some(dlg) = self.manage_dialog.as_mut() {
                            dlg.set_draft(WalletDraft::new_for_config(&self.config));
                            dlg.set_notice(None);
                        }
                        self.modal_dirty = true;
                    }
                    Err(err) => {
                        let msg = err.localize(&ctx.host.language);
                        if let Some(dlg) = self.manage_dialog.as_mut() {
                            dlg.set_notice(Some(msg));
                        }
                        self.modal_dirty = true;
                    }
                },
                ViewAction::SubmitUpdateWallet {
                    address,
                    alias,
                    note,
                    tags_csv,
                    color_index,
                    alerts_enabled,
                } => {
                    if let Some(entry) = self.config.entry_mut(address) {
                        entry.alias = sanitize_alias(alias.as_str());
                        entry.note = sanitize_note(note.as_str());
                        entry.tags = parse_tags_csv(tags_csv.as_str());
                        entry.color_index = color_index;
                        entry.alerts_enabled = alerts_enabled;
                        entry.sanitize();
                        self.config_tags_rev = self.config_tags_rev.wrapping_add(1);
                        ctx.mark_config_dirty();
                        self.engine.dirty.insert(
                            WalletDirtyFlags::SIDEBAR
                                | WalletDirtyFlags::OVERVIEW
                                | WalletDirtyFlags::DETAIL_KPI
                                | WalletDirtyFlags::LIVE_FEED
                                | WalletDirtyFlags::TOOLBAR,
                        );
                        if let Some(dlg) = self.manage_dialog.as_mut() {
                            dlg.set_draft(WalletDraft::new_for_config(&self.config));
                            dlg.set_notice(None);
                        }
                        self.modal_dirty = true;
                    }
                }
                ViewAction::MoveWallet { address, delta } => {
                    if let Some(idx) = self
                        .config
                        .wallets
                        .iter()
                        .position(|w| w.address == address)
                    {
                        let target = if delta < 0 {
                            idx.saturating_sub((-delta) as usize)
                        } else {
                            (idx + delta as usize).min(self.config.wallets.len().saturating_sub(1))
                        };
                        if target != idx {
                            let item = self.config.wallets.remove(idx);
                            self.config.wallets.insert(target, item);
                            ctx.mark_config_dirty();
                            self.engine.dirty.insert(
                                WalletDirtyFlags::SIDEBAR
                                    | WalletDirtyFlags::OVERVIEW
                                    | WalletDirtyFlags::TOOLBAR,
                            );
                            if let Some(dlg) = self.manage_dialog.as_mut() {
                                dlg.mark_body_dirty();
                            }
                            self.modal_dirty = true;
                        }
                    }
                }
                ViewAction::DeleteWallet(address) => {
                    let prev_len = self.config.wallets.len();
                    self.config.wallets.retain(|w| w.address != address);
                    if self.config.wallets.len() != prev_len {
                        self.config_tags_rev = self.config_tags_rev.wrapping_add(1);
                        self.engine.sync_config(&self.config);
                        self.sync_streams_with_config(ctx, false);
                        if self.stage == WorkspaceStage::Detail(address) {
                            self.set_stage(WorkspaceStage::Overview, ctx);
                        }
                        ctx.mark_config_dirty();
                        self.status_dirty = true;
                        if let Some(dlg) = self.manage_dialog.as_mut() {
                            let next_draft = WalletDraft {
                                color_index: next_color_index(&self.config.wallets),
                                ..WalletDraft::new_for_config(&self.config)
                            };
                            dlg.set_draft(next_draft);
                        }
                        self.modal_dirty = true;
                    }
                }
                ViewAction::ScrollDialogWallets(dy) => {
                    let count = self.config.wallets.len();
                    if let Some(dlg) = self.manage_dialog.as_mut() {
                        dlg.scroll_list(dy, count);
                        self.modal_dirty = true;
                    }
                }
                ViewAction::SetDialogWalletsScroll(next_y) => {
                    let count = self.config.wallets.len();
                    if let Some(dlg) = self.manage_dialog.as_mut() {
                        dlg.set_scroll_y(next_y, count);
                        self.modal_dirty = true;
                    }
                }
            }
        }
    }

    fn apply_table_scroll(&mut self, ctx: &mut WidgetContext<'_>, next_y: f32) {
        let (vp_h, total_rows) = match self.stage {
            WorkspaceStage::LiveFeed => (
                self.live_feed_view
                    .table_mut()
                    .measured_viewport_height(ctx.ui.window),
                self.live_feed_indices.len(),
            ),
            WorkspaceStage::Detail(_) => (
                self.detail
                    .table_mut()
                    .measured_viewport_height(ctx.ui.window),
                self.table_cache.indices().len(),
            ),
            WorkspaceStage::Overview => return,
        };
        let max_scroll = (total_rows as f32 * TABLE_ROW_HEIGHT_PX - vp_h).max(0.0);
        let clamped = clamp_f32(next_y, 0.0, max_scroll);
        if (self.table_scroll_y - clamped).abs() > 0.05 {
            self.table_scroll_y = clamped;
            match self.stage {
                WorkspaceStage::LiveFeed => {
                    if self.engine.dirty.is_empty() {
                        let theme = ctx.ui.theme.clone();
                        let sync = TableSyncContext {
                            theme: &theme,
                            lang: &ctx.host.language,
                            time_zone: self.last_time_zone,
                            now_ms: self.clock.now_ms(),
                            precision: &self.engine.precision,
                            privacy_mode: self.config.privacy_mode,
                            explorer: self.config.explorer,
                            kind: TableKind::LiveFeed,
                            mode: self.layout_mode,
                            sort_col: self.sort_col,
                            sort_dir: self.sort_dir,
                            scroll_y: clamped,
                        };
                        self.live_feed_view.table_mut().sync_live_feed_scroll_only(
                            ctx.ui.window,
                            &sync,
                            self.engine.live_feed.entries(),
                            &self.config,
                            &self.live_feed_indices,
                        );
                    } else {
                        self.engine.dirty.insert(WalletDirtyFlags::LIVE_FEED);
                    }
                }
                WorkspaceStage::Detail(addr) => {
                    if self.engine.dirty.is_empty()
                        && let Some(wallet) = self.engine.wallets.get_mut(&addr)
                    {
                        let theme = ctx.ui.theme.clone();
                        let kind = detail_table_kind(
                            self.detail_tab,
                            self.pos_sub,
                            self.ord_sub,
                            self.led_sub,
                        );
                        let sync = TableSyncContext {
                            theme: &theme,
                            lang: &ctx.host.language,
                            time_zone: self.last_time_zone,
                            now_ms: self.clock.now_ms(),
                            precision: &self.engine.precision,
                            privacy_mode: self.config.privacy_mode,
                            explorer: self.config.explorer,
                            kind,
                            mode: self.layout_mode,
                            sort_col: self.sort_col,
                            sort_dir: self.sort_dir,
                            scroll_y: clamped,
                        };
                        self.detail.table_mut().sync_wallet_scroll_only(
                            ctx.ui.window,
                            &sync,
                            wallet,
                            &self.engine.price_book,
                            self.table_cache.indices(),
                        );
                    } else {
                        self.engine.dirty.insert(WalletDirtyFlags::DETAIL_TABLE);
                    }
                }
                WorkspaceStage::Overview => {}
            }
        }
    }

    fn open_table_context_menu(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        row_index: usize,
        position: ui::math::LogicalPoint,
    ) {
        let has_coin_filter = !self.search_coin.trim().is_empty();
        let explorer = self.config.explorer;
        match self.stage {
            WorkspaceStage::LiveFeed => {
                let Some(&idx) = self.live_feed_indices.get(row_index) else {
                    return;
                };
                let Some(entry) = self.engine.live_feed.get(idx) else {
                    return;
                };
                let row_data = TableRowContextData {
                    coin: Some(entry.coin.clone()),
                    address: Some(entry.wallet),
                    tx_hash: (!entry.tx_hash.is_empty()).then(|| entry.tx_hash.clone()),
                };
                self.live_feed_view.table_mut().open_row_context_menu(
                    &mut ctx.ui,
                    position,
                    &row_data,
                    has_coin_filter,
                    explorer,
                    Rc::clone(&self.actions),
                    ctx.host.dispatcher.clone(),
                    &ctx.host.language,
                );
            }
            WorkspaceStage::Detail(addr) => {
                let Some(&rec_idx) = self.table_cache.indices().get(row_index) else {
                    return;
                };
                let Some(wallet) = self.engine.wallets.get(&addr) else {
                    return;
                };
                let kind =
                    detail_table_kind(self.detail_tab, self.pos_sub, self.ord_sub, self.led_sub);
                let row_data = build_wallet_row_context(addr, kind, wallet, rec_idx);
                self.detail.table_mut().open_row_context_menu(
                    &mut ctx.ui,
                    position,
                    &row_data,
                    has_coin_filter,
                    explorer,
                    Rc::clone(&self.actions),
                    ctx.host.dispatcher.clone(),
                    &ctx.host.language,
                );
            }
            WorkspaceStage::Overview => {}
        }
    }

    fn flush(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(dlg) = self.manage_dialog.as_mut()
            && dlg.is_externally_dismissed(&ctx.ui)
        {
            dlg.close(&mut ctx.ui);
            self.manage_dialog = None;
            self.modal_dirty = false;
        }
        if self.modal_dirty {
            self.modal_dirty = false;
            if let Some(dlg) = self.manage_dialog.as_mut() {
                dlg.sync_ui(
                    &mut ctx.ui,
                    &self.config,
                    &self.actions,
                    &ctx.host.dispatcher,
                    &ctx.host.language,
                );
            }
        }

        if self.status_dirty {
            self.status_dirty = false;
            let state = if !self.is_venue_ready(ctx) {
                let v_state = ctx.host.venue_state(VenueId::Hyperliquid);
                let needs_creds = ctx.host.needs_credentials(VenueId::Hyperliquid);
                WidgetStatusState::Waiting(venue_waiting_notice(
                    VenueId::Hyperliquid,
                    &v_state,
                    needs_creds,
                    &ctx.host.language,
                    None,
                ))
            } else {
                WidgetStatusState::Ready
            };
            let has_content = !matches!(state, WidgetStatusState::Waiting(..));
            ctx.set_status(state, has_content);
        }

        if self.engine.dirty.is_empty() {
            return;
        }

        let dirty = self.engine.dirty;
        self.engine.dirty = WalletDirtyFlags::empty();
        let theme = ctx.ui.theme.clone();

        let narrow = matches!(self.layout_mode, LayoutMode::CompactNarrow);
        self.sidebar.set_visible(ctx.ui.window, !narrow);
        if self.last_narrow != Some(narrow) {
            self.last_narrow = Some(narrow);
            let _ = ctx.ui.window.set_layout_style(
                self.sidebar_divider,
                if narrow {
                    ls().display_none()
                } else {
                    ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0)
                },
            );
        }

        let is_ov = matches!(self.stage, WorkspaceStage::Overview);
        let is_lf = matches!(self.stage, WorkspaceStage::LiveFeed);
        let detail_addr = match self.stage {
            WorkspaceStage::Detail(a) if self.config.entry(a).is_some() => Some(a),
            _ => None,
        };
        if matches!(self.stage, WorkspaceStage::Detail(_)) && detail_addr.is_none() {
            self.stage = WorkspaceStage::Overview;
        }
        let is_det = detail_addr.is_some();
        self.overview.set_visible(ctx.ui.window, &theme, is_ov);
        self.live_feed_view.set_visible(ctx.ui.window, is_lf);
        self.detail.set_visible(ctx.ui.window, &theme, is_det);

        let now_ms = self.clock.now_ms();

        let sync_sidebar = !narrow && dirty.intersects(WalletDirtyFlags::SIDEBAR);
        let sync_ov =
            is_ov && dirty.intersects(WalletDirtyFlags::OVERVIEW | WalletDirtyFlags::TOOLBAR);
        let ordered =
            (sync_sidebar || sync_ov).then(|| self.engine.sorted_filtered_wallets(&self.config));

        if sync_sidebar && let Some(ordered) = ordered.as_deref() {
            self.sidebar.sync(
                ctx.ui.window,
                &theme,
                &ctx.host.language,
                &self.config,
                &mut self.engine,
                ordered,
                self.stage,
            );
        }

        if sync_ov && let Some(ordered) = ordered.as_deref() {
            let sync_tb = dirty.intersects(WalletDirtyFlags::TOOLBAR);
            self.overview.sync(
                &mut ctx.ui,
                OverviewSyncParams {
                    lang: &ctx.host.language,
                    config: &self.config,
                    ordered_wallets: ordered,
                    mode: self.layout_mode,
                    time_zone: self.last_time_zone,
                    now_ms,
                    sync_toolbar: sync_tb,
                },
                &mut self.engine,
                &self.actions,
                &ctx.host.dispatcher,
            );
        }

        if is_lf && dirty.intersects(WalletDirtyFlags::LIVE_FEED | WalletDirtyFlags::TOOLBAR) {
            let proj_sig = (
                self.engine.live_feed.rev(),
                self.live_feed_filter.clone(),
                self.search_coin.clone(),
                self.sort_col,
                self.sort_dir,
                self.config_tags_rev,
            );
            if dirty.intersects(WalletDirtyFlags::LIVE_FEED)
                || self.last_live_feed_proj_sig.as_ref() != Some(&proj_sig)
            {
                self.last_live_feed_proj_sig = Some(proj_sig);
                self.engine.live_feed.project_indices(
                    &self.live_feed_filter,
                    &self.config,
                    &mut self.live_feed_indices,
                );
                let needle = self.search_coin.trim();
                if !needle.is_empty() {
                    let entries = &self.engine.live_feed;
                    self.live_feed_indices.retain(|&idx| {
                        entries
                            .get(idx)
                            .is_some_and(|e| crate::engine::contains_ci(e.coin.as_str(), needle))
                    });
                }
                if !matches!(
                    self.sort_col,
                    TableSortColumn::Default | TableSortColumn::Time
                ) || self.sort_dir == SortDirection::Asc
                {
                    let entries = &self.engine.live_feed;
                    let dir = self.sort_dir;
                    let col = self.sort_col;
                    self.live_feed_indices.sort_unstable_by(|&ia, &ib| {
                        let ea = entries.get(ia);
                        let eb = entries.get(ib);
                        match (ea, eb, col) {
                            (Some(a), Some(b), TableSortColumn::Coin) => match dir {
                                SortDirection::Asc => a.coin.cmp(&b.coin),
                                SortDirection::Desc => b.coin.cmp(&a.coin),
                            },
                            (Some(a), Some(b), TableSortColumn::Value) => match dir {
                                SortDirection::Asc => a.notional_usd.cmp(&b.notional_usd),
                                SortDirection::Desc => b.notional_usd.cmp(&a.notional_usd),
                            },
                            (Some(a), Some(b), _) => match dir {
                                SortDirection::Asc => a.timestamp.cmp(&b.timestamp),
                                SortDirection::Desc => b.timestamp.cmp(&a.timestamp),
                            },
                            _ => ia.cmp(&ib),
                        }
                        .then_with(|| ia.cmp(&ib))
                    });
                }
            }
            let max_s = (self.live_feed_indices.len() as f32 * TABLE_ROW_HEIGHT_PX
                - self
                    .live_feed_view
                    .table_mut()
                    .measured_viewport_height(ctx.ui.window))
            .max(0.0);
            self.table_scroll_y = clamp_f32(self.table_scroll_y, 0.0, max_s);

            self.live_feed_view.sync(
                &mut ctx.ui,
                LiveFeedSyncParams {
                    config: &self.config,
                    filter: &self.live_feed_filter,
                    search_coin: self.search_coin.as_str(),
                    entries: self.engine.live_feed.entries(),
                    indices: &self.live_feed_indices,
                    sort_col: self.sort_col,
                    sort_dir: self.sort_dir,
                    scroll_y: self.table_scroll_y,
                    mode: self.layout_mode,
                    lang: &ctx.host.language,
                    time_zone: self.last_time_zone,
                    now_ms,
                    precision: &self.engine.precision,
                    explorer: self.config.explorer,
                },
            );
        }

        if let Some(addr) = detail_addr
            && dirty.intersects(
                WalletDirtyFlags::DETAIL_KPI
                    | WalletDirtyFlags::DETAIL_ANALYTICS
                    | WalletDirtyFlags::DETAIL_TABLE
                    | WalletDirtyFlags::TOOLBAR,
            )
            && self.engine.wallets.contains_key(&addr)
        {
            let kind = detail_table_kind(self.detail_tab, self.pos_sub, self.ord_sub, self.led_sub);
            let query = TableQuery {
                kind,
                sort_col: self.sort_col,
                sort_dir: self.sort_dir,
                search_coin: self.search_coin.clone(),
                dex_filter: self.dex_filter.clone(),
                hide_spot_dust: self.config.hide_spot_dust,
                time_bucket_filter: self.time_bucket,
            };
            let oracle = &self.engine.price_book;
            let Some(wallet) = self.engine.wallets.get_mut(&addr) else {
                return;
            };
            let show_dex = matches!(self.detail_tab, PrimaryDetailTab::Positions)
                && matches!(self.pos_sub, PositionsSubTab::Perps);
            let available_dexes = if show_dex {
                wallet.available_dexes()
            } else {
                Vec::new()
            };
            let indices: &[usize] = if matches!(self.detail_tab, PrimaryDetailTab::Analytics) {
                &[]
            } else {
                let projected = self.table_cache.project_wallet(wallet, oracle, &query);
                let max_s = (projected.len() as f32 * TABLE_ROW_HEIGHT_PX
                    - self
                        .detail
                        .table_mut()
                        .measured_viewport_height(ctx.ui.window))
                .max(0.0);
                self.table_scroll_y = clamp_f32(self.table_scroll_y, 0.0, max_s);
                projected
            };

            self.detail.sync(
                &mut ctx.ui,
                DetailSyncParams {
                    config: &self.config,
                    wallet_addr: addr,
                    wallet,
                    oracle,
                    tab: self.detail_tab,
                    pos_sub: self.pos_sub,
                    ord_sub: self.ord_sub,
                    led_sub: self.led_sub,
                    eq_mode: self.eq_mode,
                    query: &query,
                    table_indices: indices,
                    sort_col: self.sort_col,
                    sort_dir: self.sort_dir,
                    table_scroll_y: self.table_scroll_y,
                    available_dexes: &available_dexes,
                    mode: self.layout_mode,
                    lang: &ctx.host.language,
                    time_zone: self.last_time_zone,
                    now_ms,
                    precision: &self.engine.precision,
                    explorer: self.config.explorer,
                },
                &self.actions,
                &ctx.host.dispatcher,
            );
        }
    }
}

impl Widget for HyperliquidWalletWidget {
    type Config = HyperliquidWalletConfig;
    type Warm = WalletWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.hyperliquid_wallet"),
        "widget.names.hyperliquid_wallet",
        WidgetCategory::Wallets,
        IconName::Wallet,
        HyperliquidWalletConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.hyperliquid_wallet")
    .with_min_size(360.0, 280.0)
    .with_sound_cues(HYPERLIQUID_WALLET_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        mount_trailing_header(&mut ctx.ui, init.header_slot);
        let clock: Arc<dyn WalletClock> = ctx
            .host
            .service::<dyn WalletClock>()
            .unwrap_or_else(|| Arc::new(SystemWalletClock));
        let audio = ctx.host.audio();

        let mut config = init.config;
        if config.sanitize() {
            ctx.mark_config_dirty();
        }

        let actions: Rc<RefCell<Vec<ViewAction>>> = Rc::new(RefCell::new(Vec::with_capacity(8)));
        let dispatcher = ctx.host.dispatcher.clone();
        let theme = ctx.ui.theme.clone();
        let p = theme.palette;

        let body_w = ctx
            .ui
            .window
            .node_geometry(init.body_slot)
            .map_or(1280.0, |g| g.world_rect.size.width.value().max(360.0));
        let layout_mode = LayoutMode::from_width(body_w);

        let shell_row = ctx.ui.mount_box(
            init.body_slot,
            row_w(0.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            ui::style::VisualStyle::default(),
        );

        let sidebar = SidebarPool::mount(
            &mut ctx.ui,
            shell_row,
            Rc::clone(&actions),
            dispatcher.clone(),
            &ctx.host.language,
        );
        let sidebar_divider = mount_divider_v(&mut ctx.ui, shell_row, p.divider);

        let stage_host = ctx.ui.mount_box(
            shell_row,
            ls().column()
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            ui::style::VisualStyle::default(),
        );

        let mut overview = OverviewView::mount(
            &mut ctx.ui,
            stage_host,
            &config,
            Rc::clone(&actions),
            dispatcher.clone(),
            &ctx.host.language,
        );
        let mut live_feed_view = LiveFeedView::mount(
            &mut ctx.ui,
            stage_host,
            &config,
            Rc::clone(&actions),
            dispatcher.clone(),
            &ctx.host.language,
        );
        let mut detail = DetailView::mount(
            &mut ctx.ui,
            stage_host,
            &config,
            Rc::clone(&actions),
            dispatcher,
            &ctx.host.language,
        );

        let mut engine = WalletEngine::new();
        let (
            stage,
            detail_tab,
            pos_sub,
            ord_sub,
            led_sub,
            eq_mode,
            search_coin,
            dex_filter,
            time_bucket,
            overview_scroll_y,
            analytics_scroll_y,
            table_scroll_y,
            live_feed_filter,
            sort_col,
            sort_dir,
            suppress_alerts,
        ) = if let Some(warm) = init.warm {
            engine.precision = warm.precision;
            engine.price_book = warm.price_book;
            engine.live_feed = warm.live_feed;
            for (addr, st) in warm.wallets {
                engine.wallets.insert(addr, st);
            }
            (
                warm.stage,
                warm.detail_tab,
                warm.pos_sub,
                warm.ord_sub,
                warm.led_sub,
                warm.eq_mode,
                warm.search_coin,
                warm.dex_filter,
                warm.time_bucket,
                warm.overview_scroll_y,
                warm.analytics_scroll_y,
                warm.table_scroll_y,
                warm.live_feed_filter,
                warm.sort_col,
                warm.sort_dir,
                true,
            )
        } else {
            (
                WorkspaceStage::Overview,
                PrimaryDetailTab::Analytics,
                PositionsSubTab::Perps,
                OrdersSubTab::Open,
                LedgerSubTab::Transfers,
                EquityChartMode::Equity,
                SmolStr::new_static(""),
                None,
                None,
                0.0,
                0.0,
                0.0,
                LiveFeedFilter::default(),
                TableSortColumn::Default,
                SortDirection::Desc,
                false,
            )
        };

        engine.sync_config(&config);
        overview.set_scroll_y(overview_scroll_y);
        detail
            .analytics_mut()
            .set_scroll(ctx.ui.window, analytics_scroll_y);

        overview.set_visible(
            ctx.ui.window,
            &theme,
            matches!(stage, WorkspaceStage::Overview),
        );
        live_feed_view.set_visible(ctx.ui.window, matches!(stage, WorkspaceStage::LiveFeed));
        detail.set_visible(
            ctx.ui.window,
            &theme,
            matches!(stage, WorkspaceStage::Detail(_)),
        );

        let last_catalog_gen = ctx.host.catalog.generation();
        let last_venue_gen = ctx.host.venue_tracker_generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let last_market_scheme = ctx.ui.theme.config.market_scheme;

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            sidebar_divider,
            sidebar,
            overview,
            live_feed_view,
            detail,
            actions,
            config,
            engine,
            stage,
            layout_mode,
            detail_tab,
            pos_sub,
            ord_sub,
            led_sub,
            eq_mode,
            search_coin,
            dex_filter,
            time_bucket,
            table_scroll_y,
            sort_col,
            sort_dir,
            live_feed_filter,
            live_feed_indices: Vec::new(),
            last_live_feed_proj_sig: None,
            config_tags_rev: 0,
            table_cache: TableViewProjection::default(),
            manage_dialog: None,
            alerts_popover: AlertSettingsPopover::new(),
            alerts_anchor: None,
            clock,
            audio,
            catalog: None,
            wallet_source: None,
            service: None,
            wallet_generations: ahash::AHashMap::new(),
            loaded_history: ahash::AHashMap::new(),
            suppress_alerts,
            last_catalog_gen,
            last_venue_gen,
            last_language,
            last_time_zone,
            last_market_scheme,
            last_body_w: body_w,
            last_narrow: None,
            status_dirty: true,
            modal_dirty: false,
        };

        widget.sync_streams_with_config(ctx, false);
        widget.flush(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let cat_gen = ctx.host.catalog.generation();
        let venue_gen = ctx.host.venue_tracker_generation();
        if cat_gen != self.last_catalog_gen || venue_gen != self.last_venue_gen {
            self.last_catalog_gen = cat_gen;
            self.last_venue_gen = venue_gen;
            self.status_dirty = true;
            self.sync_streams_with_config(ctx, false);
        } else if self.service.is_none() && self.is_venue_ready(ctx) {
            self.sync_streams_with_config(ctx, false);
        }

        if let Some(geom) = ctx.ui.window.node_geometry(self.body_slot) {
            let w = geom.world_rect.size.width.value();
            if w > 100.0 && (w - self.last_body_w).abs() > 1.0 {
                self.last_body_w = w;
                let next_mode = LayoutMode::from_width(w);
                if next_mode != self.layout_mode {
                    self.layout_mode = next_mode;
                    self.engine.dirty.insert(
                        WalletDirtyFlags::SIDEBAR
                            | WalletDirtyFlags::OVERVIEW
                            | WalletDirtyFlags::LIVE_FEED
                            | WalletDirtyFlags::DETAIL_KPI
                            | WalletDirtyFlags::DETAIL_ANALYTICS
                            | WalletDirtyFlags::DETAIL_TABLE,
                    );
                } else if matches!(self.stage, WorkspaceStage::Detail(_))
                    && matches!(self.detail_tab, PrimaryDetailTab::Analytics)
                {
                    self.engine.dirty.insert(WalletDirtyFlags::DETAIL_ANALYTICS);
                }
            }
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        let current_scheme = ctx.ui.theme.config.market_scheme;
        if current_lang != self.last_language
            || current_tz != self.last_time_zone
            || current_scheme != self.last_market_scheme
        {
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            self.last_market_scheme = current_scheme;
            self.engine.dirty.insert(WalletDirtyFlags::all());
            if let Some(dlg) = self.manage_dialog.as_mut() {
                dlg.mark_shell_dirty();
                self.modal_dirty = true;
            }
        }

        self.drain_service_events(ctx);
        if self.suppress_alerts
            && self.config.wallets.iter().all(|w| {
                self.engine
                    .wallets
                    .get(&w.address)
                    .is_some_and(|st| st.initial_loaded || st.error.is_some())
            })
        {
            self.suppress_alerts = false;
        }
        self.drain_and_apply_actions(ctx);
        self.flush(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.sync_streams_with_config(ctx, true);
        self.status_dirty = true;
        self.flush(ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        if action_id == ACTION_CONFIGURE_CREDENTIALS {
            ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(VenueId::Hyperliquid));
        } else if action_id == action_connect_venue(VenueId::Hyperliquid) {
            ctx.request_venue_action(VenueHostRequest::Connect(VenueId::Hyperliquid));
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        if self.config.wallets.is_empty() {
            VenueMask::EMPTY
        } else {
            VenueMask::EMPTY.with(VenueId::Hyperliquid)
        }
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.last_market_scheme = ctx.ui.theme.config.market_scheme;
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.engine.dirty.insert(WalletDirtyFlags::all());
        if let Some(dlg) = self.manage_dialog.as_mut() {
            dlg.mark_shell_dirty();
            self.modal_dirty = true;
        }
        self.status_dirty = true;
        self.flush(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        Some(WalletWarm {
            stage: self.stage,
            detail_tab: self.detail_tab,
            pos_sub: self.pos_sub,
            ord_sub: self.ord_sub,
            led_sub: self.led_sub,
            eq_mode: self.eq_mode,
            search_coin: self.search_coin.clone(),
            dex_filter: self.dex_filter.clone(),
            time_bucket: self.time_bucket,
            overview_scroll_y: self.overview.scroll_y(),
            analytics_scroll_y: self.detail.analytics().scroll_y(),
            table_scroll_y: self.table_scroll_y,
            live_feed_filter: self.live_feed_filter.clone(),
            sort_col: self.sort_col,
            sort_dir: self.sort_dir,
            precision: self.engine.precision.clone(),
            price_book: self.engine.price_book.clone(),
            wallets: self
                .engine
                .wallets
                .iter()
                .map(|(a, w)| (*a, w.clone()))
                .collect(),
            live_feed: self.engine.live_feed.clone(),
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(svc) = self.service.as_mut() {
            svc.stop_all();
        }
        self.alerts_popover.close(ctx.ui.window);
        if let Some(mut dlg) = self.manage_dialog.take() {
            dlg.close(&mut ctx.ui);
        }
        let theme = ctx.ui.theme.clone();
        self.overview.hide_hover(ctx.ui.window, &theme);
        self.detail
            .analytics_mut()
            .clear_all_hover(ctx.ui.window, &theme);
        self.live_feed_view
            .table_mut()
            .close_context_menu(ctx.ui.window);
        self.detail.table_mut().close_context_menu(ctx.ui.window);
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}

fn build_wallet_row_context(
    address: EvmAddress,
    kind: TableKind,
    wallet: &WalletAccountState,
    rec_idx: usize,
) -> TableRowContextData {
    match kind {
        TableKind::PerpPositions => TableRowContextData {
            coin: wallet
                .perp
                .positions
                .get(rec_idx)
                .map(|p| p.listing.symbol.clone()),
            address: Some(address),
            tx_hash: None,
        },
        TableKind::SpotBalances => TableRowContextData {
            coin: wallet.spot.balances.get(rec_idx).map(|b| b.asset.clone()),
            address: Some(address),
            tx_hash: None,
        },
        TableKind::VaultEquities => TableRowContextData {
            coin: None,
            address: wallet
                .vaults
                .get(rec_idx)
                .map(|v| v.vault_address)
                .or(Some(address)),
            tx_hash: None,
        },
        TableKind::OpenOrders => TableRowContextData {
            coin: wallet
                .merged_open_orders
                .get(rec_idx)
                .map(|o| o.listing.symbol.clone()),
            address: Some(address),
            tx_hash: None,
        },
        TableKind::HistoricalOrders => TableRowContextData {
            coin: wallet
                .historical_orders
                .get(rec_idx)
                .map(|o| o.listing.symbol.clone()),
            address: Some(address),
            tx_hash: None,
        },
        TableKind::TwapFills => TableRowContextData {
            coin: wallet
                .twap_fills
                .get(rec_idx)
                .map(|f| f.fill.listing.symbol.clone()),
            address: Some(address),
            tx_hash: wallet.twap_fills.get(rec_idx).map(|f| f.fill.hash.clone()),
        },
        TableKind::Fills => TableRowContextData {
            coin: wallet.fills.get(rec_idx).map(|f| f.listing.symbol.clone()),
            address: Some(address),
            tx_hash: wallet.fills.get(rec_idx).map(|f| f.hash.clone()),
        },
        TableKind::LedgerTransfers => TableRowContextData {
            coin: wallet.ledger.get(rec_idx).and_then(|e| e.asset.clone()),
            address: Some(address),
            tx_hash: wallet.ledger.get(rec_idx).map(|e| e.hash.clone()),
        },
        TableKind::FundingHistory => TableRowContextData {
            coin: wallet
                .fundings
                .get(rec_idx)
                .map(|f| f.listing.symbol.clone()),
            address: Some(address),
            tx_hash: wallet.fundings.get(rec_idx).map(|f| f.hash.clone()),
        },
        TableKind::LiveFeed => TableRowContextData {
            coin: None,
            address: Some(address),
            tx_hash: None,
        },
    }
}
