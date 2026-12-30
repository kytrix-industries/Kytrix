use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use data_core::{address::WalletAddress, error::LocalizedError as _};
use i18n::t;
use kytrix_model::{
    domains::{WalletChain, WalletSelection, compare_wallet_selections},
    error::MutationOutcome,
    ports::KytrixDataSource,
};
use smol_str::SmolStr;
use ui::{
    controls::{feedback::AlertTone, icon::IconName},
    math::LogicalPoint,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
};

use crate::{
    address::{WalletKey, parse_batch_addresses},
    alerts::WalletAlertEngine,
    config::{
        ChainFilter, CryptoWalletsConfig, DirectionFilter, EthExplorer, MinUsdFilter, SolExplorer,
    },
    dialog::{DialogAction, DialogSyncInput, ManageWalletsDialog},
    engine::{CryptoWalletsWarm, StreamScrollState, TransferMeta, WalletEngine},
    explorer::{row_primary_url, token_url, tx_url},
    flash::{FlashCandidate, FlashTone, WalletFlashTracker},
    format::{
        asset_kind_label_key, format_compact_usd, format_exact_usd, format_implied_unit_price,
        format_time_full, strip_paragraph_markup, tx_kind_label_key,
    },
    service::{
        BatchAddTally, CryptoWalletsService, RpcOutput, RpcSlot, SessionLimitsSnapshot,
        WalletServiceError, WalletStreamEvent,
    },
    sound::CRYPTO_WALLETS_SOUND_CUES,
    view::{
        CryptoWalletsView, HoverTarget, RowContextMenuParams, SyncPoolParams, ViewAction,
        WalletHoverCard, WalletHoverPayload, effective_row_height,
    },
};

const CLOCK_TICK_INTERVAL_MS: i64 = 1_000;
const ACTION_VIEW_PLANS: u16 = 1001;

#[derive(Clone, Debug, PartialEq, Eq)]
enum ChainStreamStatus {
    Idle,
    Connecting,
    Active,
    Failed(WalletServiceError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StatusKey {
    Ready(bool),
    Waiting(SmolStr),
    Failed(SmolStr),
}

pub struct CryptoWalletsWidget {
    config: CryptoWalletsConfig,
    engine: WalletEngine,
    scroll: StreamScrollState,
    flash: WalletFlashTracker,
    alerts: WalletAlertEngine,
    source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<CryptoWalletsService>,
    service_unavailable: bool,
    view: CryptoWalletsView,
    hover_card: WalletHoverCard,
    dialog: ManageWalletsDialog,
    session_limits: Option<SessionLimitsSnapshot>,
    account_generation: u64,
    signed_in: bool,
    active_account_id: Option<SmolStr>,
    eth_selections: Option<Vec<WalletSelection>>,
    sol_selections: Option<Vec<WalletSelection>>,
    eth_fetching: bool,
    sol_fetching: bool,
    eth_stream_status: ChainStreamStatus,
    sol_stream_status: ChainStreamStatus,
    eth_fetch_error: Option<WalletServiceError>,
    sol_fetch_error: Option<WalletServiceError>,
    quick_address_filter: Option<WalletKey>,
    search_query: SmolStr,
    hovered_target: Option<HoverTarget>,
    hover_cursor: Option<LogicalPoint>,
    hover_card_shown_for: Option<u64>,
    batch_tally: Option<BatchAddTally>,
    dialog_notice_override: Option<(AlertTone, SmolStr, Option<SmolStr>)>,
    pending_scroll_anchor: Option<usize>,
    pending_scroll_delta_rows: usize,
    scroll_y_override: Option<f32>,
    last_synced_scroll_y: f32,
    pending_flash: Vec<FlashCandidate>,
    stream_dirty: bool,
    stream_width_only: bool,
    summary_dirty: bool,
    toolbar_dirty: bool,
    status_dirty: bool,
    dialog_dirty: bool,
    dialog_draft_dirty: bool,
    snap_summary_once: bool,
    suppress_alerts_during_warm: bool,
    last_reduce_motion: bool,
    last_wall_tick_ms: i64,
    last_status_key: Option<StatusKey>,
}

impl Widget for CryptoWalletsWidget {
    type Config = CryptoWalletsConfig;
    type Warm = CryptoWalletsWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.crypto_wallets"),
        "widget.names.crypto_wallets",
        WidgetCategory::Wallets,
        IconName::Wallet,
        CryptoWalletsConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.crypto_wallets")
    .with_min_size(320.0, 220.0)
    .with_sound_cues(CRYPTO_WALLETS_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        config.sanitize();

        let view = CryptoWalletsView::mount(
            init.body_slot,
            init.header_slot,
            &mut ctx.ui,
            &ctx.host.language,
            &config,
        );
        let hover_card = WalletHoverCard::mount(&mut ctx.ui, &ctx.host.language);

        let mut widget = Self {
            config,
            engine: WalletEngine::new(),
            scroll: StreamScrollState::default(),
            flash: WalletFlashTracker::default(),
            alerts: WalletAlertEngine::new(),
            source: None,
            service: None,
            service_unavailable: false,
            view,
            hover_card,
            dialog: ManageWalletsDialog::new(),
            session_limits: None,
            account_generation: ctx.host.account.generation(),
            signed_in: false,
            active_account_id: None,
            eth_selections: None,
            sol_selections: None,
            eth_fetching: false,
            sol_fetching: false,
            eth_stream_status: ChainStreamStatus::Idle,
            sol_stream_status: ChainStreamStatus::Idle,
            eth_fetch_error: None,
            sol_fetch_error: None,
            quick_address_filter: None,
            search_query: SmolStr::new_static(""),
            hovered_target: None,
            hover_cursor: None,
            hover_card_shown_for: None,
            batch_tally: None,
            dialog_notice_override: None,
            pending_scroll_anchor: None,
            pending_scroll_delta_rows: 0,
            scroll_y_override: None,
            last_synced_scroll_y: 0.0,
            pending_flash: Vec::with_capacity(16),
            stream_dirty: true,
            stream_width_only: false,
            summary_dirty: true,
            toolbar_dirty: true,
            status_dirty: true,
            dialog_dirty: false,
            dialog_draft_dirty: false,
            snap_summary_once: true,
            suppress_alerts_during_warm: false,
            last_reduce_motion: ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion(),
            last_wall_tick_ms: wall_clock_ms(),
            last_status_key: None,
        };

        widget.start_for_account(ctx, init.warm);
        widget.reconcile_frame(ctx, false);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let mut ui_dirty = false;

        let current_gen = ctx.host.account.generation();
        if current_gen != self.account_generation {
            self.account_generation = current_gen;
            self.start_for_account(ctx, None);
            ui_dirty = true;
        }

        if self.view.sync_popup_dismissed(ctx.ui.window) {
            self.hovered_target = None;
            self.hide_hover_card(ctx);
        }

        if self.dialog.is_open() && self.dialog.is_externally_dismissed(&ctx.ui) {
            self.dialog.close(&mut ctx.ui);
            self.batch_tally = None;
            self.dialog_notice_override = None;
            self.dialog_dirty = false;
            self.dialog_draft_dirty = false;
        }

        if self.view.needs_deferred_token_refresh() {
            self.view.sync_open_filter_popover_tokens(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                &self.config,
                self.engine.tokens(),
            );
        }

        self.drain_session_limits();
        self.drain_rpc_results(ctx);
        self.drain_stream_events(ctx);
        self.drain_view_actions(ctx);
        self.drain_dialog_actions(ctx);

        let now_wall = wall_clock_ms();
        let elapsed_ms = now_wall.saturating_sub(self.last_wall_tick_ms);
        if elapsed_ms >= CLOCK_TICK_INTERVAL_MS {
            self.last_wall_tick_ms = now_wall;
            if let Some(toast) = self
                .alerts
                .flush_due_toast(now_wall, ctx.host.language.translate())
            {
                ctx.push_toast(toast);
            }
            if let Some(latest_tx) = self.engine.latest_clock_ms() {
                let next_engine_clock = if now_wall >= latest_tx
                    && now_wall.saturating_sub(latest_tx) <= 86_400_000 * 7
                {
                    now_wall
                } else {
                    latest_tx.saturating_add(elapsed_ms)
                };
                if self
                    .engine
                    .advance_clock(next_engine_clock, self.config.summary_window)
                {
                    self.summary_dirty = true;
                }
            }
        }

        self.view.sync_toolbar_overflow(ctx.ui.window);
        if self
            .view
            .sync_responsive_layout(ctx.ui.window, &ctx.ui.theme)
        {
            if self.scroll.offset > 0 {
                let eff_h = effective_row_height(ctx.ui.window, self.view.responsive_tier());
                self.scroll_y_override = Some(self.scroll.offset as f32 * eff_h);
            }
            self.stream_dirty = true;
            self.summary_dirty = true;
            self.snap_summary_once = true;
        }
        if self.view.geometry_changed(ctx.ui.window) {
            if !self.stream_dirty
                && self.pending_flash.is_empty()
                && self.scroll_y_override.is_none()
                && self.pending_scroll_anchor.is_none()
                && self.pending_scroll_delta_rows == 0
                && self
                    .view
                    .can_rebind_width_only(ctx.ui.window, self.engine.filtered_len())
            {
                self.stream_width_only = true;
            } else {
                self.stream_dirty = true;
            }
            self.summary_dirty = true;
            self.snap_summary_once = true;
        }

        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        if reduce_motion != self.last_reduce_motion {
            self.last_reduce_motion = reduce_motion;
            self.stream_dirty = true;
        }

        if ui_dirty
            || self.stream_dirty
            || self.stream_width_only
            || self.summary_dirty
            || self.toolbar_dirty
            || self.status_dirty
            || self.dialog_dirty
            || self.dialog_draft_dirty
            || !self.pending_flash.is_empty()
        {
            self.reconcile_frame(ctx, false);
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.start_for_account(ctx, None);
        self.reconcile_frame(ctx, false);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        if action_id == ACTION_VIEW_PLANS {
            let src = self
                .source
                .clone()
                .or_else(|| ctx.host.service::<dyn KytrixDataSource>());
            let url = src.as_deref().map_or(
                "https://kytrix.com/account",
                KytrixDataSource::account_portal_url,
            );
            ctx.host.open_url(url);
        }
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.view.apply_theme_and_locale(
            &mut ctx.ui,
            &ctx.host.language,
            &self.config,
            self.signed_in,
        );
        self.hover_card
            .apply_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.dialog.mark_shell_dirty();
        self.last_status_key = None;
        self.stream_dirty = true;
        self.summary_dirty = true;
        self.toolbar_dirty = true;
        self.status_dirty = true;
        if self.dialog.is_open() {
            self.dialog_dirty = true;
        }
        self.snap_summary_once = true;
        self.reconcile_frame(ctx, true);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.active_account_id.clone()?;
        if !self.signed_in {
            return None;
        }
        Some(CryptoWalletsWarm {
            account_id,
            eth_selections: self.eth_selections.clone(),
            sol_selections: self.sol_selections.clone(),
            eth_limit: self.session_limits.map(|l| l.eth_limit),
            sol_limit: self.session_limits.map(|l| l.sol_limit),
            transfers: self.engine.raw_transfers_snapshot(),
            scroll_offset: self.scroll.offset,
            has_warm: true,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(svc) = self.service.as_mut() {
            svc.shutdown();
        }
        self.dialog.close(&mut ctx.ui);
        self.hover_card.unmount(ctx.ui.window);
        self.view.unmount(ctx.ui.window);
    }
}

impl CryptoWalletsWidget {
    pub fn engine(&self) -> &WalletEngine {
        &self.engine
    }

    pub fn view(&self) -> &CryptoWalletsView {
        &self.view
    }

    pub fn dialog(&self) -> &ManageWalletsDialog {
        &self.dialog
    }

    pub fn hover_card(&self) -> &WalletHoverCard {
        &self.hover_card
    }

    pub const fn scroll_state(&self) -> StreamScrollState {
        self.scroll
    }

    pub fn config_ref(&self) -> &CryptoWalletsConfig {
        &self.config
    }

    pub fn batch_tally(&self) -> Option<&BatchAddTally> {
        self.batch_tally.as_ref()
    }

    pub fn eth_selections(&self) -> Option<&[WalletSelection]> {
        self.eth_selections.as_deref()
    }

    pub fn sol_selections(&self) -> Option<&[WalletSelection]> {
        self.sol_selections.as_deref()
    }

    pub const fn is_signed_in(&self) -> bool {
        self.signed_in
    }

    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            self.service = Some(CryptoWalletsService::new(
                Arc::clone(source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn start_for_account(&mut self, ctx: &mut WidgetContext<'_>, warm: Option<CryptoWalletsWarm>) {
        if let Some(svc) = self.service.as_mut() {
            svc.stop_all();
        }
        self.alerts.clear();
        self.flash.clear();
        self.engine.clear();
        self.scroll = StreamScrollState::default();
        self.hovered_target = None;
        self.hide_hover_card(ctx);
        self.pending_flash.clear();
        self.eth_selections = None;
        self.sol_selections = None;
        self.eth_fetching = false;
        self.sol_fetching = false;
        self.eth_stream_status = ChainStreamStatus::Idle;
        self.sol_stream_status = ChainStreamStatus::Idle;
        self.eth_fetch_error = None;
        self.sol_fetch_error = None;
        self.batch_tally = None;
        self.dialog_notice_override = None;
        self.pending_scroll_anchor = None;
        self.pending_scroll_delta_rows = 0;
        self.scroll_y_override = Some(0.0);
        self.last_synced_scroll_y = 0.0;
        self.suppress_alerts_during_warm = false;
        self.service_unavailable = false;

        let account = ctx.host.account.current();
        self.signed_in = account.as_ref().is_some_and(|id| !id.is_empty());
        self.active_account_id = account.filter(|id| !id.is_empty());

        if !self.signed_in {
            self.session_limits = None;
            self.toolbar_dirty = true;
            self.stream_dirty = true;
            self.summary_dirty = true;
            self.status_dirty = true;
            if self.dialog.is_open() {
                self.dialog_dirty = true;
            }
            return;
        }

        if let Some(warm_state) = warm
            && warm_state.has_warm
            && Some(&warm_state.account_id) == self.active_account_id.as_ref()
        {
            self.eth_selections = warm_state.eth_selections;
            self.sol_selections = warm_state.sol_selections;
            if self.session_limits.is_none()
                && let (Some(eth_l), Some(sol_l)) = (warm_state.eth_limit, warm_state.sol_limit)
            {
                self.session_limits = Some(SessionLimitsSnapshot {
                    revision: 0,
                    eth_limit: eth_l,
                    sol_limit: sol_l,
                });
            }
            self.sync_engine_monitored_and_config();
            self.suppress_alerts_during_warm = true;
            self.engine.hydrate_transfers(warm_state.transfers);
            self.suppress_alerts_during_warm = false;
            self.pending_scroll_anchor = Some(warm_state.scroll_offset);
        } else {
            self.sync_engine_monitored_and_config();
        }

        if !self.ensure_service(ctx) {
            self.service_unavailable = true;
            self.toolbar_dirty = true;
            self.stream_dirty = true;
            self.summary_dirty = true;
            self.status_dirty = true;
            if self.dialog.is_open() {
                self.dialog_dirty = true;
            }
            return;
        }

        if let Some(svc) = self.service.as_mut() {
            if let Some(limits) = svc.current_session_limits() {
                self.session_limits = Some(limits);
            }
            svc.start_session_watch();
        }

        self.reconcile_chain_subscriptions();
        self.toolbar_dirty = true;
        self.stream_dirty = true;
        self.summary_dirty = true;
        self.status_dirty = true;
        if self.dialog.is_open() {
            self.dialog_dirty = true;
        }
    }

    fn is_chain_entitled(&self, chain: WalletChain) -> bool {
        match self.session_limits {
            None => true,
            Some(limits) => limits.limit_for(chain) > 0,
        }
    }

    fn reconcile_chain_subscriptions(&mut self) {
        if !self.signed_in {
            return;
        }
        let eth_entitled = self.is_chain_entitled(WalletChain::Ethereum);
        let sol_entitled = self.is_chain_entitled(WalletChain::Solana);
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        for (chain, entitled) in [
            (WalletChain::Ethereum, eth_entitled),
            (WalletChain::Solana, sol_entitled),
        ] {
            if entitled {
                match chain {
                    WalletChain::Ethereum => {
                        if matches!(self.eth_stream_status, ChainStreamStatus::Idle) {
                            self.eth_fetching = true;
                            self.eth_fetch_error = None;
                            svc.fetch_selections(WalletChain::Ethereum);
                            svc.start_chain_stream(WalletChain::Ethereum);
                            self.eth_stream_status = ChainStreamStatus::Connecting;
                        }
                    }
                    WalletChain::Solana => {
                        if matches!(self.sol_stream_status, ChainStreamStatus::Idle) {
                            self.sol_fetching = true;
                            self.sol_fetch_error = None;
                            svc.fetch_selections(WalletChain::Solana);
                            svc.start_chain_stream(WalletChain::Solana);
                            self.sol_stream_status = ChainStreamStatus::Connecting;
                        }
                    }
                }
            } else {
                svc.stop_chain_stream(chain);
                match chain {
                    WalletChain::Ethereum => {
                        self.eth_fetching = false;
                        self.eth_fetch_error = None;
                        self.eth_stream_status = ChainStreamStatus::Idle;
                    }
                    WalletChain::Solana => {
                        self.sol_fetching = false;
                        self.sol_fetch_error = None;
                        self.sol_stream_status = ChainStreamStatus::Idle;
                    }
                }
            }
        }
    }

    fn drain_session_limits(&mut self) {
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        let updates = svc.drain_session_limits();
        let Some(latest) = updates.into_iter().last().flatten() else {
            return;
        };
        if self.session_limits == Some(latest) {
            return;
        }
        self.session_limits = Some(latest);
        self.reconcile_chain_subscriptions();
        self.status_dirty = true;
        self.toolbar_dirty = true;
        if self.dialog.is_open() {
            self.dialog_dirty = true;
        }
    }

    fn drain_rpc_results(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        let completions = svc.drain_rpc_results();
        if completions.is_empty() {
            return;
        }
        let mut selections_changed = false;
        for completion in completions {
            match completion.result {
                RpcOutput::Fetched(chain, result) => {
                    match chain {
                        WalletChain::Ethereum => self.eth_fetching = false,
                        WalletChain::Solana => self.sol_fetching = false,
                    }
                    match result {
                        Ok(list) => {
                            self.set_chain_selections(chain, Some(list));
                            self.set_chain_fetch_error(chain, None);
                            selections_changed = true;
                        }
                        Err(err) => {
                            let w_err = WalletServiceError::from_service(err);
                            self.set_chain_fetch_error(chain, Some(w_err));
                        }
                    }
                    self.status_dirty = true;
                    if self.dialog.is_open() {
                        self.dialog_dirty = true;
                    }
                }
                RpcOutput::Added(chain, outcome) => {
                    let pending_adds = if let Some(svc) = self.service.as_mut() {
                        svc.mark_mutate_finished(chain);
                        svc.pump_add_queues();
                        svc.has_pending_adds()
                    } else {
                        false
                    };
                    match outcome {
                        MutationOutcome::Confirmed(mut list) => {
                            list.sort_by(compare_wallet_selections);
                            self.set_chain_selections(chain, Some(list));
                            selections_changed = true;
                            if let Some(tally) = self.batch_tally.as_mut() {
                                tally.added += 1;
                            }
                        }
                        MutationOutcome::Rejected(err) => {
                            let msg = ctx.host.language.text(err.i18n_key());
                            if let Some(tally) = self.batch_tally.as_mut() {
                                tally.failed += 1;
                                tally.last_error = Some(msg);
                            } else {
                                self.dialog_notice_override = Some((AlertTone::Danger, msg, None));
                            }
                        }
                        MutationOutcome::Unknown(unknown) => {
                            let msg = ctx.host.language.text(unknown.i18n_key());
                            if let Some(tally) = self.batch_tally.as_mut() {
                                tally.failed += 1;
                                tally.last_error = Some(msg);
                            } else {
                                self.dialog_notice_override = Some((AlertTone::Danger, msg, None));
                            }
                        }
                    }
                    if let Some(tally) = self.batch_tally.as_mut() {
                        tally.active = pending_adds;
                    }
                    self.status_dirty = true;
                    if self.dialog.is_open() {
                        self.dialog_dirty = true;
                    }
                }
                RpcOutput::Deleted(chain, outcome) => {
                    if let Some(svc) = self.service.as_mut() {
                        svc.mark_mutate_finished(chain);
                        svc.pump_add_queues();
                    }
                    match outcome {
                        MutationOutcome::Confirmed(mut list) => {
                            list.sort_by(compare_wallet_selections);
                            self.set_chain_selections(chain, Some(list));
                            selections_changed = true;
                            self.dialog_notice_override = None;
                        }
                        MutationOutcome::Rejected(err) => {
                            let msg = ctx.host.language.text(err.i18n_key());
                            self.dialog_notice_override = Some((AlertTone::Danger, msg, None));
                        }
                        MutationOutcome::Unknown(unknown) => {
                            let msg = ctx.host.language.text(unknown.i18n_key());
                            self.dialog_notice_override = Some((AlertTone::Danger, msg, None));
                        }
                    }
                    self.status_dirty = true;
                    if self.dialog.is_open() {
                        self.dialog_dirty = true;
                    }
                }
            }
            let _ = RpcSlot::fetch_for(WalletChain::Ethereum);
        }

        if selections_changed {
            self.sync_engine_monitored_and_config();
            self.stream_dirty = true;
            self.summary_dirty = true;
            self.toolbar_dirty = true;
            if self.view.is_filter_popup_open() {
                let eth = self.eth_selections.as_deref().unwrap_or(&[]);
                let sol = self.sol_selections.as_deref().unwrap_or(&[]);
                self.view.sync_open_filter_popover(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    &self.config,
                    eth,
                    sol,
                    self.engine.tokens(),
                );
            }
        }
    }

    fn drain_stream_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        let events = svc.drain_stream_events();
        if events.is_empty() {
            return;
        }
        let now_ms = wall_clock_ms();
        let mut any_ingested = false;
        let mut any_matched = false;

        for event in events {
            match event {
                WalletStreamEvent::Connecting(chain) => {
                    self.set_chain_stream_status(chain, ChainStreamStatus::Connecting);
                    self.status_dirty = true;
                }
                WalletStreamEvent::Active(chain) => {
                    self.set_chain_stream_status(chain, ChainStreamStatus::Active);
                    self.suppress_alerts_during_warm = false;
                    self.status_dirty = true;
                }
                WalletStreamEvent::GapDetected(chain) => {
                    if let Some(svc) = self.service.as_mut() {
                        svc.fetch_selections(chain);
                    }
                }
                WalletStreamEvent::Failed(chain, err) => {
                    self.set_chain_stream_status(chain, ChainStreamStatus::Failed(err));
                    self.status_dirty = true;
                }
                WalletStreamEvent::Transfer(transfer) => {
                    let outcome = self.engine.push_transfer(transfer);
                    if outcome.inserted {
                        any_ingested = true;
                        if outcome.matched_filter {
                            any_matched = true;
                            let prev_offset = self.scroll.offset;
                            self.scroll.on_new_matched(outcome.inserted_filtered_pos);
                            let delta = self.scroll.offset.saturating_sub(prev_offset);
                            self.pending_scroll_delta_rows =
                                self.pending_scroll_delta_rows.saturating_add(delta);
                        }
                        if let Some(meta) = outcome.meta {
                            if outcome.matched_filter && outcome.inserted_filtered_pos == Some(0) {
                                self.pending_flash.push(FlashCandidate {
                                    id: meta.id,
                                    tone: FlashTone::from_direction(meta.direction()),
                                    tier: meta.tier(),
                                });
                            }
                            let sym = self
                                .engine
                                .tokens()
                                .get(meta.token_id)
                                .map_or("", |t| t.symbol.as_str());
                            let amt = self
                                .engine
                                .payload(&meta)
                                .map_or("--", |p| p.amount_display.as_str());
                            let eval = self.alerts.evaluate_transfer(
                                &self.config,
                                &meta,
                                sym,
                                amt,
                                self.suppress_alerts_during_warm,
                                now_ms,
                                ctx.host.language.translate(),
                            );
                            if let Some(cue) = eval.sound_cue
                                && let Some(audio) = ctx.host.audio()
                            {
                                audio.play_cue(cue);
                            }
                            if let Some(toast) = eval.toast {
                                ctx.push_toast(toast);
                            }
                        }
                    }
                }
            }
        }

        if any_ingested {
            self.stream_dirty = true;
            self.summary_dirty = true;
            self.status_dirty = true;
            if any_matched && self.view.is_filter_popup_open() {
                self.view.sync_open_filter_popover_tokens(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    &self.config,
                    self.engine.tokens(),
                );
            }
        }
    }

    fn drain_view_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let mut actions = Vec::new();
        self.view.drain_actions(&mut actions);
        if actions.is_empty() {
            return;
        }
        let mut filter_changed = false;
        let mut config_changed = false;

        for action in actions {
            match action {
                ViewAction::OpenManageDialog => {
                    if self.signed_in {
                        self.view.close_popup_immediately(ctx.ui.window);
                        self.hovered_target = None;
                        self.hide_hover_card(ctx);
                        self.dialog_notice_override = None;
                        self.dialog_dirty = true;
                        self.sync_dialog(ctx);
                    }
                }
                ViewAction::SelectDirection(dir) => {
                    if self.config.direction_filter != dir {
                        self.config.direction_filter = dir;
                        config_changed = true;
                        filter_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SelectChain(chain) => {
                    if self.config.chain_filter != chain {
                        self.config.chain_filter = chain;
                        config_changed = true;
                        filter_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SearchChanged(q) => {
                    if self.search_query != q {
                        let effective_changed =
                            !self.search_query.trim().eq_ignore_ascii_case(q.trim());
                        self.search_query = q;
                        if effective_changed {
                            filter_changed = true;
                        }
                    }
                }
                ViewAction::ToggleFilterPopover => {
                    if self.view.is_filter_popup_open() {
                        self.view.close_popup(ctx.ui.window);
                    } else {
                        self.hovered_target = None;
                        self.hide_hover_card(ctx);
                        let eth = self.eth_selections.as_deref().unwrap_or(&[]);
                        let sol = self.sol_selections.as_deref().unwrap_or(&[]);
                        self.view.open_filter_popover(
                            &mut ctx.ui,
                            &ctx.host.language,
                            &self.config,
                            eth,
                            sol,
                            self.engine.tokens(),
                        );
                    }
                }
                ViewAction::ToggleReminderPopover => {
                    if self.view.is_reminder_popup_open() {
                        self.view.close_popup(ctx.ui.window);
                    } else {
                        self.hovered_target = None;
                        self.hide_hover_card(ctx);
                        self.view.open_reminder_popover(
                            &mut ctx.ui,
                            &ctx.host.language,
                            &self.config,
                        );
                    }
                }
                ViewAction::SetSelectedWallets(wallets) => {
                    self.config.selected_wallets = wallets;
                    self.quick_address_filter = None;
                    config_changed = true;
                    filter_changed = true;
                    self.toolbar_dirty = true;
                }
                ViewAction::SelectToken(tok) => {
                    if self.config.selected_token != tok {
                        self.config.selected_token = tok;
                        config_changed = true;
                        filter_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SetAssetKindMask(mask) => {
                    if self.config.asset_kind_mask != mask {
                        self.config.asset_kind_mask = mask;
                        config_changed = true;
                        filter_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SetTxKindMask(mask) => {
                    if self.config.tx_kind_mask != mask {
                        self.config.tx_kind_mask = mask;
                        config_changed = true;
                        filter_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SelectMinUsd(min_usd) => {
                    if self.config.min_usd != min_usd {
                        self.config.min_usd = min_usd;
                        config_changed = true;
                        filter_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::ToggleHideDustSpam(hide) => {
                    if self.config.hide_dust_spam != hide {
                        self.config.hide_dust_spam = hide;
                        config_changed = true;
                        filter_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SelectEthExplorer(exp) => {
                    if self.config.eth_explorer != exp {
                        self.config.eth_explorer = exp;
                        config_changed = true;
                    }
                }
                ViewAction::SelectSolExplorer(exp) => {
                    if self.config.sol_explorer != exp {
                        self.config.sol_explorer = exp;
                        config_changed = true;
                    }
                }
                ViewAction::ToggleSoundEnabled(enabled) => {
                    if self.config.sound_enabled != enabled {
                        self.config.sound_enabled = enabled;
                        config_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SetMinAudioUsd(val) => {
                    if val.is_finite() && val >= 0.0 {
                        self.config.min_audio_usd = val;
                        config_changed = true;
                    }
                }
                ViewAction::ToggleToastEnabled(enabled) => {
                    if self.config.toast_enabled != enabled {
                        self.config.toast_enabled = enabled;
                        config_changed = true;
                        self.toolbar_dirty = true;
                    }
                }
                ViewAction::SetMinToastUsd(val) => {
                    if val.is_finite() && val >= 0.0 {
                        self.config.min_toast_usd = val;
                        config_changed = true;
                    }
                }
                ViewAction::ResetPopoverFilters => {
                    self.config.reset_popover_filters();
                    self.quick_address_filter = None;
                    config_changed = true;
                    filter_changed = true;
                    self.toolbar_dirty = true;
                }
                ViewAction::SelectSummaryWindow(win) => {
                    if self.config.summary_window != win {
                        self.config.summary_window = win;
                        config_changed = true;
                        self.summary_dirty = true;
                        self.snap_summary_once = true;
                    }
                }
                ViewAction::SetScrollPx(scroll_y) => {
                    let eff_h =
                        effective_row_height(ctx.ui.window, self.view.responsive_tier()).max(1.0);
                    let next_offset = if scroll_y.is_finite() && scroll_y > 0.0 {
                        (scroll_y / eff_h).round() as usize
                    } else {
                        0
                    };
                    let cap = self.compute_cap(ctx);
                    let prev = self.scroll.offset;
                    self.scroll
                        .set_offset(next_offset, self.engine.filtered_len(), cap);
                    if self.scroll.offset != prev
                        || (scroll_y - self.last_synced_scroll_y).abs() > 0.5
                    {
                        self.pending_scroll_anchor = None;
                        self.pending_scroll_delta_rows = 0;
                        self.stream_dirty = true;
                        self.hovered_target = None;
                        self.hide_hover_card(ctx);
                    }
                }
                ViewAction::JumpToLatest => {
                    self.scroll.jump_to_latest();
                    self.pending_scroll_anchor = None;
                    self.pending_scroll_delta_rows = 0;
                    self.scroll_y_override = Some(0.0);
                    self.stream_dirty = true;
                }
                ViewAction::HoverRow(hovered) => {
                    if self.view.is_filter_popup_open()
                        || self.view.is_reminder_popup_open()
                        || self.view.is_context_menu_open()
                        || self.dialog.is_open()
                    {
                        if self.hovered_target.is_some() || self.hover_cursor.is_some() {
                            self.hovered_target = None;
                            self.hide_hover_card(ctx);
                        }
                    } else {
                        let resolved = hovered.and_then(|(idx, id, cursor)| {
                            let meta = self.engine.filtered_meta(idx)?;
                            (meta.id == id).then_some((
                                HoverTarget {
                                    index: idx,
                                    transfer_id: id,
                                },
                                cursor,
                            ))
                        });
                        match resolved {
                            Some((target, cursor)) => {
                                let same_row = self.hovered_target == Some(target);
                                self.hovered_target = Some(target);
                                self.hover_cursor = Some(cursor);
                                if same_row && self.hover_card.is_visible() {
                                    self.hover_card
                                        .move_to(ctx.ui.window, cursor, &ctx.ui.theme);
                                } else {
                                    self.sync_hover_card(ctx, Some(target), Some(cursor));
                                }
                            }
                            None => {
                                if self.hovered_target.is_some() || self.hover_cursor.is_some() {
                                    self.hovered_target = None;
                                    self.hide_hover_card(ctx);
                                }
                            }
                        }
                    }
                }
                ViewAction::HoverMove(idx, id, cursor) => {
                    if self.view.is_filter_popup_open()
                        || self.view.is_reminder_popup_open()
                        || self.view.is_context_menu_open()
                        || self.dialog.is_open()
                    {
                        if self.hovered_target.is_some() || self.hover_cursor.is_some() {
                            self.hovered_target = None;
                            self.hide_hover_card(ctx);
                        }
                    } else if let Some(target) = self.hovered_target
                        && target.index == idx
                        && target.transfer_id == id
                        && self.hover_card.is_visible()
                    {
                        self.hover_cursor = Some(cursor);
                        self.hover_card
                            .move_to(ctx.ui.window, cursor, &ctx.ui.theme);
                    } else {
                        let target = self.engine.filtered_meta(idx).and_then(|meta| {
                            (meta.id == id).then_some(HoverTarget {
                                index: idx,
                                transfer_id: id,
                            })
                        });
                        if let Some(target) = target {
                            self.hovered_target = Some(target);
                            self.hover_cursor = Some(cursor);
                            self.sync_hover_card(ctx, Some(target), Some(cursor));
                        } else if self.hovered_target.is_some() || self.hover_cursor.is_some() {
                            self.hovered_target = None;
                            self.hide_hover_card(ctx);
                        }
                    }
                }
                ViewAction::ClickRow(idx, id) => {
                    if let Some(meta) = self.engine.filtered_meta(idx)
                        && meta.id == id
                    {
                        let monitored_addr = self.primary_monitored_address(meta);
                        let tx_hash = self.engine.payload(meta).map_or("", |p| p.tx_hash.as_str());
                        let url = row_primary_url(
                            self.config.eth_explorer,
                            self.config.sol_explorer,
                            meta.chain(),
                            monitored_addr,
                            tx_hash,
                        );
                        ctx.host.open_url(&url);
                    }
                }
                ViewAction::OpenRowContextMenu(idx, id, pos) => {
                    if let Some(meta) = self.engine.filtered_meta(idx).copied()
                        && meta.id == id
                    {
                        self.hovered_target = None;
                        self.hide_hover_card(ctx);
                        let params = self.build_context_menu_params(pos, &meta);
                        self.view.open_row_context_menu(
                            &mut ctx.ui,
                            &ctx.host.language,
                            &self.config,
                            params,
                        );
                    }
                }
                ViewAction::ContextCopy(val) => {
                    ctx.host.set_clipboard(&val);
                }
                ViewAction::ContextOpenTx(chain, tx_hash) => {
                    let url = tx_url(
                        self.config.eth_explorer,
                        self.config.sol_explorer,
                        chain,
                        tx_hash.as_str(),
                    );
                    ctx.host.open_url(&url);
                }
                ViewAction::ContextOpenToken(chain, token_addr) => {
                    let url = token_url(
                        self.config.eth_explorer,
                        self.config.sol_explorer,
                        chain,
                        token_addr.as_str(),
                    );
                    ctx.host.open_url(&url);
                }
                ViewAction::ContextFilterAddress(key) => {
                    self.quick_address_filter = Some(key);
                    filter_changed = true;
                    self.toolbar_dirty = true;
                }
                ViewAction::ContextFilterToken(sym) => {
                    self.config.selected_token = Some(sym);
                    config_changed = true;
                    filter_changed = true;
                    self.toolbar_dirty = true;
                }
                ViewAction::ContextClearFilters => {
                    self.config.reset_popover_filters();
                    self.config.direction_filter = DirectionFilter::All;
                    self.config.chain_filter = ChainFilter::All;
                    self.quick_address_filter = None;
                    self.search_query = SmolStr::new_static("");
                    self.view.clear_search_input(ctx.ui.window);
                    config_changed = true;
                    filter_changed = true;
                    self.toolbar_dirty = true;
                }
                ViewAction::ContextAddCounterparty(key) => {
                    if self.signed_in
                        && self.is_chain_entitled(key.chain)
                        && let Some(svc) = self.service.as_mut()
                    {
                        svc.enqueue_add(key);
                        self.status_dirty = true;
                    }
                }
                ViewAction::ContextSetAlias(key) => {
                    if self.signed_in {
                        let existing = self.config.aliases.get(&key).cloned();
                        self.dialog_notice_override = None;
                        self.dialog_dirty = true;
                        self.sync_dialog(ctx);
                        self.dialog.start_alias_edit(key, existing, ctx.ui.window);
                        self.sync_dialog(ctx);
                    }
                }
                ViewAction::EscapePressed => {
                    self.view.close_popup(ctx.ui.window);
                    self.hovered_target = None;
                    self.hide_hover_card(ctx);
                }
                ViewAction::PopupDismissed(pid) => {
                    self.view.handle_popup_dismissed(ctx.ui.window, pid);
                }
            }
        }

        if config_changed {
            self.config.sanitize();
            ctx.mark_config_dirty();
        }
        if filter_changed {
            self.apply_filter_and_reset_scroll();
            self.stream_dirty = true;
            self.summary_dirty = true;
            self.snap_summary_once = true;
            self.hovered_target = None;
            self.hide_hover_card(ctx);
        }
        if (config_changed || filter_changed) && self.view.is_filter_popup_open() {
            let eth = self.eth_selections.as_deref().unwrap_or(&[]);
            let sol = self.sol_selections.as_deref().unwrap_or(&[]);
            self.view.sync_open_filter_popover(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                &self.config,
                eth,
                sol,
                self.engine.tokens(),
            );
        }
        if config_changed && self.view.is_reminder_popup_open() {
            self.view
                .sync_open_reminder_popover(ctx.ui.window, &ctx.ui.theme, &self.config);
        }
    }

    fn drain_dialog_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let mut actions = Vec::new();
        self.dialog.drain_actions(&mut actions);
        if actions.is_empty() {
            return;
        }
        for action in actions {
            match action {
                DialogAction::Close => {
                    self.dialog.close(&mut ctx.ui);
                    self.batch_tally = None;
                    self.dialog_notice_override = None;
                    self.dialog_dirty = false;
                    self.dialog_draft_dirty = false;
                }
                DialogAction::Refresh => {
                    if self.signed_in {
                        let eth_entitled = self.is_chain_entitled(WalletChain::Ethereum);
                        let sol_entitled = self.is_chain_entitled(WalletChain::Solana);
                        if let Some(svc) = self.service.as_mut() {
                            if eth_entitled {
                                self.eth_fetching = true;
                                svc.fetch_selections(WalletChain::Ethereum);
                            }
                            if sol_entitled {
                                self.sol_fetching = true;
                                svc.fetch_selections(WalletChain::Solana);
                            }
                            self.dialog_dirty = true;
                        }
                    }
                }
                DialogAction::DraftChanged(raw) => {
                    if self.dialog.draft_input() != raw.as_str() {
                        self.dialog.set_draft_input(raw);
                        self.dialog_draft_dirty = true;
                    }
                }
                DialogAction::SubmitBatchAdd => {
                    self.handle_submit_batch_add(ctx);
                }
                DialogAction::StartEditAlias(key) => {
                    let existing = self.config.aliases.get(&key).cloned();
                    self.dialog.start_alias_edit(key, existing, ctx.ui.window);
                    self.dialog_dirty = true;
                }
                DialogAction::AliasDraftChanged(val) => {
                    self.dialog.set_draft_alias(val);
                }
                DialogAction::SaveAlias => {
                    if let Some((key, draft)) = self.dialog.editing_alias() {
                        let key = key.clone();
                        let trimmed = draft.trim();
                        if trimmed.is_empty() {
                            self.config.aliases.remove(&key);
                        } else {
                            self.config.aliases.insert(key, SmolStr::new(trimmed));
                        }
                        self.config.sanitize();
                        ctx.mark_config_dirty();
                        self.dialog.cancel_alias_edit();
                        self.sync_engine_monitored_and_config();
                        self.stream_dirty = true;
                        self.toolbar_dirty = true;
                        self.dialog_notice_override = Some((
                            AlertTone::Success,
                            ctx.host.language.text("widget.crypto_wallets.alias_saved"),
                            None,
                        ));
                        self.dialog_dirty = true;
                    }
                }
                DialogAction::CancelAlias => {
                    self.dialog.cancel_alias_edit();
                    self.dialog_dirty = true;
                }
                DialogAction::CopyAddress(addr) => {
                    ctx.host.set_clipboard(&addr);
                }
                DialogAction::OpenAddressExplorer(key) => {
                    let url = crate::explorer::address_url(
                        self.config.eth_explorer,
                        self.config.sol_explorer,
                        key.chain,
                        key.address.as_str(),
                    );
                    ctx.host.open_url(&url);
                }
                DialogAction::DeleteAddress(key) => {
                    if self.signed_in
                        && let Some(svc) = self.service.as_mut()
                        && !svc.is_mutating_chain(key.chain)
                    {
                        svc.delete_selection(key.chain, key.address);
                        self.dialog_dirty = true;
                    }
                }
                DialogAction::ScrollListDelta(delta_y) => {
                    self.dialog.scroll_by_delta(delta_y);
                    self.dialog_dirty = true;
                }
                DialogAction::SetListScrollOffset(offset) => {
                    self.dialog.set_scroll_offset(offset);
                    self.dialog_dirty = true;
                }
            }
        }
    }

    fn handle_submit_batch_add(&mut self, ctx: &mut WidgetContext<'_>) {
        if !self.signed_in {
            return;
        }
        let parsed = parse_batch_addresses(self.dialog.draft_input());
        if parsed.valid.is_empty() && parsed.invalid_lines.is_empty() {
            return;
        }
        self.dialog_notice_override = None;
        let mut tally = BatchAddTally {
            active: false,
            added: 0,
            skipped: parsed.duplicates_skipped,
            invalid: parsed.invalid_lines.len(),
            failed: 0,
            first_invalid_line: parsed.invalid_lines.first().map(|e| e.line),
            last_error: None,
        };

        let mut queued_any = false;
        let eth_ent = self.is_chain_entitled(WalletChain::Ethereum);
        let sol_ent = self.is_chain_entitled(WalletChain::Solana);
        let mut keys_to_add = Vec::new();
        for key in parsed.valid {
            if self.is_already_monitored(&key) {
                tally.skipped += 1;
                continue;
            }
            let entitled = match key.chain {
                WalletChain::Ethereum => eth_ent,
                WalletChain::Solana => sol_ent,
            };
            if !entitled {
                tally.failed += 1;
                tally.last_error = Some(
                    ctx.host
                        .language
                        .text("error.kytrix.server_entitlement_required"),
                );
                continue;
            }
            keys_to_add.push(key);
        }

        if let Some(svc) = self.service.as_mut() {
            for key in keys_to_add {
                svc.enqueue_add(key);
                queued_any = true;
            }
            tally.active = svc.has_pending_adds();
        } else if !keys_to_add.is_empty() {
            tally.failed += keys_to_add.len();
            tally.last_error = Some(
                ctx.host
                    .language
                    .text("widget.crypto_wallets.stream_unavailable"),
            );
        }
        self.batch_tally = Some(tally);
        if queued_any {
            self.dialog.clear_draft_input(ctx.ui.window);
        }
        self.dialog_dirty = true;
    }

    fn is_already_monitored(&self, key: &WalletKey) -> bool {
        let list = match key.chain {
            WalletChain::Ethereum => self.eth_selections.as_deref().unwrap_or(&[]),
            WalletChain::Solana => self.sol_selections.as_deref().unwrap_or(&[]),
        };
        let parsed = match key.chain {
            WalletChain::Ethereum => {
                WalletAddress::parse_evm_case_insensitive(key.address.as_str()).ok()
            }
            WalletChain::Solana => WalletAddress::parse_solana(key.address.as_str()).ok(),
        };
        if let Some(target) = parsed {
            return list.iter().any(|s| s.address == target);
        }
        list.iter().any(|s| {
            s.address
                .to_smol_str()
                .eq_ignore_ascii_case(key.address.as_str())
        })
    }

    fn set_chain_selections(&mut self, chain: WalletChain, list: Option<Vec<WalletSelection>>) {
        match chain {
            WalletChain::Ethereum => self.eth_selections = list,
            WalletChain::Solana => self.sol_selections = list,
        }
    }

    fn set_chain_fetch_error(&mut self, chain: WalletChain, err: Option<WalletServiceError>) {
        match chain {
            WalletChain::Ethereum => self.eth_fetch_error = err,
            WalletChain::Solana => self.sol_fetch_error = err,
        }
    }

    fn set_chain_stream_status(&mut self, chain: WalletChain, status: ChainStreamStatus) {
        match chain {
            WalletChain::Ethereum => self.eth_stream_status = status,
            WalletChain::Solana => self.sol_stream_status = status,
        }
    }

    fn sync_engine_monitored_and_config(&mut self) {
        let eth = self.eth_selections.as_deref().unwrap_or(&[]);
        let sol = self.sol_selections.as_deref().unwrap_or(&[]);
        self.engine.sync_monitored_and_config(
            eth,
            sol,
            &self.config,
            self.quick_address_filter.as_ref(),
            self.search_query.as_str(),
            None,
        );
    }

    fn apply_filter_and_reset_scroll(&mut self) {
        self.engine.apply_filter(
            &self.config,
            self.quick_address_filter.as_ref(),
            self.search_query.as_str(),
        );
        self.scroll.jump_to_latest();
        self.pending_scroll_anchor = None;
        self.pending_scroll_delta_rows = 0;
        self.scroll_y_override = Some(0.0);
    }

    fn compute_cap(&self, ctx: &WidgetContext<'_>) -> usize {
        let has_banner = self.partial_banner_message(ctx).is_some();
        self.view
            .compute_lane_capacity(ctx.ui.window, &ctx.ui.theme, has_banner)
    }

    fn partial_banner_message(&self, ctx: &WidgetContext<'_>) -> Option<SmolStr> {
        if !self.signed_in {
            return None;
        }
        let eth_failed = !self.is_chain_entitled(WalletChain::Ethereum)
            || matches!(self.eth_stream_status, ChainStreamStatus::Failed(_))
            || self.eth_fetch_error.is_some();
        let sol_failed = !self.is_chain_entitled(WalletChain::Solana)
            || matches!(self.sol_stream_status, ChainStreamStatus::Failed(_))
            || self.sol_fetch_error.is_some();

        if eth_failed && !sol_failed {
            let chain = ctx.host.language.text("widget.crypto_wallets.chain_eth");
            return Some(t!(
                ctx.host.language.translate(),
                "widget.crypto_wallets.partial_chain_unavailable",
                chain = chain
            ));
        }
        if sol_failed && !eth_failed {
            let chain = ctx.host.language.text("widget.crypto_wallets.chain_sol");
            return Some(t!(
                ctx.host.language.translate(),
                "widget.crypto_wallets.partial_chain_unavailable",
                chain = chain
            ));
        }
        None
    }

    fn empty_notice_message(&self, ctx: &WidgetContext<'_>) -> Option<SmolStr> {
        if !self.signed_in {
            return Some(strip_paragraph_markup(
                ctx.host
                    .language
                    .text("widget.crypto_wallets.logged_out")
                    .as_str(),
            ));
        }
        if self.engine.filtered_len() > 0 {
            return None;
        }
        if self.engine.is_empty() {
            if self.eth_fetching && self.sol_fetching {
                return Some(
                    ctx.host
                        .language
                        .text("widget.crypto_wallets.loading_addresses"),
                );
            }
            let no_wallets = self.eth_selections.as_ref().is_some_and(Vec::is_empty)
                && self.sol_selections.as_ref().is_some_and(Vec::is_empty);
            if no_wallets {
                return Some(strip_paragraph_markup(
                    ctx.host
                        .language
                        .text("widget.crypto_wallets.empty_addresses")
                        .as_str(),
                ));
            }
        }
        Some(strip_paragraph_markup(
            ctx.host
                .language
                .text("widget.crypto_wallets.no_matching_transfers")
                .as_str(),
        ))
    }

    fn compute_status(&self, ctx: &WidgetContext<'_>) -> (WidgetStatusState, StatusKey, bool) {
        let has_data = !self.engine.is_empty();
        if !self.signed_in {
            return (WidgetStatusState::Ready, StatusKey::Ready(true), true);
        }
        if self.service_unavailable && !has_data {
            let err = WalletServiceError::Unavailable;
            return (
                WidgetStatusState::Failed(err.to_failure_spec(&ctx.host.language)),
                StatusKey::Failed(SmolStr::new_static(err.code())),
                false,
            );
        }

        let eth_unentitled = self.session_limits.is_some_and(|l| l.eth_limit == 0);
        let sol_unentitled = self.session_limits.is_some_and(|l| l.sol_limit == 0);
        let eth_ent_err = matches!(
            (&self.eth_stream_status, &self.eth_fetch_error),
            (ChainStreamStatus::Failed(e), _) | (_, Some(e)) if e.is_entitlement_required()
        );
        let sol_ent_err = matches!(
            (&self.sol_stream_status, &self.sol_fetch_error),
            (ChainStreamStatus::Failed(e), _) | (_, Some(e)) if e.is_entitlement_required()
        );

        if (eth_unentitled || eth_ent_err) && (sol_unentitled || sol_ent_err) {
            let notice = NoticeSpec::new(LocalizedText::key(
                "error.kytrix.server_entitlement_required",
            ))
            .with_icon(Some(IconName::Lock))
            .with_primary_action(
                ACTION_VIEW_PLANS,
                LocalizedText::key("widget.crypto_wallets.view_plans"),
            );
            return (
                WidgetStatusState::Waiting(notice),
                StatusKey::Waiting(SmolStr::new_static("entitlement_required")),
                false,
            );
        }

        let eth_dead = matches!(self.eth_stream_status, ChainStreamStatus::Failed(_))
            || self.eth_fetch_error.is_some()
            || eth_unentitled;
        let sol_dead = matches!(self.sol_stream_status, ChainStreamStatus::Failed(_))
            || self.sol_fetch_error.is_some()
            || sol_unentitled;

        if eth_dead && sol_dead && !has_data {
            let err = match &self.eth_stream_status {
                ChainStreamStatus::Failed(e) => e.clone(),
                _ => match &self.sol_stream_status {
                    ChainStreamStatus::Failed(e) => e.clone(),
                    _ => self
                        .eth_fetch_error
                        .clone()
                        .or_else(|| self.sol_fetch_error.clone())
                        .unwrap_or(WalletServiceError::Unavailable),
                },
            };
            let code = SmolStr::new_static(err.code());
            return (
                WidgetStatusState::Failed(err.to_failure_spec(&ctx.host.language)),
                StatusKey::Failed(code),
                false,
            );
        }

        (WidgetStatusState::Ready, StatusKey::Ready(true), true)
    }

    fn sync_status(&mut self, ctx: &mut WidgetContext<'_>) {
        if !self.status_dirty {
            return;
        }
        self.status_dirty = false;
        let (state, key, has_content) = self.compute_status(ctx);
        if self.last_status_key.as_ref() != Some(&key) {
            self.last_status_key = Some(key);
            ctx.set_status(state, has_content);
        }
        let banner = self.partial_banner_message(ctx);
        self.view.sync_partial_banner(&mut ctx.ui, banner);
    }

    fn reconcile_frame(&mut self, ctx: &mut WidgetContext<'_>, force: bool) {
        self.sync_status(ctx);

        if force || self.toolbar_dirty {
            self.toolbar_dirty = false;
            self.view.sync_toolbar_controls(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                &self.config,
                self.signed_in,
                force,
            );
        }

        if !self.signed_in {
            self.view
                .clear_content(&mut ctx.ui, &ctx.host.language, &self.engine);
            let notice = self.empty_notice_message(ctx);
            self.view
                .sync_empty_notice(ctx.ui.window, &ctx.ui.theme, notice, true);
            self.hide_hover_card(ctx);
            if self.dialog.is_open() {
                self.sync_dialog(ctx);
            }
            return;
        }

        let cap = self.compute_cap(ctx);
        let eff_h = effective_row_height(ctx.ui.window, self.view.responsive_tier());
        if let Some(anchor) = self.pending_scroll_anchor.take() {
            self.scroll
                .set_offset(anchor, self.engine.filtered_len(), cap);
            self.scroll_y_override = Some(self.scroll.offset as f32 * eff_h);
            self.pending_scroll_delta_rows = 0;
        } else {
            self.scroll.clamp_to(self.engine.filtered_len(), cap);
            if self.pending_scroll_delta_rows > 0 {
                let delta_px = self.pending_scroll_delta_rows as f32 * eff_h;
                let base_y = self
                    .scroll_y_override
                    .unwrap_or_else(|| self.view.scroll_y());
                self.scroll_y_override = Some(base_y + delta_px);
                self.pending_scroll_delta_rows = 0;
            }
        }

        if force || self.stream_dirty || !self.pending_flash.is_empty() {
            self.stream_dirty = false;
            self.stream_width_only = false;
            let tz_offset = ctx.host.current_time_zone(ctx.reactive);
            let candidates = std::mem::take(&mut self.pending_flash);
            let params = SyncPoolParams {
                scroll_offset: self.scroll.offset,
                scroll_y_override: self.scroll_y_override.take(),
                missed_live_count: self.scroll.missed_live_count,
                tz_offset,
                allow_flash: !self.suppress_alerts_during_warm,
                force_styles: force,
            };
            self.view.sync_stream(
                &mut ctx.ui,
                &ctx.host.language,
                &self.engine,
                params,
                &mut self.flash,
                &candidates,
            );
            self.last_synced_scroll_y = self.view.scroll_y();
            let notice = self.empty_notice_message(ctx);
            self.view
                .sync_empty_notice(ctx.ui.window, &ctx.ui.theme, notice, force);

            if let Some(target) = self.hovered_target {
                let still_valid = self
                    .engine
                    .filtered_meta(target.index)
                    .is_some_and(|meta| meta.id == target.transfer_id);
                if !still_valid {
                    self.hovered_target = None;
                    self.hide_hover_card(ctx);
                }
            }
        } else if self.stream_width_only {
            self.stream_width_only = false;
            let tz_offset = ctx.host.current_time_zone(ctx.reactive);
            self.view.rebind_visible_width_only(
                &mut ctx.ui,
                &ctx.host.language,
                &self.engine,
                tz_offset,
            );
        }

        if force || self.summary_dirty {
            self.summary_dirty = false;
            let snap = force || self.snap_summary_once;
            self.snap_summary_once = false;
            let summary = self.engine.window_summary(self.config.summary_window);
            self.view.sync_summary_bar(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                summary,
                snap,
                force,
            );
        }

        if self.dialog_dirty && self.dialog.is_open() {
            self.dialog_dirty = false;
            self.dialog_draft_dirty = false;
            self.sync_dialog(ctx);
        } else if self.dialog_draft_dirty && self.dialog.is_open() {
            self.dialog_draft_dirty = false;
            let mutating = self.service.as_ref().is_some_and(|svc| {
                svc.is_mutating_chain(WalletChain::Ethereum)
                    || svc.is_mutating_chain(WalletChain::Solana)
            });
            self.dialog
                .sync_draft_only(&mut ctx.ui, self.signed_in, mutating, &ctx.host.language);
        }
    }

    fn sync_dialog(&mut self, ctx: &mut WidgetContext<'_>) {
        self.dialog_dirty = false;
        self.dialog_draft_dirty = false;
        let eth_sel = self.eth_selections.as_deref();
        let sol_sel = self.sol_selections.as_deref();
        let fetching = self.eth_fetching || self.sol_fetching;
        let mutating = self.service.as_ref().is_some_and(|svc| {
            svc.is_mutating_chain(WalletChain::Ethereum)
                || svc.is_mutating_chain(WalletChain::Solana)
        });
        let input = DialogSyncInput {
            signed_in: self.signed_in,
            eth_selections: eth_sel,
            sol_selections: sol_sel,
            eth_limit: self.session_limits.map(|l| l.eth_limit),
            sol_limit: self.session_limits.map(|l| l.sol_limit),
            fetching,
            mutating,
            aliases: &self.config.aliases,
            eth_explorer: self.config.eth_explorer,
            sol_explorer: self.config.sol_explorer,
            tally: self.batch_tally.as_ref(),
            notice_override: self.dialog_notice_override.clone(),
            lang: &ctx.host.language,
            dispatcher: &ctx.host.dispatcher,
        };
        self.dialog.sync_ui(&mut ctx.ui, &input);
    }

    fn sync_hover_card(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        target: Option<HoverTarget>,
        cursor: Option<LogicalPoint>,
    ) {
        let (Some(t), Some(cursor)) = (target, cursor) else {
            self.hide_hover_card(ctx);
            return;
        };
        let Some(meta) = self.engine.filtered_meta(t.index) else {
            self.hide_hover_card(ctx);
            return;
        };
        if meta.id != t.transfer_id {
            self.hide_hover_card(ctx);
            return;
        }
        if self.hover_card.is_visible() && self.hover_card_shown_for == Some(meta.id) {
            self.hover_card
                .move_to(ctx.ui.window, cursor, &ctx.ui.theme);
            return;
        }
        let tz_offset = ctx.host.current_time_zone(ctx.reactive);
        let payload = self.build_hover_payload(ctx, meta, tz_offset);
        self.hover_card
            .show(&mut ctx.ui, &ctx.host.language, cursor, payload);
        self.hover_card_shown_for = Some(meta.id);
    }

    fn hide_hover_card(&mut self, ctx: &mut WidgetContext<'_>) {
        self.hover_cursor = None;
        if self.hover_card.is_visible() || self.hover_card_shown_for.is_some() {
            self.hover_card.hide(ctx.ui.window, &ctx.ui.theme);
            self.hover_card_shown_for = None;
        }
    }

    fn build_hover_payload(
        &self,
        ctx: &WidgetContext<'_>,
        meta: &TransferMeta,
        tz_offset: time::UtcOffset,
    ) -> WalletHoverPayload {
        let tok = self.engine.tokens().get(meta.token_id);
        let payload = self.engine.payload(meta);
        let symbol = tok.map_or_else(|| SmolStr::new_static("--"), |t| t.symbol.clone());
        let token_decimals = payload.and_then(|p| p.token_decimals);
        let token_text = tok.map_or_else(
            || SmolStr::new_static("--"),
            |t| match (&t.address, token_decimals) {
                (Some(addr), Some(dec)) => {
                    smol_str::format_smolstr!("{} ({addr} · {dec} dec)", t.symbol)
                }
                (Some(addr), None) => smol_str::format_smolstr!("{} ({addr})", t.symbol),
                (None, Some(dec)) => smol_str::format_smolstr!("{} ({dec} dec)", t.symbol),
                (None, None) => t.symbol.clone(),
            },
        );
        let tx_hash = payload.map_or_else(
            || SmolStr::new_static("--"),
            |p| {
                if p.tx_hash.is_empty() {
                    SmolStr::new_static("--")
                } else {
                    p.tx_hash.clone()
                }
            },
        );
        let amount_text = payload.map_or_else(
            || SmolStr::new_static("--"),
            |p| smol_str::format_smolstr!("{} {}", p.amount, symbol),
        );
        let format_hover_addr = |id: u32| -> SmolStr {
            let Some(entry) = self.engine.addresses().get(id) else {
                return SmolStr::new_static("--");
            };
            match &entry.alias {
                Some(alias) if !alias.is_empty() => {
                    smol_str::format_smolstr!("{alias} ({})", entry.key.address)
                }
                _ => entry.key.address.clone(),
            }
        };
        let from_text = format_hover_addr(meta.from_addr);
        let to_text = format_hover_addr(meta.to_addr);
        let usd_text = if meta.has_usd() {
            format_exact_usd(meta.usd_value)
        } else {
            ctx.host.language.text("widget.crypto_wallets.unpriced")
        };
        let unit_price_text = if meta.has_usd() {
            format_implied_unit_price(meta.usd_value, meta.amount_f64)
                .unwrap_or_else(|| SmolStr::new_static("--"))
        } else {
            SmolStr::new_static("--")
        };
        let tx_kind_text = ctx.host.language.text(tx_kind_label_key(meta.tx_kind()));
        let asset_kind_text = ctx
            .host
            .language
            .text(asset_kind_label_key(meta.asset_kind()));
        let time_text = format_time_full(meta.timestamp_ms, tz_offset);

        WalletHoverPayload {
            symbol,
            chain: meta.chain(),
            direction: meta.direction(),
            tier: meta.tier(),
            tx_hash,
            from_text,
            to_text,
            token_text,
            amount_text,
            usd_text,
            unit_price_text,
            tx_kind_text,
            asset_kind_text,
            time_text,
        }
    }

    fn primary_monitored_address(&self, meta: &TransferMeta) -> Option<&str> {
        let from_entry = self.engine.addresses().get(meta.from_addr);
        let to_entry = self.engine.addresses().get(meta.to_addr);
        if let Some(f) = from_entry
            && f.monitored
        {
            return Some(f.key.address.as_str());
        }
        if let Some(t) = to_entry
            && t.monitored
        {
            return Some(t.key.address.as_str());
        }
        from_entry
            .map(|e| e.key.address.as_str())
            .or_else(|| to_entry.map(|e| e.key.address.as_str()))
    }

    fn build_context_menu_params(
        &self,
        position: LogicalPoint,
        meta: &TransferMeta,
    ) -> RowContextMenuParams {
        let from_entry = self.engine.addresses().get(meta.from_addr);
        let to_entry = self.engine.addresses().get(meta.to_addr);
        let tok = self.engine.tokens().get(meta.token_id);
        let tx_hash = self
            .engine
            .payload(meta)
            .map_or_else(|| SmolStr::new_static(""), |p| p.tx_hash.clone());

        let from_monitored = from_entry.is_some_and(|e| e.monitored);
        let to_monitored = to_entry.is_some_and(|e| e.monitored);
        let counterparty = if from_monitored && !to_monitored {
            to_entry.map(|e| e.key.clone())
        } else if to_monitored && !from_monitored {
            from_entry.map(|e| e.key.clone())
        } else {
            None
        };

        let monitored_key = if from_monitored {
            from_entry.map(|e| e.key.clone())
        } else if to_monitored {
            to_entry.map(|e| e.key.clone())
        } else {
            None
        };
        let filter_address = monitored_key
            .clone()
            .or_else(|| from_entry.map(|e| e.key.clone()))
            .or_else(|| to_entry.map(|e| e.key.clone()));

        RowContextMenuParams {
            position,
            chain: meta.chain(),
            from_address: from_entry.map(|e| e.key.address.clone()),
            to_address: to_entry.map(|e| e.key.address.clone()),
            tx_hash,
            token_symbol: tok.map_or_else(|| SmolStr::new_static(""), |t| t.symbol.clone()),
            token_address: tok.and_then(|t| t.address.map(|a| a.to_smol_str())),
            counterparty,
            filter_address,
            alias_target: monitored_key,
            has_active_filters: self.config.active_filter_count() > 0
                || self.quick_address_filter.is_some()
                || !self.search_query.is_empty(),
        }
    }
}

pub fn wallet_hover_card_row_nodes(card: &WalletHoverCard) -> &[ui::tree::NodeId; 9] {
    card.value_nodes()
}

pub fn format_hover_usd_summary(usd_value: f64) -> SmolStr {
    if usd_value.is_finite() && usd_value >= 0.0 {
        format_compact_usd(usd_value)
    } else {
        SmolStr::new_static("--")
    }
}

pub const fn min_usd_options() -> &'static [MinUsdFilter] {
    &MinUsdFilter::ALL
}

pub const fn eth_explorer_options() -> &'static [EthExplorer] {
    &EthExplorer::ALL
}

pub const fn sol_explorer_options() -> &'static [SolExplorer] {
    &SolExplorer::ALL
}

fn wall_clock_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
