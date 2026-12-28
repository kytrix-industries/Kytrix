use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use ahash::AHashSet;
use data_core::{
    error::LocalizedError,
    time::UnixMillis,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use i18n::{locale::Locale, t, translate::Translate};
use kytrix_model::{
    domains::{XPost, XUserProfile},
    error::{KytrixError, MutationOutcome},
    ports::{KytrixDataSource, MediaStore},
};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    controls::feedback::{ToastItem, ToastTone},
    kit::{context::UiContext, icon::IconName},
    math::clamp_f32,
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{
        InstrumentCapabilitySpec, InstrumentKindFilter, InstrumentRole, WidgetCategory,
        WidgetDescriptor,
    },
    identity::WidgetId,
    persistence::WidgetConfig,
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
};

use crate::{
    accounts_modal::{AccountsModalSyncCtx, XFeedAccountsModalDom, validate_resolve_input},
    alerts::{XFeedAlertBatch, XFeedAlertEngine},
    clock::{
        SystemXFeedClock, XFeedClock, format_full_timestamp, format_hms_local,
        format_iso_date_local,
    },
    config::{MAX_WARM_POSTS, XFeedConfig, XFeedWarm},
    engine::{DisplayRow, IndexedPost, XFeedEngine, quantize_width_px},
    entities::PostEntity,
    flash::XFeedFlashTracker,
    inspector::{XFeedInspectorBodyDom, XFeedModalInspectorDom},
    lightbox::XFeedLightboxDom,
    market::MarketFeedController,
    media::{MediaController, MediaTier, is_blocked_media_url},
    service::{XFeedError, XFeedService, XFeedStreamMessage, XSelectionMutationKind},
    sound::{
        CUE_X_FEED_KEYWORD, CUE_X_FEED_POST, CUE_X_FEED_STARRED, X_FEED_SOUND_CUES,
        XFeedSoundThrottle,
    },
    sparkline::SparklineCache,
    text::{INSPECTOR_DOCK_BREAKPOINT_PX, normalize_search_lower, post_display_parts, post_x_url},
    toolbar::{ToolbarSyncCtx, XFeedToolbarDom, active_filter_count, is_toolbar_narrow},
    translation::{TranslationEntryRef, XFeedTranslationController},
    ui_types::{
        AccountsModalAction, AccountsModalRow, AccountsModalState, AccountsResolveState,
        EmptyViewKind, InspectorAction, InspectorPresentation, InspectorRenderData, LightboxAction,
        LightboxState, ToolbarRenderState, XFeedUiAction, post_lightbox_media,
    },
    view::{
        ContextMenuArgs, FeedSyncArgs, MonitoredContextAccount, ShapeReconcileArgs, XFeedViewDom,
        bump_counter,
    },
};

fn format_kytrix_error_text(err: &KytrixError, tr: &Translate) -> SmolStr {
    let key = match err {
        KytrixError::NotFound => "widget.x_feed.handle_not_found",
        KytrixError::InvalidXHandleOrUrl => "widget.x_feed.invalid_handle_or_url",
        KytrixError::ProtectedAccount => "widget.x_feed.protected_account",
        KytrixError::QuotaExceeded => "widget.x_feed.quota_exceeded",
        KytrixError::RateLimited => "widget.x_feed.rate_limited",
        other => other.i18n_key(),
    };
    tr.text(key)
}

fn format_post_copy_text(post: &IndexedPost) -> String {
    let mut out = String::new();
    let body = post.body_text.trim();
    if !body.is_empty() {
        out.push_str(body);
    }
    if let Some(quote) = post.quote_text.as_deref().map(str::trim)
        && !quote.is_empty()
    {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(quote);
    }
    out
}

pub struct XFeedWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    config: XFeedConfig,
    engine: XFeedEngine,
    service: XFeedService,
    market: MarketFeedController,
    media: MediaController,
    sparklines: SparklineCache,
    alerts: XFeedAlertEngine,
    sound_throttle: XFeedSoundThrottle,
    flash_tracker: XFeedFlashTracker,
    translations: XFeedTranslationController,
    clock: Arc<dyn XFeedClock>,
    zone: UtcOffset,
    locale: Locale,
    market_scheme: MarketColorScheme,
    search_query: SmolStr,
    search_needle_lower: SmolStr,
    author_focus: Option<u64>,
    selected_post_id: Option<u64>,
    presentation: InspectorPresentation,
    scroll_y: f32,
    active_account_id: Option<SmolStr>,
    last_account_gen: u64,
    entitled: Option<bool>,
    selections_loaded: bool,
    selections_in_flight: bool,
    backfill_loaded: bool,
    last_error: Option<XFeedError>,
    translation_status: LocalTranslationStatus,
    manual_translation_ids: AHashSet<u64>,
    deferred_manual_ids: AHashSet<u64>,
    active_auto_batch_ids: Vec<u64>,
    last_auto_tr_range: Option<Range<usize>>,
    auto_tr_dirty: bool,
    scratch_visible_set: AHashSet<u64>,
    pending_live_unseen: Option<(Vec<u64>, Option<u64>)>,
    had_active_flash: bool,
    pending_warm_dock_open: bool,
    lightbox_state: Option<LightboxState>,
    accounts_state: AccountsModalState,
    last_panel_width: f32,
    last_feed_width: f32,
    last_viewport_height: f32,
    last_scale_milli: u32,
    last_toolbar_narrow: bool,
    theme_rev: u64,
    projection_dirty: bool,
    toolbar_dirty: bool,
    feed_dirty: bool,
    inspector_dirty: bool,
    force_inspector_rebuild: bool,
    popover_dirty: bool,
    lightbox_dirty: bool,
    accounts_modal_dirty: bool,
    status_dirty: bool,
    market_subs_dirty: bool,
    pending_actions: Rc<RefCell<Vec<XFeedUiAction>>>,
    emit_action: Rc<dyn Fn(XFeedUiAction)>,
    view: Option<XFeedViewDom>,
    toolbar: Option<XFeedToolbarDom>,
    docked_inspector: Option<XFeedInspectorBodyDom>,
    modal_inspector: Option<XFeedModalInspectorDom>,
    lightbox_dom: Option<XFeedLightboxDom>,
    accounts_modal_dom: Option<XFeedAccountsModalDom>,
}

impl XFeedWidget {
    pub const fn view(&self) -> Option<&XFeedViewDom> {
        self.view.as_ref()
    }

    pub const fn toolbar(&self) -> Option<&XFeedToolbarDom> {
        self.toolbar.as_ref()
    }

    pub const fn engine(&self) -> &XFeedEngine {
        &self.engine
    }

    pub const fn market(&self) -> &MarketFeedController {
        &self.market
    }

    pub const fn media(&self) -> &MediaController {
        &self.media
    }

    pub const fn sparklines(&self) -> &SparklineCache {
        &self.sparklines
    }

    pub const fn translations(&self) -> &XFeedTranslationController {
        &self.translations
    }

    pub const fn flash_tracker(&self) -> &XFeedFlashTracker {
        &self.flash_tracker
    }

    pub const fn config_ref(&self) -> &XFeedConfig {
        &self.config
    }

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub const fn selected_post_id(&self) -> Option<u64> {
        self.selected_post_id
    }

    pub const fn author_focus(&self) -> Option<u64> {
        self.author_focus
    }

    pub const fn presentation(&self) -> InspectorPresentation {
        self.presentation
    }

    pub fn docked_inspector(&self) -> Option<&XFeedInspectorBodyDom> {
        self.docked_inspector.as_ref()
    }

    pub fn inspector_modal_panel(&self) -> Option<NodeId> {
        self.modal_inspector
            .as_ref()
            .map(XFeedModalInspectorDom::panel)
    }

    pub fn lightbox_panel(&self) -> Option<NodeId> {
        self.lightbox_dom.as_ref().map(XFeedLightboxDom::panel)
    }

    pub fn lightbox_dom(&self) -> Option<&XFeedLightboxDom> {
        self.lightbox_dom.as_ref()
    }

    pub fn accounts_modal_panel(&self) -> Option<NodeId> {
        self.accounts_modal_dom
            .as_ref()
            .map(XFeedAccountsModalDom::panel)
    }

    pub fn accounts_modal_dom(&self) -> Option<&XFeedAccountsModalDom> {
        self.accounts_modal_dom.as_ref()
    }

    fn resolve_clock(&mut self, ctx: &WidgetContext<'_>) {
        if let Some(clock) = ctx.host.service::<dyn XFeedClock>() {
            self.clock = clock;
        }
    }

    fn request_selections(&mut self, source: Arc<dyn KytrixDataSource>) {
        self.selections_in_flight = true;
        self.service.fetch_selections(source);
    }

    fn start_backend_streams(&mut self, ctx: &WidgetContext<'_>) {
        if self.active_account_id.is_none() {
            return;
        }
        if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
            self.service.start_entitlements(Arc::clone(&source));
            if self.entitled != Some(false) {
                if !self.selections_loaded && !self.selections_in_flight {
                    self.request_selections(Arc::clone(&source));
                }
                if !self.service.is_x_stream_running() {
                    self.service.start_x_stream(source);
                }
            }
        }
        if let Some(tr_svc) = ctx.host.service::<dyn LocalTranslationService>() {
            self.translation_status = tr_svc.status();
            self.service.start_translation_status(tr_svc);
        }
    }

    fn close_all_overlays(&mut self, window: &mut ui::app::Window) {
        if let Some(tb) = &mut self.toolbar {
            tb.close_popover_immediately(window);
        }
        if let Some(view) = &mut self.view {
            view.close_context_menu(window);
        }
        if let Some(modal) = self.modal_inspector.take() {
            modal.close(window);
        }
        if let Some(lb) = self.lightbox_dom.take() {
            lb.close(window);
        }
        self.lightbox_state = None;
        if let Some(acc) = self.accounts_modal_dom.take() {
            acc.close(window);
        }
        self.accounts_state.open = false;
    }

    fn purge_for_account_change(&mut self, ctx: &mut WidgetContext<'_>) {
        self.service.stop_all();
        self.market.clear();
        self.media.clear();
        self.sparklines.clear();
        self.engine.clear();
        self.flash_tracker.clear();
        self.had_active_flash = false;
        self.alerts.reset();
        self.sound_throttle.reset();
        self.translations.clear();
        self.manual_translation_ids.clear();
        self.deferred_manual_ids.clear();
        self.active_auto_batch_ids.clear();
        self.last_auto_tr_range = None;
        self.auto_tr_dirty = true;
        self.pending_live_unseen = None;
        self.pending_warm_dock_open = false;
        self.selected_post_id = None;
        self.author_focus = None;
        self.presentation = InspectorPresentation::Closed;
        self.search_query = SmolStr::default();
        self.search_needle_lower = SmolStr::default();
        self.scroll_y = 0.0;
        self.entitled = None;
        self.selections_loaded = false;
        self.selections_in_flight = false;
        self.backfill_loaded = false;
        self.last_error = None;
        self.accounts_state = AccountsModalState::default();

        self.close_all_overlays(ctx.ui.window);
        if self.docked_inspector.take().is_some()
            && let Some(view) = &self.view
        {
            ctx.ui.window.clear_children(view.dock_slot_node());
        }
        if let Some(view) = &mut self.view {
            view.sync_dock_layout(ctx.ui.window, InspectorPresentation::Closed, 0.0);
            view.invalidate_slot_bindings();
        }

        self.projection_dirty = true;
        self.toolbar_dirty = true;
        self.feed_dirty = true;
        self.inspector_dirty = true;
        self.popover_dirty = true;
        self.lightbox_dirty = false;
        self.accounts_modal_dirty = false;
        self.status_dirty = true;
        self.market_subs_dirty = true;

        self.start_backend_streams(ctx);
    }

    fn effective_panel_w(&self, window: &ui::app::Window) -> f32 {
        let measured = self.view.as_ref().map_or(0.0, |v| v.panel_width(window));
        if measured.is_finite() && measured > 1.0 {
            measured
        } else {
            self.last_panel_width
        }
    }

    fn effective_feed_w(&self, window: &ui::app::Window, presentation_changed: bool) -> f32 {
        let panel_w = self.effective_panel_w(window);
        let expected = self.view.as_ref().map_or(panel_w, |v| {
            v.compute_expected_feed_w(panel_w, self.presentation)
        });
        let actual = self
            .view
            .as_ref()
            .map_or(0.0, |v| v.rows_viewport_size(window).0);
        if !presentation_changed && actual.is_finite() && actual > 1.0 {
            actual
        } else if expected.is_finite() && expected > 1.0 {
            expected
        } else {
            self.last_feed_width.max(240.0)
        }
    }

    fn effective_vp_h(&self, window: &ui::app::Window) -> f32 {
        let actual = self
            .view
            .as_ref()
            .map_or(0.0, |v| v.rows_viewport_size(window).1);
        if actual.is_finite() && actual > 1.0 {
            actual
        } else {
            self.last_viewport_height.max(0.0)
        }
    }

    fn build_toolbar_state(&self, panel_w: f32) -> ToolbarRenderState {
        let summary = self.engine.selections_summary();
        let author_focus_handle = self.author_focus.map(|uid| {
            self.engine
                .author_handle(uid)
                .map(|h| SmolStr::new(h.trim_start_matches('@')))
                .unwrap_or_else(|| format_smolstr!("{uid}"))
        });
        ToolbarRenderState {
            search_query: self.search_query.clone(),
            active_popover: self
                .toolbar
                .as_ref()
                .and_then(XFeedToolbarDom::active_popover_kind),
            monitored_count: summary.total,
            paused_count: summary.paused_by_quota,
            active_filter_count: active_filter_count(
                &self.config.filter,
                self.author_focus.is_some(),
            ),
            author_focus_handle,
            show_sparklines: self.config.market.show_sparklines,
            sound_enabled: self.config.alerts.sound_enabled,
            normal_sound: self.config.alerts.normal_sound,
            starred_sound: self.config.alerts.starred_sound,
            keyword_sound: self.config.alerts.keyword_sound,
            toast_enabled: self.config.alerts.toast_enabled,
            auto_translate: self.config.auto_translate,
            translation_status: self.translation_status,
            asset_class_preference: self.config.market.asset_class_preference,
            is_narrow: is_toolbar_narrow(panel_w),
        }
    }

    fn rebuild_accounts_rows(&mut self) {
        self.accounts_state.summary = self.engine.selections_summary();
        self.accounts_state.rows = self
            .engine
            .selections
            .iter()
            .map(|sel| {
                let uid = sel.x_user_id;
                let profile = self
                    .engine
                    .profile(uid)
                    .cloned()
                    .or_else(|| sel.profile.clone());
                AccountsModalRow {
                    selection: sel.clone(),
                    profile,
                    is_starred: self.config.is_starred_user(uid),
                    is_muted: self.config.is_muted_user(uid),
                    is_removing: self.accounts_state.is_removing_user_id == Some(uid),
                }
            })
            .collect();
    }

    fn set_scroll_y(&mut self, raw_y: f32, window: &ui::app::Window) {
        let vp_h = self.effective_vp_h(window);
        let max_scroll = (self.engine.total_height - vp_h).max(0.0);
        let safe_y = if raw_y.is_finite() { raw_y } else { 0.0 };
        let clamped = clamp_f32(safe_y, 0.0, max_scroll);
        if (clamped - self.scroll_y).abs() > 0.01 {
            self.scroll_y = clamped;
            if self.scroll_y <= 1.0 {
                self.engine.clear_unseen_above();
            }
            self.feed_dirty = true;
            self.market_subs_dirty = true;
        }
    }

    fn ensure_row_visible(&mut self, target_post_id: u64, window: &ui::app::Window) {
        let Some(idx) = self.engine.rows.iter().position(
            |r| matches!(r, DisplayRow::Post { post_id, .. } if *post_id == target_post_id),
        ) else {
            return;
        };
        let top = self.engine.row_offsets[idx];
        let bottom = top + self.engine.row_heights[idx];
        let vp_h = self.effective_vp_h(window);
        if !(vp_h.is_finite() && vp_h > 1.0) {
            return;
        }
        if top < self.scroll_y {
            self.set_scroll_y(top, window);
        } else if bottom > self.scroll_y + vp_h {
            self.set_scroll_y(bottom - vp_h, window);
        }
    }

    fn step_selection(&mut self, delta: isize, window: &ui::app::Window) {
        if self.engine.rows.is_empty() {
            return;
        }
        let next_id = match self.selected_post_id {
            Some(cur) => {
                let cur_idx =
                    self.engine.rows.iter().position(
                        |r| matches!(r, DisplayRow::Post { post_id, .. } if *post_id == cur),
                    );
                match cur_idx {
                    Some(mut idx) => {
                        let mut rem = delta.unsigned_abs();
                        let mut found = cur;
                        if delta >= 0 {
                            while rem > 0 && idx + 1 < self.engine.rows.len() {
                                idx += 1;
                                if let DisplayRow::Post { post_id, .. } = self.engine.rows[idx] {
                                    found = post_id;
                                    rem -= 1;
                                }
                            }
                        } else {
                            while rem > 0 && idx > 0 {
                                idx -= 1;
                                if let DisplayRow::Post { post_id, .. } = self.engine.rows[idx] {
                                    found = post_id;
                                    rem -= 1;
                                }
                            }
                        }
                        Some(found)
                    }
                    None => self.engine.rows.iter().find_map(|r| match *r {
                        DisplayRow::Post { post_id, .. } => Some(post_id),
                        DisplayRow::DayHeader { .. } => None,
                    }),
                }
            }
            None => self.engine.rows.iter().find_map(|r| match *r {
                DisplayRow::Post { post_id, .. } => Some(post_id),
                DisplayRow::DayHeader { .. } => None,
            }),
        };
        let Some(next_id) = next_id else {
            return;
        };
        self.selected_post_id = Some(next_id);
        self.ensure_row_visible(next_id, window);
        self.feed_dirty = true;
        if self.presentation != InspectorPresentation::Closed {
            self.inspector_dirty = true;
        }
    }

    fn open_detail_for(&mut self, post_id: u64, window: &ui::app::Window) {
        let panel_w = self.effective_panel_w(window);
        let target_pres = if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX {
            InspectorPresentation::Docked
        } else {
            InspectorPresentation::Modal
        };
        let pres_changed = self.presentation != target_pres;
        self.selected_post_id = Some(post_id);
        self.presentation = target_pres;
        self.inspector_dirty = true;
        self.feed_dirty = true;
        if pres_changed {
            self.projection_dirty = true;
        }
    }

    fn publish_spot_listing(&self, listing: ListingKey, symbol: &str, ctx: &mut WidgetContext<'_>) {
        if ctx.follow_group().is_some() {
            ctx.publish_follow(InstrumentSelection::new(listing));
        } else {
            let tr = ctx.host.language.translate();
            let msg = t!(tr, "widget.x_feed.unlinked_publish_hint", symbol = symbol);
            ctx.push_toast(ToastItem::new(ToastTone::Info, msg));
        }
    }

    fn post_url_for(&self, post_id: u64) -> Option<SmolStr> {
        let post = self.engine.get_by_id(post_id)?;
        let parts = post_display_parts(&post.raw);
        let handle = self
            .engine
            .author_handle(parts.primary_content.x_user_id)
            .unwrap_or("");
        Some(post_x_url(handle, parts.primary_content.post_id))
    }

    fn open_lightbox_for(&mut self, post_id: u64, media_index: usize, ctx: &WidgetContext<'_>) {
        let Some(post) = self.engine.get_by_id(post_id) else {
            return;
        };
        let items = post_lightbox_media(&post.raw);
        let url = self
            .post_url_for(post_id)
            .unwrap_or_else(|| post_x_url("", post_id));
        let Some(state) = LightboxState::open(post_id, url, items, media_index) else {
            return;
        };
        if let Some(store) = ctx.host.service::<dyn MediaStore>()
            && let Some(item) = state.active_item()
        {
            self.media
                .request(MediaTier::Lightbox, item.full_url.as_str(), &store);
            if item.preview_url != item.full_url {
                self.media
                    .request(MediaTier::Thumbnail, item.preview_url.as_str(), &store);
            }
        }
        self.lightbox_state = Some(state);
        self.lightbox_dirty = true;
    }

    fn handle_translate_or_toggle(&mut self, post_id: u64, ctx: &WidgetContext<'_>) {
        match self.translations.peek_state(post_id, self.locale) {
            TranslationEntryRef::Ready(_) => {
                self.translations.toggle_show_original(post_id);
                self.projection_dirty = true;
                self.feed_dirty = true;
                if self.presentation != InspectorPresentation::Closed
                    && self.selected_post_id == Some(post_id)
                {
                    self.inspector_dirty = true;
                }
                if let Some(view) = &mut self.view {
                    view.mark_window_dirty();
                }
            }
            TranslationEntryRef::Pending => {}
            TranslationEntryRef::Idle | TranslationEntryRef::Failed(_) => {
                self.manual_translation_ids.insert(post_id);
                if matches!(
                    self.translation_status,
                    LocalTranslationStatus::Standby
                        | LocalTranslationStatus::Failed
                        | LocalTranslationStatus::ModelFileMissing
                ) && let Some(tr_svc) = ctx.host.service::<dyn LocalTranslationService>()
                {
                    let next_status = tr_svc.ensure_model_loaded();
                    if self.translation_status != next_status {
                        self.translation_status = next_status;
                        self.popover_dirty = true;
                    }
                }
                if self.translation_status.is_ready() {
                    self.translations.enqueue_manual(post_id, self.locale);
                } else if self.translation_status.is_loading() {
                    self.deferred_manual_ids.insert(post_id);
                }
                self.auto_tr_dirty = true;
                self.feed_dirty = true;
                if self.presentation != InspectorPresentation::Closed
                    && self.selected_post_id == Some(post_id)
                {
                    self.inspector_dirty = true;
                }
                if let Some(view) = &mut self.view {
                    view.mark_window_dirty();
                }
            }
        }
    }

    fn handle_escape(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(view) = &mut self.view
            && view.active_context_menu_node().is_some()
        {
            view.close_context_menu(ctx.ui.window);
            return;
        }
        if let Some(lb) = self.lightbox_dom.take() {
            lb.close(ctx.ui.window);
            self.lightbox_state = None;
            self.lightbox_dirty = false;
            return;
        }
        if let Some(acc) = self.accounts_modal_dom.take() {
            acc.close(ctx.ui.window);
            self.service.cancel_resolve();
            self.accounts_state.open = false;
            self.accounts_modal_dirty = false;
            return;
        }
        if let Some(modal) = self.modal_inspector.take() {
            modal.close(ctx.ui.window);
            self.presentation = InspectorPresentation::Closed;
            self.selected_post_id = None;
            self.inspector_dirty = false;
            self.feed_dirty = true;
            return;
        }
        if let Some(tb) = &mut self.toolbar
            && tb.active_popover_kind().is_some()
        {
            tb.close_popover(ctx.ui.window);
            self.toolbar_dirty = true;
            return;
        }
        let search_focused = self
            .toolbar
            .as_ref()
            .is_some_and(|tb| tb.is_search_focused(ctx.ui.window));
        if search_focused {
            if !self.search_query.is_empty() {
                self.search_query = SmolStr::default();
                self.search_needle_lower = SmolStr::default();
                self.projection_dirty = true;
                self.toolbar_dirty = true;
                self.feed_dirty = true;
                self.inspector_dirty = true;
            } else if let Some(view) = &self.view {
                view.focus_body(ctx.ui.window);
            }
            return;
        }
        if self.presentation == InspectorPresentation::Docked {
            self.presentation = InspectorPresentation::Closed;
            self.selected_post_id = None;
            self.projection_dirty = true;
            self.inspector_dirty = true;
            self.feed_dirty = true;
            return;
        }
        if !self.search_query.is_empty() {
            self.search_query = SmolStr::default();
            self.search_needle_lower = SmolStr::default();
            self.projection_dirty = true;
            self.toolbar_dirty = true;
            self.feed_dirty = true;
            self.inspector_dirty = true;
        }
    }

    fn handle_inspector_action(&mut self, action: InspectorAction, ctx: &mut WidgetContext<'_>) {
        let tr = ctx.host.language.translate();
        match action {
            InspectorAction::TranslateOrToggle(pid) => {
                self.handle_translate_or_toggle(pid, ctx);
            }
            InspectorAction::CopyText(pid) => {
                if let Some(post) = self.engine.get_by_id(pid) {
                    let payload = format_post_copy_text(post);
                    ctx.host.set_clipboard(&payload);
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Success,
                        tr.text("widget.x_feed.copied_toast"),
                    ));
                }
            }
            InspectorAction::CopyLink(url) => {
                ctx.host.set_clipboard(url.as_str());
                ctx.push_toast(ToastItem::new(
                    ToastTone::Success,
                    tr.text("widget.x_feed.copied_toast"),
                ));
            }
            InspectorAction::OpenOnX(url) => {
                ctx.host.open_url(url.as_str());
            }
            InspectorAction::OpenLightbox {
                post_id,
                media_index,
            } => {
                self.open_lightbox_for(post_id, media_index, ctx);
            }
            InspectorAction::PublishSpotTicker { listing, symbol } => {
                self.publish_spot_listing(listing, symbol.as_str(), ctx);
            }
            InspectorAction::Close => {
                let was_docked = self.presentation == InspectorPresentation::Docked;
                if self.presentation != InspectorPresentation::Closed
                    || self.selected_post_id.is_some()
                {
                    self.presentation = InspectorPresentation::Closed;
                    self.selected_post_id = None;
                    self.inspector_dirty = true;
                    self.feed_dirty = true;
                    if was_docked {
                        self.projection_dirty = true;
                    }
                }
            }
        }
    }

    fn handle_lightbox_action(&mut self, action: LightboxAction, ctx: &mut WidgetContext<'_>) {
        match action {
            LightboxAction::Prev => {
                if let Some(st) = &mut self.lightbox_state
                    && st.step_prev()
                {
                    if let Some(store) = ctx.host.service::<dyn MediaStore>()
                        && let Some(item) = st.active_item()
                    {
                        self.media
                            .request(MediaTier::Lightbox, item.full_url.as_str(), &store);
                    }
                    self.lightbox_dirty = true;
                }
            }
            LightboxAction::Next => {
                if let Some(st) = &mut self.lightbox_state
                    && st.step_next()
                {
                    if let Some(store) = ctx.host.service::<dyn MediaStore>()
                        && let Some(item) = st.active_item()
                    {
                        self.media
                            .request(MediaTier::Lightbox, item.full_url.as_str(), &store);
                    }
                    self.lightbox_dirty = true;
                }
            }
            LightboxAction::SelectIndex(idx) => {
                if let Some(st) = &mut self.lightbox_state
                    && idx < st.len()
                    && st.active_index != idx
                {
                    st.active_index = idx;
                    if let Some(store) = ctx.host.service::<dyn MediaStore>()
                        && let Some(item) = st.active_item()
                    {
                        self.media
                            .request(MediaTier::Lightbox, item.full_url.as_str(), &store);
                    }
                    self.lightbox_dirty = true;
                }
            }
            LightboxAction::OpenOnX(url) => {
                ctx.host.open_url(url.as_str());
            }
            LightboxAction::Close => {
                if let Some(lb) = self.lightbox_dom.take() {
                    lb.close(ctx.ui.window);
                }
                self.lightbox_state = None;
                self.lightbox_dirty = false;
            }
        }
    }

    fn handle_accounts_action(&mut self, action: AccountsModalAction, ctx: &mut WidgetContext<'_>) {
        let tr = ctx.host.language.translate();
        match action {
            AccountsModalAction::ResolveInputChanged(raw) => {
                self.accounts_state.resolve_input = raw.clone();
                if raw.trim().is_empty() {
                    self.accounts_state.resolve_validation_error = None;
                } else {
                    self.accounts_state.resolve_validation_error =
                        validate_resolve_input(raw.as_str())
                            .err()
                            .map(|k| tr.text(k));
                }
                if !matches!(
                    self.accounts_state.resolve_state,
                    AccountsResolveState::Idle
                ) {
                    self.service.cancel_resolve();
                    self.accounts_state.resolve_state = AccountsResolveState::Idle;
                }
                self.accounts_modal_dirty = true;
            }
            AccountsModalAction::ResolveSubmit => {
                let raw = self.accounts_state.resolve_input.clone();
                match validate_resolve_input(raw.as_str()) {
                    Ok(canonical) => {
                        self.accounts_state.resolve_validation_error = None;
                        self.accounts_state.error_banner = None;
                        if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                            match self.service.resolve_handle(source, canonical.clone()) {
                                Ok(req_id) => {
                                    self.accounts_state.resolve_state =
                                        AccountsResolveState::Resolving {
                                            request_id: req_id,
                                            query: canonical,
                                        };
                                }
                                Err(err) => {
                                    self.accounts_state.resolve_state = AccountsResolveState::Error(
                                        format_kytrix_error_text(&err, tr),
                                    );
                                }
                            }
                        }
                    }
                    Err(key) => {
                        self.accounts_state.resolve_validation_error = Some(tr.text(key));
                    }
                }
                self.accounts_modal_dirty = true;
            }
            AccountsModalAction::AddResolvedAccount(uid) => {
                if self.engine.is_user_followed(uid) {
                    self.accounts_state.error_banner =
                        Some(tr.text("widget.x_feed.account_already_followed"));
                    self.accounts_modal_dirty = true;
                    return;
                }
                if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                    self.accounts_state.is_adding_user_id = Some(uid);
                    self.accounts_state.error_banner = None;
                    self.service.add_selection(source, uid);
                    self.accounts_modal_dirty = true;
                }
            }
            AccountsModalAction::FilterQueryChanged(q) => {
                if self.accounts_state.filter_query != q {
                    self.accounts_state.filter_query = q;
                    self.accounts_modal_dirty = true;
                }
            }
            AccountsModalAction::RemoveAccount(uid) => {
                if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                    self.accounts_state.is_removing_user_id = Some(uid);
                    self.accounts_state.error_banner = None;
                    self.service.remove_selection(source, uid);
                    self.rebuild_accounts_rows();
                    self.accounts_modal_dirty = true;
                }
            }
            AccountsModalAction::ToggleStarred(uid) => {
                if !self.engine.is_user_followed(uid) {
                    return;
                }
                self.config.toggle_starred_user(uid);
                self.rebuild_accounts_rows();
                self.projection_dirty = true;
                self.feed_dirty = true;
                self.inspector_dirty = true;
                self.accounts_modal_dirty = true;
                ctx.mark_config_dirty();
            }
            AccountsModalAction::ToggleMute(uid) => {
                if !self.engine.is_user_followed(uid) {
                    return;
                }
                self.config.toggle_muted_user(uid);
                self.rebuild_accounts_rows();
                self.projection_dirty = true;
                self.feed_dirty = true;
                self.inspector_dirty = true;
                self.accounts_modal_dirty = true;
                ctx.mark_config_dirty();
            }
            AccountsModalAction::RetryLoad => {
                if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                    self.accounts_state.loading = true;
                    self.accounts_state.error_banner = None;
                    self.request_selections(source);
                    self.accounts_modal_dirty = true;
                }
            }
            AccountsModalAction::Close => {
                self.service.cancel_resolve();
                if let Some(acc) = self.accounts_modal_dom.take() {
                    acc.close(ctx.ui.window);
                }
                self.accounts_state.open = false;
                self.accounts_modal_dirty = false;
            }
        }
    }

    fn process_ui_actions(&mut self, ctx: &mut WidgetContext<'_>) -> bool {
        let mut any = false;

        if let Some(view) = &mut self.view {
            view.prune_closed_context_menu(ctx.ui.window);
        }
        if let Some(modal) = &self.modal_inspector
            && modal.is_externally_dismissed(ctx.ui.window)
        {
            self.modal_inspector = None;
            if self.presentation == InspectorPresentation::Modal {
                self.presentation = InspectorPresentation::Closed;
                self.selected_post_id = None;
                self.inspector_dirty = true;
                self.feed_dirty = true;
                any = true;
            }
        }
        if let Some(lb) = &self.lightbox_dom
            && lb.is_externally_dismissed(ctx.ui.window)
        {
            self.lightbox_dom = None;
            self.lightbox_state = None;
            self.lightbox_dirty = false;
            any = true;
        }
        if let Some(acc) = &self.accounts_modal_dom
            && acc.is_externally_dismissed(ctx.ui.window)
        {
            self.accounts_modal_dom = None;
            self.service.cancel_resolve();
            self.accounts_state.open = false;
            self.accounts_modal_dirty = false;
            any = true;
        }

        let actions: Vec<XFeedUiAction> = self.pending_actions.borrow_mut().drain(..).collect();
        if actions.is_empty() {
            return any;
        }
        any = true;

        for action in actions {
            match action {
                XFeedUiAction::OpenAccountsModal => {
                    self.accounts_state.open = true;
                    self.accounts_state.error_banner = None;
                    self.rebuild_accounts_rows();
                    if !self.selections_loaded
                        && !self.selections_in_flight
                        && self.active_account_id.is_some()
                        && self.entitled != Some(false)
                        && let Some(source) = ctx.host.service::<dyn KytrixDataSource>()
                    {
                        self.accounts_state.loading = true;
                        self.request_selections(source);
                    }
                    self.accounts_modal_dirty = true;
                }
                XFeedUiAction::SearchChanged(next) => {
                    if self.search_query != next {
                        self.search_query = next.clone();
                        self.search_needle_lower = normalize_search_lower(next.as_str());
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                    }
                }
                XFeedUiAction::ToggleToolbarPopover(kind) => {
                    let panel_w = self.effective_panel_w(ctx.ui.window);
                    let tb_state = self.build_toolbar_state(panel_w);
                    let tr = ctx.host.language.translate();
                    let tb_ctx = ToolbarSyncCtx {
                        theme: &ctx.ui.theme,
                        tr,
                        config: &self.config,
                        state: &tb_state,
                        locale: self.locale,
                        theme_rev: self.theme_rev,
                    };
                    if let Some(tb) = &mut self.toolbar {
                        let prev_kind = tb.active_popover_kind();
                        tb.toggle_popover(ctx.ui.window, kind, &tb_ctx);
                        let next_kind = tb.active_popover_kind();
                        if next_kind.is_some() && next_kind != prev_kind {
                            bump_counter(|c| c.popover_rebuilds += 1);
                        }
                    }
                    self.toolbar_dirty = true;
                }
                XFeedUiAction::ToolbarPopoverDismissed(pid) => {
                    if let Some(tb) = &mut self.toolbar {
                        tb.on_popover_dismissed(pid);
                    }
                    self.toolbar_dirty = true;
                }
                XFeedUiAction::ToggleShowReposts => {
                    self.config.filter.show_reposts = !self.config.filter.show_reposts;
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleShowQuotes => {
                    self.config.filter.show_quotes = !self.config.filter.show_quotes;
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleMediaOnly => {
                    self.config.filter.media_only = !self.config.filter.media_only;
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleStarredOnly => {
                    self.config.filter.starred_only = !self.config.filter.starred_only;
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleShowThumbnails => {
                    self.config.filter.show_thumbnails = !self.config.filter.show_thumbnails;
                    self.engine.clear_exact_heights();
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::AddHighlightKeyword(kw) => {
                    if self.config.filter.add_highlight_keyword(kw.as_str()) {
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                XFeedUiAction::RemoveHighlightKeyword(kw) => {
                    if self.config.filter.remove_highlight_keyword(kw.as_str()) {
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                XFeedUiAction::AddMuteKeyword(kw) => {
                    if self.config.filter.add_mute_keyword(kw.as_str()) {
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        self.feed_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                XFeedUiAction::RemoveMuteKeyword(kw) => {
                    if self.config.filter.remove_mute_keyword(kw.as_str()) {
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        self.feed_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                XFeedUiAction::ResetFilters => {
                    self.config.filter.reset_filters();
                    self.author_focus = None;
                    self.search_query = SmolStr::default();
                    self.search_needle_lower = SmolStr::default();
                    self.engine.clear_exact_heights();
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ClearAuthorFocus => {
                    if self.author_focus.take().is_some() {
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        self.feed_dirty = true;
                    }
                }
                XFeedUiAction::ToggleShowSparklines => {
                    self.config.market.show_sparklines = !self.config.market.show_sparklines;
                    self.engine.clear_exact_heights();
                    self.projection_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::MoveCryptoVenueUp(venue) => {
                    if self.config.market.move_crypto_venue_up(venue) {
                        self.popover_dirty = true;
                        self.market_subs_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                XFeedUiAction::MoveCryptoVenueDown(venue) => {
                    if self.config.market.move_crypto_venue_down(venue) {
                        self.popover_dirty = true;
                        self.market_subs_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                XFeedUiAction::SetAssetClassPreference(pref) => {
                    if self.config.market.asset_class_preference != pref {
                        self.config.market.asset_class_preference = pref;
                        self.popover_dirty = true;
                        self.market_subs_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                XFeedUiAction::ToggleSoundEnabled => {
                    self.config.alerts.sound_enabled = !self.config.alerts.sound_enabled;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleNormalSound => {
                    self.config.alerts.normal_sound = !self.config.alerts.normal_sound;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleStarredSound => {
                    self.config.alerts.starred_sound = !self.config.alerts.starred_sound;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleKeywordSound => {
                    self.config.alerts.keyword_sound = !self.config.alerts.keyword_sound;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleToastEnabled => {
                    self.config.alerts.toast_enabled = !self.config.alerts.toast_enabled;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleAutoTranslate => {
                    self.config.auto_translate = !self.config.auto_translate;
                    if self.config.auto_translate
                        && matches!(
                            self.translation_status,
                            LocalTranslationStatus::Standby
                                | LocalTranslationStatus::Failed
                                | LocalTranslationStatus::ModelFileMissing
                        )
                        && let Some(tr_svc) = ctx.host.service::<dyn LocalTranslationService>()
                    {
                        let next_status = tr_svc.ensure_model_loaded();
                        if self.translation_status != next_status {
                            self.translation_status = next_status;
                        }
                    }
                    self.auto_tr_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::SelectPost(post_id) => {
                    self.selected_post_id = Some(post_id);
                    self.feed_dirty = true;
                    if self.presentation != InspectorPresentation::Closed {
                        self.inspector_dirty = true;
                    }
                }
                XFeedUiAction::OpenPostDetail(post_id) => {
                    self.open_detail_for(post_id, ctx.ui.window);
                }
                XFeedUiAction::OpenLightbox {
                    post_id,
                    media_index,
                } => {
                    self.open_lightbox_for(post_id, media_index, ctx);
                }
                XFeedUiAction::PublishSpotTicker { listing, symbol } => {
                    self.publish_spot_listing(listing, symbol.as_str(), ctx);
                }
                XFeedUiAction::FocusAuthor(uid) => {
                    self.author_focus = Some(uid);
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    self.feed_dirty = true;
                }
                XFeedUiAction::ToggleStarredAuthor(uid) => {
                    if !self.engine.is_user_followed(uid) {
                        continue;
                    }
                    self.config.toggle_starred_user(uid);
                    if self.accounts_state.open {
                        self.rebuild_accounts_rows();
                    }
                    self.projection_dirty = true;
                    self.feed_dirty = true;
                    self.inspector_dirty = true;
                    self.accounts_modal_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::ToggleMuteAuthor(uid) => {
                    if !self.engine.is_user_followed(uid) {
                        continue;
                    }
                    self.config.toggle_muted_user(uid);
                    if self.accounts_state.open {
                        self.rebuild_accounts_rows();
                    }
                    self.projection_dirty = true;
                    self.feed_dirty = true;
                    self.inspector_dirty = true;
                    self.accounts_modal_dirty = true;
                    ctx.mark_config_dirty();
                }
                XFeedUiAction::TogglePostTranslation(post_id) => {
                    self.handle_translate_or_toggle(post_id, ctx);
                }
                XFeedUiAction::CopyPostText(post_id) => {
                    if let Some(post) = self.engine.get_by_id(post_id) {
                        let tr = ctx.host.language.translate();
                        let payload = format_post_copy_text(post);
                        ctx.host.set_clipboard(&payload);
                        ctx.push_toast(ToastItem::new(
                            ToastTone::Success,
                            tr.text("widget.x_feed.copied_toast"),
                        ));
                    }
                }
                XFeedUiAction::CopyPostLink(post_id) => {
                    if let Some(url) = self.post_url_for(post_id) {
                        let tr = ctx.host.language.translate();
                        ctx.host.set_clipboard(url.as_str());
                        ctx.push_toast(ToastItem::new(
                            ToastTone::Success,
                            tr.text("widget.x_feed.copied_toast"),
                        ));
                    }
                }
                XFeedUiAction::OpenPostOnX(post_id) => {
                    if let Some(url) = self.post_url_for(post_id) {
                        ctx.host.open_url(url.as_str());
                    }
                }
                XFeedUiAction::JumpToNew => {
                    self.engine.clear_unseen_above();
                    self.set_scroll_y(0.0, ctx.ui.window);
                    self.feed_dirty = true;
                }
                XFeedUiAction::ScrollTo(offset) => {
                    self.set_scroll_y(offset, ctx.ui.window);
                }
                XFeedUiAction::ScrollDelta(delta) => {
                    self.set_scroll_y(self.scroll_y + delta, ctx.ui.window);
                }
                XFeedUiAction::KeyArrowUp => {
                    self.step_selection(-1, ctx.ui.window);
                }
                XFeedUiAction::KeyArrowDown => {
                    self.step_selection(1, ctx.ui.window);
                }
                XFeedUiAction::KeyEnter => {
                    if let Some(pid) = self.selected_post_id {
                        self.open_detail_for(pid, ctx.ui.window);
                    }
                }
                XFeedUiAction::KeyEscape => {
                    self.handle_escape(ctx);
                }
                XFeedUiAction::FocusSearch => {
                    if let Some(tb) = &self.toolbar {
                        tb.focus_search(ctx.ui.window);
                    }
                }
                XFeedUiAction::ContextMenu { post_id, pos } => {
                    if let Some(post) = self.engine.get_by_id(post_id) {
                        let owner_uid = post.monitored_owner_id();
                        let monitored_account =
                            self.engine.is_user_followed(owner_uid).then(|| {
                                let handle = self
                                    .engine
                                    .author_handle(owner_uid)
                                    .or_else(|| {
                                        self.engine
                                            .selections
                                            .iter()
                                            .find(|s| s.x_user_id == owner_uid)
                                            .and_then(|s| s.profile.as_ref())
                                            .map(|p| p.username.as_str())
                                            .filter(|s| !s.is_empty())
                                    })
                                    .map(|h| SmolStr::new(h.trim_start_matches('@')))
                                    .unwrap_or_else(|| format_smolstr!("{owner_uid}"));
                                MonitoredContextAccount {
                                    user_id: owner_uid,
                                    handle,
                                    is_focused: self.author_focus == Some(owner_uid),
                                    is_starred: self.config.is_starred_user(owner_uid),
                                    is_muted: self.config.is_muted_user(owner_uid),
                                }
                            });
                        self.selected_post_id = Some(post_id);
                        self.feed_dirty = true;
                        let args = ContextMenuArgs {
                            post_id,
                            monitored_account,
                            pos,
                        };
                        let tr = ctx.host.language.translate();
                        if let Some(view) = &mut self.view {
                            view.open_context_menu(ctx.ui.window, &ctx.ui.theme, tr, args);
                        }
                    }
                }
                XFeedUiAction::ContextMenuClosed(pid) => {
                    if let Some(view) = &mut self.view {
                        view.on_context_menu_closed(pid);
                    }
                }
                XFeedUiAction::Inspector(act) => {
                    self.handle_inspector_action(act, ctx);
                }
                XFeedUiAction::Lightbox(act) => {
                    self.handle_lightbox_action(act, ctx);
                }
                XFeedUiAction::AccountsModal(act) => {
                    self.handle_accounts_action(act, ctx);
                }
                XFeedUiAction::UpgradePlans => {
                    if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                        ctx.host.open_url(source.account_portal_url());
                    }
                }
                XFeedUiAction::Retry => {
                    self.retry(ctx);
                }
            }
        }
        any
    }

    fn drain_streams(&mut self, ctx: &mut WidgetContext<'_>, now_ms: UnixMillis) -> bool {
        let mut any = false;

        for ent in self.service.drain_entitlements() {
            let Some(ent) = ent else {
                continue;
            };
            any = true;
            let quota = ent.features.x_feed;
            let allowed = quota > 0;
            self.engine.set_quota_limit(quota);
            if self.entitled != Some(allowed) {
                self.entitled = Some(allowed);
                if allowed {
                    if matches!(self.last_error, Some(XFeedError::EntitlementRequired)) {
                        self.last_error = None;
                    }
                    if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                        if !self.selections_loaded && !self.selections_in_flight {
                            self.request_selections(Arc::clone(&source));
                        }
                        if !self.service.is_x_stream_running() {
                            self.service.start_x_stream(source);
                        }
                    }
                } else {
                    self.selections_in_flight = false;
                    self.service.stop_x_stream();
                    self.last_error = Some(XFeedError::EntitlementRequired);
                }
                self.status_dirty = true;
                self.feed_dirty = true;
            }
            if self.accounts_state.open {
                self.rebuild_accounts_rows();
                self.accounts_modal_dirty = true;
            }
        }

        let stream_msgs = self.service.drain_stream();
        let mut live_posts: Vec<XPost> = Vec::new();
        let mut live_profiles: Vec<XUserProfile> = Vec::new();
        for msg in stream_msgs {
            any = true;
            match msg {
                XFeedStreamMessage::Connecting => {
                    self.status_dirty = true;
                }
                XFeedStreamMessage::Active => {
                    self.last_error = None;
                    self.status_dirty = true;
                }
                XFeedStreamMessage::SelectionsLoaded(res) => match res {
                    Ok(selections) => {
                        self.selections_in_flight = false;
                        self.selections_loaded = true;
                        self.accounts_state.loading = false;
                        self.accounts_state.error_banner = None;
                        self.engine.set_selections(selections);
                        self.rebuild_accounts_rows();
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.feed_dirty = true;
                        self.status_dirty = true;
                        if self.presentation != InspectorPresentation::Closed {
                            self.inspector_dirty = true;
                        }
                        if self.accounts_state.open {
                            self.accounts_modal_dirty = true;
                        }
                    }
                    Err(err) => {
                        self.selections_in_flight = false;
                        self.accounts_state.loading = false;
                        let tr = ctx.host.language.translate();
                        self.accounts_state.error_banner = Some(format_kytrix_error_text(&err, tr));
                        if matches!(err, KytrixError::EntitlementRequired) {
                            self.entitled = Some(false);
                            self.last_error = Some(XFeedError::EntitlementRequired);
                            self.service.stop_x_stream();
                            self.feed_dirty = true;
                        }
                        self.status_dirty = true;
                        if self.accounts_state.open {
                            self.accounts_modal_dirty = true;
                        }
                    }
                },
                XFeedStreamMessage::BackfillLoaded { result, .. } => match result {
                    Ok(batch) => {
                        self.backfill_loaded = true;
                        self.last_error = None;
                        let outcome = self.engine.ingest_posts(
                            batch.posts,
                            batch.profiles,
                            self.zone,
                            self.market.catalog_index(),
                        );
                        if !outcome.evicted_post_ids.is_empty() {
                            self.translations.prune_evicted(&outcome.evicted_post_ids);
                            for evicted in &outcome.evicted_post_ids {
                                self.manual_translation_ids.remove(evicted);
                                self.deferred_manual_ids.remove(evicted);
                            }
                        }
                        self.alerts
                            .seed_baseline(outcome.inserted_post_ids.iter().copied());
                        self.projection_dirty = true;
                        self.feed_dirty = true;
                        self.auto_tr_dirty = true;
                        self.market_subs_dirty = true;
                        self.status_dirty = true;
                        if self.presentation != InspectorPresentation::Closed {
                            self.inspector_dirty = true;
                        }
                    }
                    Err(err) => {
                        let mapped = if matches!(err, KytrixError::EntitlementRequired) {
                            self.entitled = Some(false);
                            self.service.stop_x_stream();
                            XFeedError::EntitlementRequired
                        } else {
                            XFeedError::Service(err)
                        };
                        self.last_error = Some(mapped);
                        self.status_dirty = true;
                        self.feed_dirty = true;
                    }
                },
                XFeedStreamMessage::LiveBatch { posts, profiles } => {
                    live_posts.extend(posts);
                    live_profiles.extend(profiles);
                }
                XFeedStreamMessage::ProfileUpdated(profile) => {
                    self.engine.upsert_profile(profile);
                    if self.accounts_state.open {
                        self.rebuild_accounts_rows();
                        self.accounts_modal_dirty = true;
                    }
                    self.feed_dirty = true;
                    if self.presentation != InspectorPresentation::Closed {
                        self.inspector_dirty = true;
                    }
                }
                XFeedStreamMessage::Failed(err) => {
                    if matches!(err, XFeedError::EntitlementRequired) {
                        self.entitled = Some(false);
                        self.service.stop_x_stream();
                    }
                    self.last_error = Some(err);
                    self.status_dirty = true;
                    self.feed_dirty = true;
                }
            }
        }
        if !live_posts.is_empty() {
            self.handle_live_batch(ctx, live_posts, live_profiles, now_ms);
        }

        for res in self.service.drain_resolve() {
            any = true;
            let matches_pending = matches!(
                self.accounts_state.resolve_state,
                AccountsResolveState::Resolving { request_id, .. } if request_id == res.request_id
            );
            if !matches_pending {
                continue;
            }
            match res.result {
                Ok(profile) => {
                    self.engine.upsert_profile(profile.clone());
                    if let Some(store) = ctx.host.service::<dyn MediaStore>()
                        && !profile.avatar_url.trim().is_empty()
                    {
                        self.media
                            .request(MediaTier::Avatar, profile.avatar_url.as_str(), &store);
                    }
                    self.accounts_state.resolve_state = AccountsResolveState::Resolved(profile);
                }
                Err(err) => {
                    let tr = ctx.host.language.translate();
                    self.accounts_state.resolve_state =
                        AccountsResolveState::Error(format_kytrix_error_text(&err, tr));
                }
            }
            self.accounts_modal_dirty = true;
        }

        for mut_res in self.service.drain_mutations() {
            any = true;
            self.accounts_state.is_adding_user_id = None;
            self.accounts_state.is_removing_user_id = None;
            let tr = ctx.host.language.translate();
            match mut_res.outcome {
                MutationOutcome::Confirmed(selections) => {
                    self.selections_loaded = true;
                    self.engine.set_selections(selections);
                    self.accounts_state.error_banner = None;
                    match mut_res.kind {
                        XSelectionMutationKind::Add(uid) => {
                            self.accounts_state.resolve_input = SmolStr::default();
                            self.accounts_state.resolve_validation_error = None;
                            self.accounts_state.resolve_state = AccountsResolveState::Idle;
                            ctx.push_toast(ToastItem::new(
                                ToastTone::Success,
                                tr.text("widget.x_feed.add_success"),
                            ));
                            if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                                self.service.fetch_backfill(source, Some(uid), None);
                            }
                        }
                        XSelectionMutationKind::Remove(uid) => {
                            self.config.remove_user_prefs(uid);
                            ctx.mark_config_dirty();
                            ctx.push_toast(ToastItem::new(
                                ToastTone::Success,
                                tr.text("widget.x_feed.remove_success"),
                            ));
                        }
                    }
                    self.rebuild_accounts_rows();
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.feed_dirty = true;
                    self.status_dirty = true;
                }
                MutationOutcome::Rejected(err) => {
                    let msg = format_kytrix_error_text(&err, tr);
                    self.accounts_state.error_banner = Some(msg.clone());
                    ctx.push_toast(ToastItem::new(ToastTone::Warning, msg));
                    self.rebuild_accounts_rows();
                }
                MutationOutcome::Unknown(_) => {
                    let msg = tr.text("widget.x_feed.sync_unknown_retry");
                    self.accounts_state.error_banner = Some(msg.clone());
                    ctx.push_toast(ToastItem::new(ToastTone::Warning, msg));
                    self.rebuild_accounts_rows();
                }
            }
            self.accounts_modal_dirty = true;
        }

        for status in self.service.drain_translation_status() {
            any = true;
            if self.translation_status != status {
                let was_ready = self.translation_status.is_ready();
                self.translation_status = status;
                if !was_ready && status.is_ready() {
                    let deferred: Vec<u64> = self.deferred_manual_ids.drain().collect();
                    for pid in deferred {
                        self.translations.enqueue_manual(pid, self.locale);
                    }
                    self.auto_tr_dirty = true;
                } else if was_ready && !status.is_ready() {
                    self.service.cancel_translation_batch();
                    self.active_auto_batch_ids.clear();
                    self.translations.invalidate_generation();
                    if let Some(view) = &mut self.view {
                        view.mark_window_dirty();
                    }
                }
                if !status.is_ready() && !status.is_loading() {
                    self.deferred_manual_ids.clear();
                }
                self.popover_dirty = true;
                self.feed_dirty = true;
                if self.presentation != InspectorPresentation::Closed {
                    self.inspector_dirty = true;
                }
            }
        }

        for done in self.service.drain_translation_batches() {
            any = true;
            if !self.service.is_translation_batch_in_flight() {
                self.active_auto_batch_ids.clear();
            }
            if self.translations.apply_batch_result(
                done.generation,
                done.target_locale,
                &done.post_ids,
                done.result,
            ) {
                self.auto_tr_dirty = true;
                self.projection_dirty = true;
                self.feed_dirty = true;
                if self.presentation != InspectorPresentation::Closed
                    && self
                        .selected_post_id
                        .is_some_and(|sel| done.post_ids.contains(&sel))
                {
                    self.inspector_dirty = true;
                }
                if let Some(view) = &mut self.view {
                    view.mark_window_dirty();
                }
            }
        }

        any
    }

    fn handle_live_batch(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        posts: Vec<XPost>,
        profiles: Vec<XUserProfile>,
        now_ms: UnixMillis,
    ) {
        let was_scrolled = self.scroll_y > 1.0;
        let anchor_id = was_scrolled
            .then(|| self.engine.current_anchor(self.scroll_y).map(|a| a.post_id))
            .flatten();

        let outcome =
            self.engine
                .ingest_posts(posts, profiles, self.zone, self.market.catalog_index());
        if !outcome.evicted_post_ids.is_empty() {
            self.translations.prune_evicted(&outcome.evicted_post_ids);
            for evicted in &outcome.evicted_post_ids {
                self.manual_translation_ids.remove(evicted);
                self.deferred_manual_ids.remove(evicted);
            }
        }
        if !outcome.updated_post_ids.is_empty() {
            for &updated in &outcome.updated_post_ids {
                self.translations.invalidate_post(updated);
            }
        }

        if !outcome.inserted_post_ids.is_empty() || !outcome.updated_post_ids.is_empty() {
            if was_scrolled && !outcome.inserted_post_ids.is_empty() {
                self.pending_live_unseen = Some((outcome.inserted_post_ids.clone(), anchor_id));
            }
            self.projection_dirty = true;
            self.auto_tr_dirty = true;
            self.feed_dirty = true;
            self.market_subs_dirty = true;
            self.status_dirty = true;
            if self.presentation != InspectorPresentation::Closed
                && self.selected_post_id.is_some_and(|sel| {
                    outcome.updated_post_ids.contains(&sel)
                        || outcome.inserted_post_ids.contains(&sel)
                })
            {
                self.inspector_dirty = true;
            }
        }

        let tr = ctx.host.language.translate();
        let refs: Vec<&IndexedPost> = outcome
            .inserted_post_ids
            .iter()
            .filter_map(|&id| self.engine.get_by_id(id))
            .collect();
        let batch = self.alerts.evaluate_live_batch(
            &refs,
            &self.engine.profiles,
            &self.engine.selections,
            &self.config,
            tr,
        );
        self.dispatch_alerts(ctx, batch, now_ms.as_i64());
    }

    fn dispatch_alerts(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        batch: XFeedAlertBatch,
        now_ms: i64,
    ) {
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        for post_id in batch.flash_post_ids {
            self.flash_tracker.trigger(post_id, now_s, reduce_motion);
        }
        if let Some(audio) = ctx.host.audio() {
            if batch.play_starred_sound {
                audio.play_cue(CUE_X_FEED_STARRED.as_str());
            } else if batch.play_keyword_sound {
                audio.play_cue(CUE_X_FEED_KEYWORD.as_str());
            } else if batch.play_normal_sound && self.sound_throttle.allow_and_record_normal(now_ms)
            {
                audio.play_cue(CUE_X_FEED_POST.as_str());
            }
        }
        if let Some(toast) = batch.toast {
            ctx.push_toast(toast);
        }
    }

    fn schedule_translations(&mut self, ctx: &WidgetContext<'_>) {
        let has_work = self.config.auto_translate
            || self.translations.manual_queue_len() > 0
            || self.translations.auto_queue_len() > 0
            || !self.deferred_manual_ids.is_empty();
        if !has_work {
            return;
        }
        let tr_svc = ctx.host.service::<dyn LocalTranslationService>();
        if !self.translation_status.is_ready() {
            if self.translation_status.can_auto_load()
                && ((self.config.auto_translate && !self.engine.posts.is_empty())
                    || !self.deferred_manual_ids.is_empty())
                && let Some(svc) = tr_svc.as_ref()
            {
                let next_status = svc.ensure_model_loaded();
                if self.translation_status != next_status {
                    self.translation_status = next_status;
                    self.popover_dirty = true;
                    if self.presentation != InspectorPresentation::Closed {
                        self.inspector_dirty = true;
                    }
                }
            }
            if !self.translation_status.is_ready() {
                return;
            }
            if !self.deferred_manual_ids.is_empty() {
                let deferred: Vec<u64> = self.deferred_manual_ids.drain().collect();
                for pid in deferred {
                    self.translations.enqueue_manual(pid, self.locale);
                }
            }
        }
        let translator: Option<Arc<dyn LocalTranslator>> = tr_svc
            .map(|svc| svc as Arc<dyn LocalTranslator>)
            .or_else(|| ctx.host.service::<dyn LocalTranslator>());
        let Some(translator) = translator else {
            return;
        };

        if self.config.auto_translate {
            let vp_h = self.effective_vp_h(ctx.ui.window);
            let visible = self.engine.visible_window(self.scroll_y, vp_h, 0);
            if self.auto_tr_dirty || self.last_auto_tr_range.as_ref() != Some(&visible) {
                self.last_auto_tr_range = Some(visible.clone());
                self.auto_tr_dirty = false;
                let locale = self.locale;
                self.scratch_visible_set.clear();
                let mut vis_ids: Vec<(u64, bool)> = Vec::with_capacity(visible.len());
                for idx in visible {
                    if let Some(DisplayRow::Post { post_id, .. }) = self.engine.rows.get(idx) {
                        self.scratch_visible_set.insert(*post_id);
                        if let Some(post) = self.engine.get_by_id(*post_id) {
                            let needs = match locale {
                                Locale::En => post.needs_tr_en,
                                Locale::ZhCn => post.needs_tr_zh,
                            };
                            vis_ids.push((*post_id, needs));
                        }
                    }
                }
                self.translations
                    .retain_auto_queue(&self.scratch_visible_set);
                if self.service.is_translation_batch_in_flight()
                    && !self.active_auto_batch_ids.is_empty()
                    && !self
                        .active_auto_batch_ids
                        .iter()
                        .any(|id| self.scratch_visible_set.contains(id))
                {
                    self.service.cancel_translation_batch();
                    self.active_auto_batch_ids.clear();
                    self.translations.cancel_in_flight();
                    for &pid in &self.manual_translation_ids {
                        self.translations.enqueue_manual(pid, locale);
                    }
                    if let Some(view) = &mut self.view {
                        view.mark_window_dirty();
                    }
                    self.feed_dirty = true;
                }
                for (pid, needs) in vis_ids {
                    self.translations.enqueue_auto(pid, needs, locale);
                }
            }
        } else {
            self.auto_tr_dirty = false;
        }

        if !self.service.is_translation_batch_in_flight()
            && let Some(req) = self.translations.take_next_batch(self.locale, |id| {
                self.engine
                    .get_by_id(id)
                    .map(|p| (p.body_text.clone(), p.quote_text.clone()))
            })
        {
            let auto_only = req
                .post_ids
                .iter()
                .all(|id| !self.manual_translation_ids.contains(id));
            if auto_only {
                self.active_auto_batch_ids = req.post_ids.clone();
            } else {
                self.active_auto_batch_ids.clear();
            }
            self.service.start_translation_batch(translator, req);
            if let Some(view) = &mut self.view {
                view.mark_window_dirty();
            }
            self.feed_dirty = true;
            if self.presentation != InspectorPresentation::Closed
                && self.selected_post_id.is_some_and(|sel| {
                    self.translations.peek_state(sel, self.locale) == TranslationEntryRef::Pending
                })
            {
                self.inspector_dirty = true;
            }
        }
    }

    fn apply_projection_rebuild(&mut self, ctx: &WidgetContext<'_>, presentation_changed: bool) {
        let mut feed_w = self.effective_feed_w(ctx.ui.window, presentation_changed);
        let vp_h = self.effective_vp_h(ctx.ui.window);
        let anchor = self.engine.current_anchor(self.scroll_y);

        self.engine.rebuild_projection(
            &self.config,
            self.search_needle_lower.as_str(),
            self.author_focus,
            feed_w,
            &self.translations,
            &ctx.ui.theme,
            self.locale,
        );

        if let Some(anc) = anchor
            && let Some(restored) = self.engine.restore_anchor(anc, vp_h)
        {
            self.scroll_y = restored;
        }
        if let Some((inserted_ids, unseen_anchor)) = self.pending_live_unseen.take() {
            self.engine
                .record_unseen_above(&inserted_ids, unseen_anchor);
        }

        if let Some(selected_id) = self.selected_post_id
            && !self
                .engine
                .rows
                .iter()
                .any(|r| matches!(r, DisplayRow::Post { post_id, .. } if *post_id == selected_id))
        {
            let was_docked = self.presentation == InspectorPresentation::Docked;
            self.selected_post_id = None;
            self.presentation = InspectorPresentation::Closed;
            self.inspector_dirty = true;
            if was_docked {
                feed_w = self.effective_feed_w(ctx.ui.window, true);
                self.engine.rebuild_projection(
                    &self.config,
                    self.search_needle_lower.as_str(),
                    self.author_focus,
                    feed_w,
                    &self.translations,
                    &ctx.ui.theme,
                    self.locale,
                );
            }
        }

        if let Some(view) = &mut self.view {
            view.mark_window_dirty();
            let shape_args = ShapeReconcileArgs {
                config: &self.config,
                translation: &self.translations,
                theme: &ctx.ui.theme,
                locale: self.locale,
                feed_w,
                vp_h,
                scale: ctx.ui.window.scale().value(),
            };
            view.shape_visible_and_reconcile(&mut self.engine, &shape_args, &mut self.scroll_y);
        } else {
            let max_scroll = (self.engine.total_height - vp_h).max(0.0);
            self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);
        }

        self.last_feed_width = feed_w;
        self.projection_dirty = false;
        self.feed_dirty = true;
        self.market_subs_dirty = true;
    }

    fn sync_inspector(&mut self, ctx: &mut WidgetContext<'_>) {
        let pres = self.presentation;
        let eff_panel_w = self.effective_panel_w(ctx.ui.window);
        if let Some(view) = &mut self.view {
            view.sync_dock_layout(ctx.ui.window, pres, eff_panel_w);
        }

        let force_rebuild = self.force_inspector_rebuild;
        self.force_inspector_rebuild = false;
        let tr = ctx.host.language.translate();

        let selected_post = if pres != InspectorPresentation::Closed {
            self.selected_post_id
                .and_then(|id| self.engine.get_by_id(id))
        } else {
            None
        };

        let Some(post) = selected_post else {
            if self.docked_inspector.take().is_some()
                && let Some(view) = &self.view
            {
                ctx.ui.window.clear_children(view.dock_slot_node());
            }
            if let Some(modal) = self.modal_inspector.take() {
                modal.close(ctx.ui.window);
            }
            return;
        };

        let parts = post_display_parts(&post.raw);
        let author_profile = self.engine.profile(post.author_user_id);
        let reposter_profile = post.reposter_user_id.and_then(|id| self.engine.profile(id));
        let quoted_author_profile = parts
            .quoted_content
            .and_then(|q| self.engine.profile(q.x_user_id));
        let media_items = post_lightbox_media(&post.raw);

        if let Some(store) = ctx.host.service::<dyn MediaStore>() {
            if let Some(prof) = author_profile
                && !prof.avatar_url.trim().is_empty()
                && !is_blocked_media_url(prof.avatar_url.as_str())
            {
                self.media
                    .request(MediaTier::Avatar, prof.avatar_url.as_str(), &store);
            }
            for item in &media_items {
                if !item.preview_url.trim().is_empty()
                    && !is_blocked_media_url(item.preview_url.as_str())
                {
                    self.media
                        .request(MediaTier::Thumbnail, item.preview_url.as_str(), &store);
                }
            }
        }

        let raw_tr_state = self.translations.peek_state(post.canonical_id, self.locale);
        let tr_state = if self.translation_status.is_loading()
            && self.deferred_manual_ids.contains(&post.canonical_id)
            && matches!(
                raw_tr_state,
                TranslationEntryRef::Idle | TranslationEntryRef::Failed(_)
            ) {
            TranslationEntryRef::Pending
        } else {
            raw_tr_state
        };
        let show_translated = !self.translations.is_showing_original(post.canonical_id);
        let post_ts = post.raw.content.timestamp_ms;
        let time_hms = format_hms_local(post_ts, self.zone);
        let time_date = format_iso_date_local(post_ts, self.zone);
        let time_full_tooltip = format_full_timestamp(post_ts, self.zone);
        let post_url = self
            .post_url_for(post.canonical_id)
            .unwrap_or_else(|| post_x_url("", post.canonical_id));
        let model_missing = !self.translation_status.is_ready()
            && !self.translation_status.is_loading()
            && !self.translation_status.can_auto_load()
            && (self.manual_translation_ids.contains(&post.canonical_id)
                || !matches!(tr_state, TranslationEntryRef::Idle));

        let data = InspectorRenderData {
            post,
            author_profile,
            reposter_profile,
            quoted_author_profile,
            time_hms,
            time_date,
            time_full_tooltip,
            post_url,
            is_starred: self.engine.is_post_starred_account(post, &self.config),
            tr_state,
            show_translated,
            is_modal: pres == InspectorPresentation::Modal,
            search_needle_lower: self.search_needle_lower.as_str(),
            highlight_keywords: &self.config.filter.highlight_keywords,
            media_items,
            model_missing,
            locale: self.locale,
        };

        let emit_base = Rc::clone(&self.emit_action);
        let emit_insp: Rc<dyn Fn(InspectorAction)> =
            Rc::new(move |act| emit_base(XFeedUiAction::Inspector(act)));

        match pres {
            InspectorPresentation::Docked => {
                if let Some(modal) = self.modal_inspector.take() {
                    modal.close(ctx.ui.window);
                }
                let Some(dock_slot) = self.view.as_ref().map(XFeedViewDom::dock_slot_node) else {
                    return;
                };
                if force_rebuild && self.docked_inspector.is_some() {
                    ctx.ui.window.clear_children(dock_slot);
                    self.docked_inspector = None;
                }
                if self.docked_inspector.is_none() {
                    bump_counter(|c| c.inspector_rebuilds += 1);
                    let mut ui = UiContext::new(ctx.ui.window, Arc::clone(&ctx.ui.theme));
                    self.docked_inspector = Some(XFeedInspectorBodyDom::mount(
                        &mut ui, dock_slot, tr, false, &emit_insp,
                    ));
                }
                if let Some(body) = &mut self.docked_inspector {
                    body.sync(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        tr,
                        &data,
                        &self.media,
                        &self.market,
                    );
                }
            }
            InspectorPresentation::Modal => {
                if self.docked_inspector.take().is_some()
                    && let Some(view) = &self.view
                {
                    ctx.ui.window.clear_children(view.dock_slot_node());
                }
                if force_rebuild && let Some(modal) = self.modal_inspector.take() {
                    modal.close(ctx.ui.window);
                }
                if self.modal_inspector.is_none() {
                    bump_counter(|c| c.inspector_rebuilds += 1);
                    let mut ui = UiContext::new(ctx.ui.window, Arc::clone(&ctx.ui.theme));
                    self.modal_inspector = Some(XFeedModalInspectorDom::mount(
                        &mut ui,
                        tr,
                        &emit_insp,
                        || {},
                    ));
                }
                if let Some(modal) = &mut self.modal_inspector {
                    modal.sync(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        tr,
                        &data,
                        &self.media,
                        &self.market,
                    );
                }
            }
            InspectorPresentation::Closed => {}
        }
    }

    fn sync_lightbox(&mut self, ctx: &mut WidgetContext<'_>) {
        let tr = ctx.host.language.translate();
        let Some(state) = &self.lightbox_state else {
            if let Some(lb) = self.lightbox_dom.take() {
                lb.close(ctx.ui.window);
            }
            return;
        };
        if self.lightbox_dom.is_none() {
            let emit_base = Rc::clone(&self.emit_action);
            let emit_lb: Rc<dyn Fn(LightboxAction)> =
                Rc::new(move |act| emit_base(XFeedUiAction::Lightbox(act)));
            let mut ui = UiContext::new(ctx.ui.window, Arc::clone(&ctx.ui.theme));
            self.lightbox_dom = Some(XFeedLightboxDom::mount(
                &mut ui,
                tr,
                state,
                &self.media,
                &emit_lb,
                || {},
            ));
        } else if let Some(lb) = &mut self.lightbox_dom {
            lb.sync(ctx.ui.window, &ctx.ui.theme, tr, state, &self.media);
        }
    }

    fn sync_accounts_modal(&mut self, ctx: &mut WidgetContext<'_>) {
        if !self.accounts_state.open {
            if let Some(acc) = self.accounts_modal_dom.take() {
                acc.close(ctx.ui.window);
            }
            return;
        }
        if let Some(store) = ctx.host.service::<dyn MediaStore>() {
            for row in &self.accounts_state.rows {
                if let Some(prof) = &row.profile
                    && !prof.avatar_url.trim().is_empty()
                    && !is_blocked_media_url(prof.avatar_url.as_str())
                {
                    self.media
                        .request(MediaTier::Avatar, prof.avatar_url.as_str(), &store);
                }
            }
            if let AccountsResolveState::Resolved(prof) = &self.accounts_state.resolve_state
                && !prof.avatar_url.trim().is_empty()
                && !is_blocked_media_url(prof.avatar_url.as_str())
            {
                self.media
                    .request(MediaTier::Avatar, prof.avatar_url.as_str(), &store);
            }
        }
        let tr = ctx.host.language.translate();
        let sync_ctx = AccountsModalSyncCtx {
            theme: &ctx.ui.theme,
            tr,
            state: &self.accounts_state,
            media: &self.media,
            locale: self.locale,
            theme_rev: self.theme_rev,
        };
        if self.accounts_modal_dom.is_none() {
            let emit_base = Rc::clone(&self.emit_action);
            let emit_acc: Rc<dyn Fn(AccountsModalAction)> =
                Rc::new(move |act| emit_base(XFeedUiAction::AccountsModal(act)));
            let mut ui = UiContext::new(ctx.ui.window, Arc::clone(&ctx.ui.theme));
            self.accounts_modal_dom = Some(XFeedAccountsModalDom::mount(
                &mut ui,
                &sync_ctx,
                &emit_acc,
                || {},
            ));
        } else if let Some(acc) = &mut self.accounts_modal_dom {
            acc.sync(ctx.ui.window, &sync_ctx);
        }
    }

    fn current_empty_kind(&self) -> Option<EmptyViewKind> {
        if self.active_account_id.is_none() {
            return Some(EmptyViewKind::LoggedOut);
        }
        if self.entitled == Some(false)
            || matches!(self.last_error, Some(XFeedError::EntitlementRequired))
        {
            return Some(EmptyViewKind::Unentitled);
        }
        if self.engine.posts.is_empty() {
            if self.last_error.is_some() {
                return Some(EmptyViewKind::Error);
            }
            if self.selections_loaded && self.engine.selections.is_empty() {
                return Some(EmptyViewKind::NoAccounts);
            }
            if self.backfill_loaded || self.selections_loaded {
                return Some(EmptyViewKind::WaitingForPosts);
            }
            return Some(EmptyViewKind::Loading);
        }
        if self.engine.rows.is_empty() {
            return Some(EmptyViewKind::NoFilteredMatches);
        }
        None
    }

    fn current_status(&self, ctx: &WidgetContext<'_>) -> (WidgetStatusState, bool) {
        if self.active_account_id.is_none() {
            return (
                WidgetStatusState::Waiting(NoticeSpec::new(LocalizedText::key(
                    "widget.x_feed.logged_out",
                ))),
                true,
            );
        }
        if self.entitled == Some(false)
            || matches!(self.last_error, Some(XFeedError::EntitlementRequired))
        {
            return (
                WidgetStatusState::Waiting(NoticeSpec::new(LocalizedText::key(
                    "widget.x_feed.unentitled_title",
                ))),
                true,
            );
        }
        if let Some(err) = &self.last_error {
            return (
                WidgetStatusState::Failed(err.to_failure_spec(&ctx.host.language)),
                true,
            );
        }
        if !self.engine.posts.is_empty() || self.backfill_loaded || self.selections_loaded {
            return (WidgetStatusState::Ready, true);
        }
        (WidgetStatusState::Connecting, true)
    }

    fn sync_market_and_media(&mut self, ctx: &WidgetContext<'_>, now_ms: i64) -> bool {
        let mut changed = false;

        let catalog = ctx.host.service::<dyn CatalogReader>();
        let market_src = ctx.host.service::<dyn MarketDataSource>();
        if self.market.sync_catalog(
            catalog.as_deref(),
            ctx.host.venue_states.as_ref(),
            &self.config.market,
        ) {
            changed = true;
            let entities_changed = self
                .engine
                .refresh_entities_if_needed(self.market.catalog_index());
            self.toolbar_dirty = true;
            self.popover_dirty = true;
            self.feed_dirty = true;
            self.market_subs_dirty = true;
            if self.presentation != InspectorPresentation::Closed {
                self.inspector_dirty = true;
            }
            if entities_changed {
                self.projection_dirty = true;
            }
        }

        let market_delta = self.market.poll(market_src.as_ref(), now_ms);
        if market_delta.quotes_changed || market_delta.sparklines_changed {
            changed = true;
            self.feed_dirty = true;
            if self.presentation != InspectorPresentation::Closed {
                self.inspector_dirty = true;
            }
        }

        let media_events = self.media.poll();
        if !media_events.is_empty() {
            changed = true;
            self.feed_dirty = true;
            if self.presentation != InspectorPresentation::Closed {
                self.inspector_dirty = true;
            }
            if self.lightbox_state.is_some() {
                self.lightbox_dirty = true;
            }
            if self.accounts_state.open {
                self.accounts_modal_dirty = true;
            }
        }

        changed
    }

    fn dispatch_pending_media_requests(&mut self, ctx: &WidgetContext<'_>) {
        let Some(store) = ctx.host.service::<dyn MediaStore>() else {
            return;
        };
        if let Some(view) = &mut self.view {
            for (tier, url) in view.drain_media_requests() {
                self.media.request(tier, url.as_str(), &store);
            }
        }
    }

    fn sync_visible_market_subscriptions(&mut self, ctx: &WidgetContext<'_>, now_ms: i64) {
        let market_src = ctx.host.service::<dyn MarketDataSource>();
        let mut listings: Vec<ListingKey> = self
            .view
            .as_ref()
            .map(|v| v.visible_listings().to_vec())
            .unwrap_or_default();
        if self.presentation != InspectorPresentation::Closed
            && let Some(pid) = self.selected_post_id
            && let Some(post) = self.engine.get_by_id(pid)
        {
            if let Some(primary) = &post.entities.primary_ticker
                && !listings.contains(&primary.listing_key)
            {
                listings.push(primary.listing_key.clone());
            }
            for entity in &post.entities.chips {
                if let PostEntity::SpotTicker(t) = entity
                    && !listings.contains(&t.listing_key)
                {
                    listings.push(t.listing_key.clone());
                }
            }
        }
        self.market
            .sync_visible_listings(&listings, market_src.as_ref(), now_ms);
    }
}

impl Widget for XFeedWidget {
    type Config = XFeedConfig;
    type Warm = XFeedWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.x_feed"),
        "widget.names.x_feed",
        WidgetCategory::Intelligence,
        IconName::BrandX,
        XFeedConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.x_feed")
    .with_instrument_role(InstrumentRole::PublishOnly(
        InstrumentCapabilitySpec::new(CapabilityId::Tickers)
            .with_kind_filter(InstrumentKindFilter::SpotOnly),
    ))
    .with_min_size(280.0, 220.0)
    .with_sound_cues(X_FEED_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        config.normalize();
        let zone = ctx.host.current_time_zone(ctx.reactive);
        let locale = ctx.host.language.current();
        let market_scheme = ctx.ui.theme.config.market_scheme;
        let active_account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let runtime = ctx.host.runtime.clone();
        let dispatcher = ctx.host.dispatcher.clone();
        let raw_scale = ctx.ui.window.scale().value();
        let initial_scale = if raw_scale.is_finite() {
            raw_scale.max(0.5)
        } else {
            1.0
        };
        let last_scale_milli = (initial_scale * 1000.0).round() as u32;

        let pending_actions = Rc::new(RefCell::new(Vec::new()));
        let actions_cb = Rc::clone(&pending_actions);
        let wake_cb = dispatcher.clone();
        let emit_action: Rc<dyn Fn(XFeedUiAction)> = Rc::new(move |act| {
            actions_cb.borrow_mut().push(act);
            wake_cb.wake();
        });

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            config,
            engine: XFeedEngine::new(),
            service: XFeedService::new(runtime.clone(), dispatcher.clone()),
            market: MarketFeedController::new(runtime.clone(), dispatcher.clone()),
            media: MediaController::new(runtime, dispatcher),
            sparklines: SparklineCache::new(),
            alerts: XFeedAlertEngine::new(),
            sound_throttle: XFeedSoundThrottle::new(),
            flash_tracker: XFeedFlashTracker::new(),
            translations: XFeedTranslationController::new(),
            clock: Arc::new(SystemXFeedClock),
            zone,
            locale,
            market_scheme,
            search_query: SmolStr::default(),
            search_needle_lower: SmolStr::default(),
            author_focus: None,
            selected_post_id: None,
            presentation: InspectorPresentation::Closed,
            scroll_y: 0.0,
            active_account_id: active_account_id.clone(),
            last_account_gen,
            entitled: None,
            selections_loaded: false,
            selections_in_flight: false,
            backfill_loaded: false,
            last_error: None,
            translation_status: LocalTranslationStatus::Unavailable,
            manual_translation_ids: AHashSet::new(),
            deferred_manual_ids: AHashSet::new(),
            active_auto_batch_ids: Vec::new(),
            last_auto_tr_range: None,
            auto_tr_dirty: true,
            scratch_visible_set: AHashSet::new(),
            pending_live_unseen: None,
            had_active_flash: false,
            pending_warm_dock_open: false,
            lightbox_state: None,
            accounts_state: AccountsModalState::default(),
            last_panel_width: 0.0,
            last_feed_width: 0.0,
            last_viewport_height: 0.0,
            last_scale_milli,
            last_toolbar_narrow: false,
            theme_rev: 1,
            projection_dirty: true,
            toolbar_dirty: true,
            feed_dirty: true,
            inspector_dirty: true,
            force_inspector_rebuild: false,
            popover_dirty: false,
            lightbox_dirty: false,
            accounts_modal_dirty: false,
            status_dirty: true,
            market_subs_dirty: true,
            pending_actions,
            emit_action,
            view: None,
            toolbar: None,
            docked_inspector: None,
            modal_inspector: None,
            lightbox_dom: None,
            accounts_modal_dom: None,
        };

        widget.resolve_clock(ctx);

        let catalog = ctx.host.service::<dyn CatalogReader>();
        let _ = widget.market.sync_catalog(
            catalog.as_deref(),
            ctx.host.venue_states.as_ref(),
            &widget.config.market,
        );

        if let Some(warm) = init.warm
            && warm.account_id == active_account_id
            && active_account_id.is_some()
        {
            if !warm.selections.is_empty() {
                widget.engine.set_selections(warm.selections);
                widget.selections_loaded = true;
            }
            for prof in warm.profiles {
                widget.engine.upsert_profile(prof);
            }
            if !warm.posts.is_empty() {
                let outcome = widget.engine.ingest_posts(
                    warm.posts,
                    Vec::new(),
                    widget.zone,
                    widget.market.catalog_index(),
                );
                widget
                    .alerts
                    .seed_baseline(outcome.inserted_post_ids.iter().copied());
                widget.backfill_loaded = true;
            }
            widget.scroll_y = if warm.scroll_y.is_finite() {
                warm.scroll_y.max(0.0)
            } else {
                0.0
            };
            widget.selected_post_id = warm.selected_post_id;
            widget.author_focus = warm.author_focus;
            widget.search_needle_lower = normalize_search_lower(warm.search_query.as_str());
            widget.search_query = warm.search_query;
            widget.pending_warm_dock_open =
                warm.inspector_open && widget.selected_post_id.is_some();
            if !warm.translations.is_empty() || !warm.show_original_ids.is_empty() {
                widget
                    .translations
                    .restore_warm(warm.translations, warm.show_original_ids);
            }
        }

        let emit_for_view = Rc::clone(&widget.emit_action);
        let view = XFeedViewDom::mount(&mut ctx.ui, init.body_slot, locale, move |act| {
            emit_for_view(act);
        });
        let panel_w = view.panel_width(ctx.ui.window);
        let (feed_w, vp_h) = view.rows_viewport_size(ctx.ui.window);
        widget.last_panel_width = panel_w;
        widget.last_feed_width = feed_w;
        widget.last_viewport_height = vp_h;
        widget.last_toolbar_narrow = is_toolbar_narrow(panel_w);

        let tb_state = widget.build_toolbar_state(panel_w);
        let tr = ctx.host.language.translate();
        let theme_arc = Arc::clone(&ctx.ui.theme);
        let tb_ctx = ToolbarSyncCtx {
            theme: &theme_arc,
            tr,
            config: &widget.config,
            state: &tb_state,
            locale,
            theme_rev: widget.theme_rev,
        };
        bump_counter(|c| c.toolbar_rebuilds += 1);
        let toolbar = XFeedToolbarDom::mount(
            &mut ctx.ui,
            view.toolbar_slot(),
            &tb_ctx,
            &widget.emit_action,
        );

        if widget.pending_warm_dock_open && panel_w > 1.0 {
            widget.pending_warm_dock_open = false;
            if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX && widget.selected_post_id.is_some() {
                widget.presentation = InspectorPresentation::Docked;
            }
        }

        widget.view = Some(view);
        widget.toolbar = Some(toolbar);
        widget.start_backend_streams(ctx);
        widget
    }

    fn referenced_venues(&self) -> VenueMask {
        VenueMask::EMPTY
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();

        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let current_account = ctx.host.account.current();
            if current_account != self.active_account_id {
                self.active_account_id = current_account;
                self.purge_for_account_change(ctx);
            }
        }

        let next_zone = ctx.host.current_time_zone(ctx.reactive);
        if next_zone != self.zone {
            self.zone = next_zone;
            self.engine.regroup_timezone(next_zone);
            self.projection_dirty = true;
            self.feed_dirty = true;
            if self.presentation != InspectorPresentation::Closed {
                self.inspector_dirty = true;
            }
        }

        let next_scheme = ctx.ui.theme.config.market_scheme;
        if next_scheme != self.market_scheme {
            self.market_scheme = next_scheme;
            self.theme_rev = self.theme_rev.wrapping_add(1).max(1);
            if let Some(view) = &mut self.view {
                view.refresh_theme_and_locale(ctx.ui.window, &ctx.ui.theme, self.locale);
                view.invalidate_slot_bindings();
            }
            self.feed_dirty = true;
            if self.presentation != InspectorPresentation::Closed {
                self.inspector_dirty = true;
            }
        }

        let drained_streams = self.drain_streams(ctx, now_ms);
        let prev_presentation = self.presentation;
        let processed_ui = self.process_ui_actions(ctx);
        let market_media_changed = self.sync_market_and_media(ctx, now_ms.as_i64());

        let (panel_w, actual_feed_w, vp_h) = self.view.as_ref().map_or(
            (
                self.last_panel_width,
                self.last_feed_width,
                self.last_viewport_height,
            ),
            |v| {
                let pw = v.panel_width(ctx.ui.window);
                let (fw, vh) = v.rows_viewport_size(ctx.ui.window);
                (pw, fw, vh)
            },
        );

        if self.pending_warm_dock_open && panel_w > 1.0 {
            self.pending_warm_dock_open = false;
            if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX && self.selected_post_id.is_some() {
                self.presentation = InspectorPresentation::Docked;
                self.projection_dirty = true;
                self.inspector_dirty = true;
            }
        }

        if panel_w > 1.0 && panel_w < INSPECTOR_DOCK_BREAKPOINT_PX {
            if self.presentation == InspectorPresentation::Docked {
                self.presentation = InspectorPresentation::Closed;
                self.selected_post_id = None;
                self.projection_dirty = true;
                self.inspector_dirty = true;
                self.feed_dirty = true;
            }
        } else if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX
            && self.presentation == InspectorPresentation::Modal
        {
            self.presentation = InspectorPresentation::Docked;
            self.projection_dirty = true;
            self.inspector_dirty = true;
        }

        let presentation_changed = self.presentation != prev_presentation;
        if panel_w > 1.0 && quantize_width_px(panel_w) != quantize_width_px(self.last_panel_width) {
            self.last_panel_width = panel_w;
            let now_narrow = is_toolbar_narrow(panel_w);
            if now_narrow != self.last_toolbar_narrow {
                self.last_toolbar_narrow = now_narrow;
                self.toolbar_dirty = true;
            }
            self.projection_dirty = true;
            if self.presentation != InspectorPresentation::Closed {
                self.inspector_dirty = true;
            }
            if let Some(lb) = &self.lightbox_dom {
                lb.sync_viewport_bounds(ctx.ui.window);
            }
            if let Some(acc) = &self.accounts_modal_dom {
                acc.sync_viewport_bounds(ctx.ui.window);
            }
        }
        if !presentation_changed
            && actual_feed_w > 1.0
            && quantize_width_px(actual_feed_w) != quantize_width_px(self.last_feed_width)
        {
            self.last_feed_width = actual_feed_w;
            self.projection_dirty = true;
        }
        if vp_h > 1.0 && (vp_h - self.last_viewport_height).abs() > 0.5 {
            self.last_viewport_height = vp_h;
            self.feed_dirty = true;
            if let Some(lb) = &self.lightbox_dom {
                lb.sync_viewport_bounds(ctx.ui.window);
            }
            if let Some(acc) = &self.accounts_modal_dom {
                acc.sync_viewport_bounds(ctx.ui.window);
            }
        }

        let raw_scale = ctx.ui.window.scale().value();
        let cur_scale = if raw_scale.is_finite() {
            raw_scale.max(0.5)
        } else {
            1.0
        };
        let scale_milli = (cur_scale * 1000.0).round() as u32;
        if scale_milli != self.last_scale_milli {
            self.last_scale_milli = scale_milli;
            self.engine.clear_exact_heights();
            self.projection_dirty = true;
            self.feed_dirty = true;
            if let Some(view) = &mut self.view {
                view.mark_window_dirty();
            }
        }

        let flash_active = self.flash_tracker.has_active(now_s, reduce_motion);
        if !flash_active && self.had_active_flash {
            self.feed_dirty = true;
        }
        self.had_active_flash = flash_active;

        if !drained_streams
            && !processed_ui
            && !market_media_changed
            && !presentation_changed
            && !self.projection_dirty
            && !self.toolbar_dirty
            && !self.feed_dirty
            && !self.inspector_dirty
            && !self.popover_dirty
            && !self.lightbox_dirty
            && !self.accounts_modal_dirty
            && !self.status_dirty
        {
            return;
        }

        if self.status_dirty {
            let (status, has_content) = self.current_status(ctx);
            ctx.set_status(status, has_content);
            self.status_dirty = false;
        }

        let mut shaped_this_frame = false;
        if self.projection_dirty {
            self.apply_projection_rebuild(ctx, presentation_changed);
            shaped_this_frame = true;
        }

        self.schedule_translations(ctx);

        if self.toolbar_dirty || self.popover_dirty {
            let eff_panel_w = self.effective_panel_w(ctx.ui.window);
            let tb_state = self.build_toolbar_state(eff_panel_w);
            let tr = ctx.host.language.translate();
            let tb_ctx = ToolbarSyncCtx {
                theme: &ctx.ui.theme,
                tr,
                config: &self.config,
                state: &tb_state,
                locale: self.locale,
                theme_rev: self.theme_rev,
            };
            if let Some(tb) = &mut self.toolbar {
                if self.toolbar_dirty {
                    tb.sync(ctx.ui.window, &tb_ctx);
                } else {
                    tb.sync_popover(ctx.ui.window, &tb_ctx);
                }
            }
            self.toolbar_dirty = false;
            self.popover_dirty = false;
        }

        if self.inspector_dirty {
            self.sync_inspector(ctx);
            self.inspector_dirty = false;
        }

        if self.lightbox_dirty {
            self.sync_lightbox(ctx);
            self.lightbox_dirty = false;
        }

        if self.accounts_modal_dirty {
            self.sync_accounts_modal(ctx);
            self.accounts_modal_dirty = false;
        }

        if self.feed_dirty {
            let empty_kind = self.current_empty_kind();
            let feed_w = self.effective_feed_w(ctx.ui.window, presentation_changed);
            let vp_h = self.effective_vp_h(ctx.ui.window);
            let tr = ctx.host.language.translate();
            let mut recomputed = false;

            if let Some(view) = &mut self.view {
                let probe_args = FeedSyncArgs {
                    theme: &ctx.ui.theme,
                    locale: self.locale,
                    tr,
                    engine: &self.engine,
                    config: &self.config,
                    market: &self.market,
                    media: &self.media,
                    translation: &self.translations,
                    selected_post_id: self.selected_post_id,
                    search_needle_lower: self.search_needle_lower.as_str(),
                    scroll_y: self.scroll_y,
                    feed_w,
                    vp_h,
                    now_ms,
                    tz_offset: self.zone,
                    empty_kind,
                    unseen_above_count: self.engine.unseen_above_count,
                    unseen_starred_count: self.engine.unseen_starred_count,
                };
                recomputed = view.needs_window_recompute(&probe_args);
                if !shaped_this_frame && recomputed {
                    let shape_args = ShapeReconcileArgs {
                        config: &self.config,
                        translation: &self.translations,
                        theme: &ctx.ui.theme,
                        locale: self.locale,
                        feed_w,
                        vp_h,
                        scale: ctx.ui.window.scale().value(),
                    };
                    view.shape_visible_and_reconcile(
                        &mut self.engine,
                        &shape_args,
                        &mut self.scroll_y,
                    );
                }

                let sync_args = FeedSyncArgs {
                    theme: &ctx.ui.theme,
                    locale: self.locale,
                    tr,
                    engine: &self.engine,
                    config: &self.config,
                    market: &self.market,
                    media: &self.media,
                    translation: &self.translations,
                    selected_post_id: self.selected_post_id,
                    search_needle_lower: self.search_needle_lower.as_str(),
                    scroll_y: self.scroll_y,
                    feed_w,
                    vp_h,
                    now_ms,
                    tz_offset: self.zone,
                    empty_kind,
                    unseen_above_count: self.engine.unseen_above_count,
                    unseen_starred_count: self.engine.unseen_starred_count,
                };
                view.sync_feed_view(
                    ctx.ui.window,
                    &sync_args,
                    &mut self.flash_tracker,
                    &mut self.sparklines,
                );
            }

            if recomputed {
                self.dispatch_pending_media_requests(ctx);
                self.market_subs_dirty = true;
            }
            self.feed_dirty = false;
        }

        if self.market_subs_dirty {
            self.sync_visible_market_subscriptions(ctx, now_ms.as_i64());
            self.market_subs_dirty = false;
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if (self.entitled == Some(false)
            || matches!(self.last_error, Some(XFeedError::EntitlementRequired)))
            && let Some(source) = ctx.host.service::<dyn KytrixDataSource>()
        {
            ctx.host.open_url(source.account_portal_url());
            return;
        }
        self.last_error = None;
        self.selections_in_flight = false;
        self.service.stop_x_stream();
        self.status_dirty = true;
        self.feed_dirty = true;
        self.start_backend_streams(ctx);
        if self.entitled != Some(false)
            && self.active_account_id.is_some()
            && !self.selections_in_flight
            && let Some(source) = ctx.host.service::<dyn KytrixDataSource>()
        {
            self.request_selections(source);
        }
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let next_zone = ctx.host.current_time_zone(ctx.reactive);
        let next_locale = ctx.host.language.current();
        self.market_scheme = ctx.ui.theme.config.market_scheme;
        self.theme_rev = self.theme_rev.wrapping_add(1).max(1);

        if next_zone != self.zone {
            self.zone = next_zone;
            self.engine.regroup_timezone(next_zone);
            self.projection_dirty = true;
        }
        let locale_changed = next_locale != self.locale;
        if locale_changed {
            self.locale = next_locale;
            self.service.cancel_translation_batch();
            self.active_auto_batch_ids.clear();
            self.translations.invalidate_generation();
            self.auto_tr_dirty = true;
            self.projection_dirty = true;
        }

        if let Some(view) = &mut self.view {
            if view.refresh_theme_and_locale(ctx.ui.window, &ctx.ui.theme, self.locale) {
                self.projection_dirty = true;
            }
            view.invalidate_slot_bindings();
            view.close_context_menu(ctx.ui.window);
        }

        let panel_w = self.effective_panel_w(ctx.ui.window);
        let tb_state = self.build_toolbar_state(panel_w);
        let tr = ctx.host.language.translate();
        let tb_ctx = ToolbarSyncCtx {
            theme: &ctx.ui.theme,
            tr,
            config: &self.config,
            state: &tb_state,
            locale: self.locale,
            theme_rev: self.theme_rev,
        };
        if let Some(tb) = &mut self.toolbar {
            bump_counter(|c| c.toolbar_rebuilds += 1);
            tb.rebuild_for_theme_or_locale(ctx.ui.window, &tb_ctx);
        }

        if let Some(insp) = &self.docked_inspector {
            insp.sync_theme(ctx.ui.window, &ctx.ui.theme);
        }
        if let Some(modal) = &self.modal_inspector {
            modal.sync_theme(ctx.ui.window, &ctx.ui.theme);
        }
        if locale_changed {
            if let Some(lb) = self.lightbox_dom.take() {
                lb.close(ctx.ui.window);
            }
            if let Some(acc) = self.accounts_modal_dom.take() {
                acc.close(ctx.ui.window);
            }
        } else {
            if let Some(lb) = &self.lightbox_dom {
                lb.sync_theme(ctx.ui.window, &ctx.ui.theme);
            }
            if let Some(acc) = &self.accounts_modal_dom {
                acc.sync_theme(ctx.ui.window, &ctx.ui.theme);
            }
        }

        self.toolbar_dirty = true;
        self.feed_dirty = true;
        self.inspector_dirty = true;
        self.force_inspector_rebuild = true;
        self.popover_dirty = true;
        if self.lightbox_state.is_some() {
            self.lightbox_dirty = true;
        }
        if self.accounts_state.open {
            self.accounts_modal_dirty = true;
        }
        self.status_dirty = true;
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.active_account_id.clone()?;
        if self.engine.posts.is_empty() && self.engine.selections.is_empty() {
            return None;
        }
        let posts: Vec<XPost> = self
            .engine
            .posts
            .iter()
            .take(MAX_WARM_POSTS)
            .map(|p| p.raw.clone())
            .collect();
        let profiles: Vec<XUserProfile> = self.engine.profiles.values().cloned().collect();
        let (translations, show_original_ids) = self.translations.export_warm();
        Some(XFeedWarm {
            account_id: Some(account_id),
            selections: self.engine.selections.clone(),
            profiles,
            posts,
            scroll_y: self.scroll_y,
            selected_post_id: self.selected_post_id,
            author_focus: self.author_focus,
            search_query: self.search_query.clone(),
            inspector_open: self.presentation != InspectorPresentation::Closed,
            translations,
            show_original_ids,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.close_all_overlays(ctx.ui.window);
        self.service.stop_all();
        self.market.stop_all();
        self.media.clear();
        self.docked_inspector = None;
        self.toolbar = None;
        self.view = None;
        ctx.ui.window.clear_children(self.header_slot);
        ctx.ui.window.clear_children(self.body_slot);
    }
}
