use std::{sync::Arc, time::Duration};

use ahash::AHashMap;
use data_core::download::{LocalTranslationService, LocalTranslationStatus};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{XFeedEvent, XSelectionStatus},
    error::{KytrixError, MutationOutcome},
    ports::{KytrixDataSource, MediaStore},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::feedback::{ToastItem, ToastTone},
    kit::icon::IconName,
    theme::Theme,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
};

use crate::{
    alerts::{AlertCandidate, AlertEngine},
    clock::{SystemXFeedClock, XFeedClock},
    config::{ContentFilterMask, FeedLayoutMode, MediaDisplayMode, TimeDisplayMode, XFeedConfig},
    dialog::{DialogAction, ManageAccountsDialog},
    engine::{
        CompiledFilter, DialogError, DialogNotice, DialogPage, RowHeightKey, RowHeightTable,
        SelectionData, VisibleMeasureArgs, XFeedEngine, XFeedError, XFeedWarm, is_safe_http_url,
        measure_row_height, retain_unnamed_hints, tweet_url,
    },
    flash::XFeedFlashTracker,
    lightbox::{LightboxAction, MediaLightbox},
    media::{MediaCache, MediaEntry, MediaTier, plausible_media_url},
    service::{
        EntitlementSnapshot, MediaUpdate, TimelineEvent, TranslationRequest, TranslationUpdate,
        XRpcOutput, XService,
    },
    sound::X_FEED_SOUND_CUES,
    translate::{TranslationCache, target_language_for_locale},
    view::{
        popovers::{HoverCardTarget, PopoverAction},
        root::{EmptyNoticeKind, ListSyncArgs, ViewAction, XFeedView},
        slot_pool::SlotAction,
        toolbar::ToolbarAction,
    },
};

pub const WIDGET_ID: WidgetId = WidgetId::new_static("kytrix.x_feed");
const FROZEN_SCROLL_EPSILON_PX: f32 = 2.0;

pub struct XFeedWidget {
    config: XFeedConfig,
    search_query: SmolStr,
    engine: XFeedEngine,
    filter: CompiledFilter,
    media_cache: MediaCache,
    translations: TranslationCache,
    alerts: AlertEngine,
    flash: XFeedFlashTracker,
    service: Option<XService>,
    source: Option<Arc<dyn KytrixDataSource>>,
    clock: Arc<dyn XFeedClock>,
    view: XFeedView,
    manage_dialog: Option<ManageAccountsDialog>,
    lightbox: Option<MediaLightbox>,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    selections: Option<SelectionData>,
    selections_rev: u64,
    username_hints: AHashMap<u64, SmolStr>,
    entitlements: Option<EntitlementSnapshot>,
    session_quota: Option<u32>,
    translator_availability: LocalTranslationStatus,
    paused: bool,
    subscribed: bool,
    error: Option<XFeedError>,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_measure_width: f32,
    last_vp_w: f32,
    last_vp_h: f32,
    last_body_w: f32,
    next_rel_tick_ms: Option<i64>,
    heights_dirty: bool,
    list_rebind_dirty: bool,
    status_dirty: bool,
    ui_dirty: bool,
}

impl XFeedWidget {
    pub const fn view(&self) -> &XFeedView {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut XFeedView {
        &mut self.view
    }

    pub const fn engine(&self) -> &XFeedEngine {
        &self.engine
    }

    pub const fn config_ref(&self) -> &XFeedConfig {
        &self.config
    }

    pub const fn manage_dialog(&self) -> Option<&ManageAccountsDialog> {
        self.manage_dialog.as_ref()
    }

    pub fn manage_dialog_mut(&mut self) -> Option<&mut ManageAccountsDialog> {
        self.manage_dialog.as_mut()
    }

    pub const fn lightbox(&self) -> Option<&MediaLightbox> {
        self.lightbox.as_ref()
    }

    pub fn lightbox_mut(&mut self) -> Option<&mut MediaLightbox> {
        self.lightbox.as_mut()
    }

    pub const fn selections(&self) -> Option<&SelectionData> {
        self.selections.as_ref()
    }

    pub const fn entitlements(&self) -> Option<&EntitlementSnapshot> {
        self.entitlements.as_ref()
    }

    pub const fn paused(&self) -> bool {
        self.paused
    }

    pub fn is_frozen(&self) -> bool {
        self.paused || self.view.scroll_y() > FROZEN_SCROLL_EPSILON_PX
    }

    pub const fn media_cache(&self) -> &MediaCache {
        &self.media_cache
    }

    pub const fn translations(&self) -> &TranslationCache {
        &self.translations
    }

    pub const fn alerts(&self) -> &AlertEngine {
        &self.alerts
    }

    pub const fn flash(&self) -> &XFeedFlashTracker {
        &self.flash
    }

    pub fn search_query(&self) -> &str {
        self.search_query.as_str()
    }

    pub fn is_relative_clock_active(&mut self) -> bool {
        self.service
            .as_mut()
            .is_some_and(XService::is_relative_clock_active)
    }

    fn selection_status_for_user(&self, x_user_id: u64) -> Option<XSelectionStatus> {
        self.selections.as_ref()?.status_for_user(x_user_id)
    }

    fn bump_selections_rev(&mut self) {
        self.selections_rev = self.selections_rev.wrapping_add(1).max(1);
        self.ui_dirty = true;
    }

    fn sync_relative_clock_schedule(&mut self, now_ms: i64) {
        if self.config.time_display != TimeDisplayMode::Relative || self.engine.visible_is_empty() {
            self.next_rel_tick_ms = None;
            if let Some(svc) = self.service.as_mut() {
                svc.schedule_relative_clock(None);
            }
            return;
        }
        let next_ms = self.view.next_relative_tick_ms(&self.engine, now_ms);
        self.next_rel_tick_ms = next_ms;
        if let Some(svc) = self.service.as_mut() {
            let target = next_ms.map(|due_ms| {
                let wait_ms = due_ms.saturating_sub(now_ms).max(50) as u64;
                (due_ms, Duration::from_millis(wait_ms))
            });
            svc.schedule_relative_clock(target);
        }
    }

    fn close_transient_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(d) = self.manage_dialog.take() {
            d.close(ctx.ui.window);
        }
        if let Some(lb) = self.lightbox.take() {
            lb.close(ctx.ui.window);
        }
        let _ = self.view.dismiss_popovers(ctx.ui.window, &ctx.ui.theme);
        self.view
            .hover_card_mut()
            .hide(ctx.ui.window, &ctx.ui.theme);
        self.view.set_modal_open(false);
    }

    fn current_quota_limit(&self) -> u32 {
        self.session_quota
            .or_else(|| self.entitlements.map(|e| e.quota))
            .unwrap_or(0)
    }

    fn is_entitled(&self) -> bool {
        if let Some(ent) = self.entitlements {
            return ent.quota > 0;
        }
        if let Some(q) = self.session_quota {
            return q > 0;
        }
        !matches!(self.error, Some(ref e) if e.is_entitlement_required())
    }

    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.source.is_none() {
            self.source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(source) = &self.source
        {
            let media_store = ctx.host.service::<dyn MediaStore>();
            let mut svc = XService::new(
                Arc::clone(source),
                media_store,
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            );
            svc.set_translator(ctx.host.service::<dyn LocalTranslationService>());
            self.translator_availability = svc.current_translator_availability();
            self.service = Some(svc);
        }
        self.service.is_some()
    }

    fn sync_optional_services(&mut self, ctx: &WidgetContext<'_>) {
        if let Some(svc) = self.service.as_mut() {
            if let Some(ms) = ctx.host.service::<dyn MediaStore>() {
                svc.set_media_store(ms);
            }
            let tr = ctx.host.service::<dyn LocalTranslationService>();
            svc.set_translator(tr);
            self.translator_availability = svc.current_translator_availability();
            svc.start_translator_watch();
        }
    }

    fn clear_account_data(&mut self, ctx: &mut WidgetContext<'_>) {
        self.close_transient_ui(ctx);
        self.engine.clear();
        self.media_cache.clear();
        self.translations.clear();
        self.alerts.reset_all();
        self.flash.clear();
        self.selections = None;
        self.username_hints.clear();
        self.entitlements = None;
        self.session_quota = None;
        self.bump_selections_rev();
        self.subscribed = false;
        self.next_rel_tick_ms = None;
        self.view.set_scroll_y(0.0);
        self.view.set_selected_row_idx(None);
        self.heights_dirty = true;
        self.list_rebind_dirty = true;
        self.ui_dirty = true;
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>, keep_existing: bool) {
        if let Some(svc) = self.service.as_mut() {
            svc.stop_all();
        }
        self.error = None;
        self.subscribed = false;

        if self.account_id.is_none() {
            self.clear_account_data(ctx);
            self.status_dirty = true;
            return;
        }

        if !keep_existing {
            self.clear_account_data(ctx);
        }

        if !self.ensure_service(ctx) {
            self.error = Some(XFeedError::Unavailable);
            self.status_dirty = true;
            return;
        }
        self.sync_optional_services(ctx);

        let ent = if let Some(svc) = self.service.as_mut() {
            svc.start_entitlements_watch();
            svc.current_entitlements()
        } else {
            None
        };
        if let Some(snapshot) = ent {
            self.entitlements = Some(snapshot);
            if snapshot.quota == 0 {
                self.handle_entitlement_lost(ctx);
                return;
            }
        }

        if let Some(svc) = self.service.as_mut() {
            svc.fetch_selections();
            svc.start_timeline();
            if let Some(dialog) = self.manage_dialog.as_mut() {
                dialog.set_loading_selections(true);
            }
        }
        self.status_dirty = true;
    }

    fn handle_entitlement_lost(&mut self, ctx: &mut WidgetContext<'_>) {
        self.close_transient_ui(ctx);
        if let Some(svc) = self.service.as_mut() {
            svc.stop_timeline();
            svc.stop_media();
            svc.cancel_selections_fetch();
            svc.cancel_translations();
        }
        self.engine.clear();
        self.media_cache.clear();
        self.translations.clear();
        self.alerts.reset_all();
        self.flash.clear();
        self.selections = None;
        self.bump_selections_rev();
        self.subscribed = false;
        self.next_rel_tick_ms = None;
        self.error = Some(XFeedError::Service(KytrixError::EntitlementRequired));
        self.heights_dirty = true;
        self.list_rebind_dirty = true;
        self.status_dirty = true;
        self.ui_dirty = true;
    }

    fn recompute_heights(&mut self, ctx: &WidgetContext<'_>) {
        let (vp_w, _) = self.view.viewport_size(ctx.ui.window);
        let width = if vp_w > 0.0 { vp_w } else { 420.0 };
        self.last_measure_width = width;
        if self.view.scroll_y() <= FROZEN_SCROLL_EPSILON_PX && !self.engine.visible_rows.is_empty()
        {
            let prefix_end = self.engine.visible_rows.len().min(16);
            self.engine.height_table.ensure_exact_prefix(
                VisibleMeasureArgs {
                    rows: &self.engine.visible_rows,
                    posts: &self.engine.posts_by_id,
                    range: 0..prefix_end,
                    first_visible_row_idx: 0,
                    width,
                    layout_mode: self.config.layout_mode,
                    media_display: self.config.media_display,
                    translations: &self.translations,
                    theme: &ctx.ui.theme,
                },
                self.view.shaper_mut(),
            );
        }
        self.engine.height_table.rebuild_heights(
            &self.engine.visible_rows,
            &self.engine.posts_by_id,
            width,
            self.config.layout_mode,
            self.config.media_display,
            &self.translations,
            self.view.shaper_mut(),
            &ctx.ui.theme,
        );
        self.heights_dirty = false;
        self.list_rebind_dirty = true;
    }

    fn measure_visible_heights(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.engine.visible_rows.is_empty() {
            return false;
        }
        let (vp_w, vp_h) = self.view.viewport_size(ctx.ui.window);
        let width = if vp_w > 0.0 {
            vp_w
        } else if self.last_measure_width > 0.0 {
            self.last_measure_width
        } else {
            420.0
        };
        let eff_vp_h = if vp_h > 0.0 { vp_h } else { 600.0 };
        let scroll_y = self.view.scroll_y();
        let first_visible = self
            .engine
            .height_table
            .visible_range(scroll_y, eff_vp_h, 0)
            .start;
        let range = self
            .engine
            .height_table
            .visible_range(scroll_y, eff_vp_h, 4);
        let (scroll_delta, changed) = self.engine.height_table.measure_visible_range(
            VisibleMeasureArgs {
                rows: &self.engine.visible_rows,
                posts: &self.engine.posts_by_id,
                range,
                first_visible_row_idx: first_visible,
                width,
                layout_mode: self.config.layout_mode,
                media_display: self.config.media_display,
                translations: &self.translations,
                theme: &ctx.ui.theme,
            },
            self.view.shaper_mut(),
        );
        if scroll_delta.abs() > 0.01 && scroll_y > 0.0 {
            self.view.set_scroll_y((scroll_y + scroll_delta).max(0.0));
        }
        changed
    }

    fn request_active_media(&mut self) {
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        let mut vis_range = self.view.visible_range();
        if vis_range.is_empty() && !self.engine.visible_rows.is_empty() {
            vis_range = 0..self.engine.visible_rows.len().min(16);
        }
        let include_post_media = self.config.layout_mode == FeedLayoutMode::Card
            && self.config.media_display == MediaDisplayMode::Show;
        let media_cache = &mut self.media_cache;
        self.engine.for_each_visible_media_request(
            vis_range,
            4,
            self.config.layout_mode,
            include_post_media,
            |url, tier| {
                if media_cache.get(url).is_some() {
                    media_cache.touch(url);
                    return;
                }
                if plausible_media_url(url) {
                    let owned = SmolStr::new(url);
                    if svc.request_media_with_tier(owned.clone(), tier) {
                        media_cache.insert_with_tier(owned, MediaEntry::Loading, tier);
                    }
                }
            },
        );
        if let Some(dialog) = self.manage_dialog.as_ref() {
            for url in dialog.visible_avatar_urls(4) {
                if media_cache.get(url.as_str()).is_some() {
                    media_cache.touch(url.as_str());
                } else if plausible_media_url(url.as_str())
                    && svc.request_media_with_tier(url.clone(), MediaTier::Avatar)
                {
                    media_cache.insert_with_tier(url, MediaEntry::Loading, MediaTier::Avatar);
                }
            }
        }
        if let Some(lb) = self.lightbox.as_ref()
            && let Some(item) = lb.current_item()
            && plausible_media_url(item.preview_url.as_str())
        {
            let url = &item.preview_url;
            media_cache.touch(url.as_str());
            let missing = media_cache.get(url.as_str()).is_none();
            let needs_upgrade = media_cache
                .tier_of(url.as_str())
                .is_some_and(|cached_tier| cached_tier < MediaTier::LightboxFull);
            if (missing || needs_upgrade)
                && svc.request_media_with_tier(url.clone(), MediaTier::LightboxFull)
                && missing
            {
                media_cache.insert_with_tier(
                    url.clone(),
                    MediaEntry::Loading,
                    MediaTier::LightboxFull,
                );
            }
        }
        let _ = media_cache.take_evicted_resource_ids();
    }

    fn queue_auto_translations(&mut self) {
        if !self.config.auto_translate
            || self.translator_availability != LocalTranslationStatus::Ready
            || self.engine.visible_rows.is_empty()
        {
            return;
        }
        let target_lang = target_language_for_locale(self.last_language);
        let mut range = self.view.visible_range();
        if range.is_empty() {
            let eff_vp_h = if self.last_vp_h > 0.0 {
                self.last_vp_h
            } else {
                600.0
            };
            range = self
                .engine
                .height_table
                .visible_range(self.view.scroll_y(), eff_vp_h, 2);
            if range.is_empty() {
                range = 0..self.engine.visible_rows.len().min(16);
            }
        }
        let end = range.end.min(self.engine.visible_rows.len());
        let start = range.start.min(end);
        for idx in start..end {
            let tid = self.engine.visible_rows[idx].tweet_id;
            let Some(tweet) = self.engine.post(tid) else {
                continue;
            };
            if !tweet.needs_translation_for(target_lang) {
                continue;
            }
            let primary_post_id = tweet.primary_post_id;
            if self.translations.peek_current(primary_post_id).is_some() {
                continue;
            }
            let (displayed, _) = tweet.raw.displayed();
            let req = TranslationRequest {
                tweet_id: primary_post_id,
                target_lang: SmolStr::new_static(target_lang),
                main_text: displayed.text.text.to_string(),
                quote_text: displayed.quoted().map(|q| q.text.text.to_string()),
                manual: false,
            };
            if self
                .service
                .as_mut()
                .is_some_and(|svc| svc.request_translation(req))
            {
                self.translations.mark_loading(primary_post_id, target_lang);
            }
        }
    }

    fn request_manual_translation(&mut self, tweet_id: u64, theme: &Theme) {
        let Some(tweet) = self.engine.post(tweet_id).cloned() else {
            return;
        };
        let target_lang = target_language_for_locale(self.last_language);
        if let Some(entry) = self.translations.peek_current(tweet.primary_post_id)
            && matches!(
                entry.status,
                crate::translate::TranslationStatus::Ready { .. }
            )
        {
            self.translations.toggle_collapsed(tweet.primary_post_id);
            self.update_single_tweet_height_for_id(tweet.outer_post_id, theme);
            return;
        }
        let (displayed, _) = tweet.raw.displayed();
        let req = TranslationRequest {
            tweet_id: tweet.primary_post_id,
            target_lang: SmolStr::new_static(target_lang),
            main_text: displayed.text.text.to_string(),
            quote_text: displayed.quoted().map(|q| q.text.text.to_string()),
            manual: true,
        };
        if self
            .service
            .as_mut()
            .is_some_and(|svc| svc.request_translation(req))
        {
            self.translations
                .mark_loading(tweet.primary_post_id, target_lang);
            self.list_rebind_dirty = true;
        }
    }

    fn update_single_tweet_height_for_id(&mut self, outer_post_id: u64, theme: &Theme) {
        let Some(row_idx) = self
            .engine
            .visible_rows
            .iter()
            .position(|r| r.tweet_id == outer_post_id)
        else {
            return;
        };
        let is_priority = self.engine.visible_rows[row_idx].match_info.is_priority();
        let Some(tweet) = self.engine.post(outer_post_id) else {
            return;
        };
        let width = if self.last_measure_width > 0.0 {
            self.last_measure_width
        } else {
            420.0
        };
        let translation = self.translations.peek_current(tweet.primary_post_id);
        let new_h = measure_row_height(
            tweet,
            width,
            is_priority,
            self.config.layout_mode,
            self.config.media_display,
            translation,
            self.view.shaper_mut(),
            theme,
        );
        let key = RowHeightKey {
            tweet_id: tweet.outer_post_id,
            width_px: RowHeightTable::width_px(width),
            layout_mode: self.config.layout_mode,
            media_display: self.config.media_display,
            trans_rev: translation.map_or(0, |e| e.revision),
            content_rev: tweet.content_rev,
            is_priority,
        };
        let delta = self
            .engine
            .height_table
            .update_single_row_height_for_key(row_idx, new_h, key, None);
        if delta.abs() > 0.01 {
            let cur_scroll = self.view.scroll_y();
            let row_top = self
                .engine
                .height_table
                .row_offsets
                .get(row_idx)
                .copied()
                .unwrap_or(0.0);
            if row_top < cur_scroll && cur_scroll > 0.0 {
                self.view.set_scroll_y((cur_scroll + delta).max(0.0));
            }
        }
        self.list_rebind_dirty = true;
    }

    fn apply_translation_update(&mut self, upd: TranslationUpdate, ctx: &WidgetContext<'_>) {
        let (primary_id, changed) = match upd {
            TranslationUpdate::Started {
                tweet_id,
                target_lang,
            } => (
                tweet_id,
                self.translations
                    .mark_loading(tweet_id, target_lang.as_str()),
            ),
            TranslationUpdate::Ready {
                tweet_id,
                target_lang,
                main,
                quote,
            } => (
                tweet_id,
                self.translations
                    .finish_ready(tweet_id, target_lang.as_str(), main, quote),
            ),
            TranslationUpdate::Failed {
                tweet_id,
                target_lang,
                reason,
            } => (
                tweet_id,
                self.translations
                    .finish_failed(tweet_id, target_lang.as_str(), reason),
            ),
            TranslationUpdate::Dropped {
                tweet_id,
                target_lang,
            } => (
                tweet_id,
                self.translations
                    .clear_loading(tweet_id, target_lang.as_str()),
            ),
        };
        if !changed {
            return;
        }
        let matching_rows: Vec<usize> = self
            .engine
            .visible_rows
            .iter()
            .enumerate()
            .filter_map(|(idx, r)| {
                self.engine
                    .post(r.tweet_id)
                    .is_some_and(|t| t.primary_post_id == primary_id)
                    .then_some(idx)
            })
            .collect();
        let width = if self.last_measure_width > 0.0 {
            self.last_measure_width
        } else {
            420.0
        };
        for row_idx in matching_rows {
            let cur_scroll = self.view.scroll_y();
            let tid = self.engine.visible_rows[row_idx].tweet_id;
            let is_priority = self.engine.visible_rows[row_idx].match_info.is_priority();
            let Some(tweet) = self.engine.post(tid) else {
                continue;
            };
            let translation = self.translations.peek_current(tweet.primary_post_id);
            let new_h = measure_row_height(
                tweet,
                width,
                is_priority,
                self.config.layout_mode,
                self.config.media_display,
                translation,
                self.view.shaper_mut(),
                &ctx.ui.theme,
            );
            let row_top = self
                .engine
                .height_table
                .row_offsets
                .get(row_idx)
                .copied()
                .unwrap_or(0.0);
            let key = RowHeightKey {
                tweet_id: tweet.outer_post_id,
                width_px: RowHeightTable::width_px(width),
                layout_mode: self.config.layout_mode,
                media_display: self.config.media_display,
                trans_rev: translation.map_or(0, |e| e.revision),
                content_rev: tweet.content_rev,
                is_priority,
            };
            let delta = self
                .engine
                .height_table
                .update_single_row_height_for_key(row_idx, new_h, key, None);
            if delta.abs() > 0.01 && row_top < cur_scroll && cur_scroll > 0.0 {
                self.view.set_scroll_y((cur_scroll + delta).max(0.0));
            }
        }
        self.list_rebind_dirty = true;
        self.ui_dirty = true;
    }

    fn process_live_alerts(
        &mut self,
        inserted: &[(u64, crate::engine::TweetMatchInfo)],
        ctx: &WidgetContext<'_>,
    ) {
        if inserted.is_empty() {
            return;
        }
        let now_ms = self.clock.now_ms().as_i64();
        let mut candidates = Vec::with_capacity(inserted.len());
        for &(tid, info) in inserted {
            if let Some(tweet) = self.engine.post(tid) {
                let author_handle = self
                    .engine
                    .profiles
                    .get(&tweet.primary_user_id)
                    .map(|a| a.username.clone())
                    .or_else(|| {
                        self.selections
                            .as_ref()
                            .and_then(|sel| sel.get_by_user_id(tweet.primary_user_id))
                            .and_then(|s| s.profile.as_ref().map(|p| p.username.clone()))
                    })
                    .unwrap_or_else(|| self.engine.author(tweet.primary_user_id).username.clone());
                candidates.push(AlertCandidate {
                    post_id: tweet.outer_post_id,
                    edit_root_id: tweet.edit_root_id,
                    author_handle,
                    is_vip: info.is_vip,
                    has_keyword_hit: info.has_keyword_hit,
                });
            }
        }
        let out = self.alerts.evaluate_live(
            &candidates,
            &self.config.alerts,
            now_ms,
            ctx.host.language.translate(),
        );
        if let Some(toast) = out.toast {
            ctx.push_toast(toast);
        }
        if let Some(tone) = out.chime
            && let Some(audio) = ctx.host.audio()
        {
            audio.play_cue(tone.cue_id().as_str());
        }
    }

    fn drain_async_inputs(&mut self, ctx: &mut WidgetContext<'_>) {
        let got_entitlements = self
            .service
            .as_mut()
            .map_or_else(Vec::new, XService::drain_entitlements);

        for maybe_ent in got_entitlements {
            let prev_quota = self.entitlements.map(|e| e.quota);
            self.entitlements = maybe_ent;
            self.bump_selections_rev();
            if let Some(ent) = maybe_ent {
                if ent.quota == 0 {
                    self.handle_entitlement_lost(ctx);
                } else if prev_quota == Some(0)
                    || matches!(self.error, Some(ref e) if e.is_entitlement_required())
                {
                    self.start_for_current_account(ctx, false);
                } else if prev_quota.is_some_and(|prev| prev > 0 && prev != ent.quota)
                    && ent.quota > 0
                    && let Some(svc) = self.service.as_mut()
                {
                    svc.fetch_selections();
                    if prev_quota.is_some_and(|p| ent.quota > p) {
                        svc.resync_posts();
                    }
                }
            }
        }

        if !self.is_entitled() {
            return;
        }

        let mut got_timeline = Vec::new();
        let mut got_rpc = Vec::new();
        let mut got_media = Vec::new();
        let mut got_avail = Vec::new();
        let mut got_translations = Vec::new();
        let mut got_clock_ticks = 0usize;

        if let Some(svc) = self.service.as_mut() {
            got_timeline = svc.drain_stream_events();
            got_rpc = svc.drain_rpc_results();
            got_media = svc.drain_media_updates();
            got_avail = svc.drain_availability_updates();
            got_translations = svc.drain_translation_updates();
            got_clock_ticks = svc.drain_relative_clock_ticks();
        }

        let is_frozen = self.is_frozen();
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        let mut live_alert_batch = Vec::new();
        let mut need_auto_translate = false;
        let mut need_media_refresh = false;
        let mut pending_live_events: Vec<XFeedEvent> = Vec::new();

        let (vp_w_fallback, _) = self.view.viewport_size(ctx.ui.window);
        let flush_pending_live = |widget: &mut Self,
                                  vp_w_fallback: f32,
                                  theme: &Theme,
                                  pending: &mut Vec<XFeedEvent>,
                                  live_alert_batch: &mut Vec<(
            u64,
            crate::engine::TweetMatchInfo,
        )>,
                                  need_media_refresh: &mut bool,
                                  need_auto_translate: &mut bool| {
            if pending.is_empty() {
                return;
            }
            let batch = std::mem::take(pending);
            let outcome = widget
                .engine
                .accept_live_events(batch, &widget.filter, is_frozen);
            for root_id in outcome.silent_backfill_roots {
                widget.alerts.record_silent(root_id);
            }
            if !outcome.inserted_backfill_ids.is_empty() {
                if let Some(sel) = widget.selections.as_ref() {
                    for &(tid, _, _) in &outcome.inserted_backfill_ids {
                        if let Some(uid) = widget.engine.post(tid).map(|t| t.primary_user_id)
                            && !widget.engine.profiles.contains_key(&uid)
                            && let Some(p) = sel.get_by_user_id(uid).and_then(|s| s.profile.clone())
                        {
                            widget.engine.upsert_profile(p);
                        }
                    }
                }
                *need_media_refresh = true;
                widget.ui_dirty = true;
            }
            if !outcome.updated_in_place.is_empty() {
                let width = if widget.last_measure_width > 0.0 {
                    widget.last_measure_width
                } else if vp_w_fallback > 0.0 {
                    vp_w_fallback
                } else {
                    420.0
                };
                for upd in &outcome.updated_in_place {
                    if upd.prev_outer_post_id != upd.next_outer_post_id {
                        widget
                            .view
                            .slot_pool_mut()
                            .rekey_bound_tweet_id(upd.prev_outer_post_id, upd.next_outer_post_id);
                    }
                    if upd.text_changed {
                        let _ = widget
                            .translations
                            .invalidate_post(upd.prev_primary_post_id);
                        if upd.next_primary_post_id != upd.prev_primary_post_id {
                            let _ = widget
                                .translations
                                .invalidate_post(upd.next_primary_post_id);
                        }
                        if upd.prev_outer_post_id != upd.prev_primary_post_id
                            && upd.prev_outer_post_id != upd.next_primary_post_id
                        {
                            let _ = widget.translations.invalidate_post(upd.prev_outer_post_id);
                        }
                        if upd.next_outer_post_id != upd.prev_primary_post_id
                            && upd.next_outer_post_id != upd.next_primary_post_id
                            && upd.next_outer_post_id != upd.prev_outer_post_id
                        {
                            let _ = widget.translations.invalidate_post(upd.next_outer_post_id);
                        }
                    }
                    if !upd.filter_membership_changed
                        && let Some(row_idx) = upd.visible_row_index
                        && let Some(tweet) = widget.engine.post(upd.next_outer_post_id)
                    {
                        if let Some(sel) = widget.selections.as_ref() {
                            let uid = tweet.primary_user_id;
                            if !widget.engine.profiles.contains_key(&uid)
                                && let Some(p) =
                                    sel.get_by_user_id(uid).and_then(|s| s.profile.clone())
                            {
                                widget.engine.upsert_profile(p);
                            }
                        }
                        let is_priority = widget
                            .engine
                            .visible_rows
                            .get(row_idx)
                            .is_some_and(|r| r.match_info.is_priority());
                        if let Some(tweet) = widget.engine.post(upd.next_outer_post_id) {
                            let translation =
                                widget.translations.peek_current(tweet.primary_post_id);
                            let new_h = measure_row_height(
                                tweet,
                                width,
                                is_priority,
                                widget.config.layout_mode,
                                widget.config.media_display,
                                translation,
                                widget.view.shaper_mut(),
                                theme,
                            );
                            let key = RowHeightKey {
                                tweet_id: tweet.outer_post_id,
                                width_px: RowHeightTable::width_px(width),
                                layout_mode: widget.config.layout_mode,
                                media_display: widget.config.media_display,
                                trans_rev: translation.map_or(0, |e| e.revision),
                                content_rev: tweet.content_rev,
                                is_priority,
                            };
                            let cur_scroll = widget.view.scroll_y();
                            let row_top = widget
                                .engine
                                .height_table
                                .row_offsets
                                .get(row_idx)
                                .copied()
                                .unwrap_or(0.0);
                            let prev_opt = (upd.prev_outer_post_id != upd.next_outer_post_id)
                                .then_some(upd.prev_outer_post_id);
                            let delta = widget
                                .engine
                                .height_table
                                .update_single_row_height_for_key(row_idx, new_h, key, prev_opt);
                            if delta.abs() > 0.01 && row_top < cur_scroll && cur_scroll > 0.0 {
                                widget.view.set_scroll_y((cur_scroll + delta).max(0.0));
                            }
                        }
                        widget.list_rebind_dirty = true;
                    } else if upd.filter_membership_changed {
                        widget.heights_dirty = true;
                    }
                }
                *need_media_refresh = true;
                *need_auto_translate = true;
                widget.ui_dirty = true;
            }
            if !outcome.inserted_ids.is_empty() {
                if let Some(sel) = widget.selections.as_ref() {
                    for &(tid, _) in &outcome.inserted_ids {
                        if let Some(uid) = widget.engine.post(tid).map(|t| t.primary_user_id)
                            && !widget.engine.profiles.contains_key(&uid)
                            && let Some(p) = sel.get_by_user_id(uid).and_then(|s| s.profile.clone())
                        {
                            widget.engine.upsert_profile(p);
                        }
                    }
                }
                if !is_frozen {
                    for &(tid, info) in &outcome.inserted_ids {
                        widget
                            .flash
                            .trigger(tid, info.flash_tier(), now_s, reduce_motion);
                    }
                }
                live_alert_batch.extend_from_slice(&outcome.inserted_ids);
                *need_media_refresh = true;
                widget.ui_dirty = true;
            }
            if outcome.visible_changed || outcome.profiles_changed {
                widget.heights_dirty = true;
                widget.ui_dirty = true;
                *need_auto_translate = true;
            }
        };

        for ev in got_timeline {
            match ev {
                TimelineEvent::Event(feed_ev) => {
                    pending_live_events.push(feed_ev);
                }
                other => {
                    flush_pending_live(
                        self,
                        vp_w_fallback,
                        &ctx.ui.theme,
                        &mut pending_live_events,
                        &mut live_alert_batch,
                        &mut need_media_refresh,
                        &mut need_auto_translate,
                    );
                    match other {
                        TimelineEvent::Connecting => {
                            self.status_dirty = true;
                            self.ui_dirty = true;
                        }
                        TimelineEvent::Subscribed => {
                            self.subscribed = true;
                            self.error = None;
                            self.status_dirty = true;
                            self.ui_dirty = true;
                        }
                        TimelineEvent::History(batch) => {
                            let outcome =
                                self.engine
                                    .accept_batch(batch, &self.filter, is_frozen, false);
                            for upd in &outcome.updated_in_place {
                                if upd.prev_outer_post_id != upd.next_outer_post_id {
                                    self.view.slot_pool_mut().rekey_bound_tweet_id(
                                        upd.prev_outer_post_id,
                                        upd.next_outer_post_id,
                                    );
                                }
                                if upd.text_changed {
                                    let _ =
                                        self.translations.invalidate_post(upd.prev_primary_post_id);
                                    let _ =
                                        self.translations.invalidate_post(upd.next_primary_post_id);
                                    let _ =
                                        self.translations.invalidate_post(upd.prev_outer_post_id);
                                    let _ =
                                        self.translations.invalidate_post(upd.next_outer_post_id);
                                    self.list_rebind_dirty = true;
                                }
                            }
                            let mut baseline = Vec::with_capacity(self.engine.all_posts.len());
                            for t in &self.engine.all_posts {
                                baseline.push(t.edit_root_id);
                            }
                            self.alerts.seed_baseline(baseline);
                            if outcome.visible_changed || outcome.profiles_changed {
                                self.heights_dirty = true;
                                need_media_refresh = true;
                                need_auto_translate = true;
                            }
                            self.status_dirty = true;
                            self.ui_dirty = true;
                        }
                        TimelineEvent::Active => {
                            self.subscribed = true;
                            self.error = None;
                            self.status_dirty = true;
                            self.ui_dirty = true;
                        }
                        TimelineEvent::Failed(err) => {
                            if err.is_entitlement_required() {
                                self.handle_entitlement_lost(ctx);
                            } else {
                                self.error = Some(err);
                                self.status_dirty = true;
                                self.ui_dirty = true;
                            }
                        }
                        TimelineEvent::Event(_) => {}
                    }
                }
            }
        }
        flush_pending_live(
            self,
            vp_w_fallback,
            &ctx.ui.theme,
            &mut pending_live_events,
            &mut live_alert_batch,
            &mut need_media_refresh,
            &mut need_auto_translate,
        );

        if need_media_refresh {
            self.request_active_media();
        }
        if !live_alert_batch.is_empty() {
            self.process_live_alerts(&live_alert_batch, ctx);
        }
        if need_auto_translate {
            self.queue_auto_translations();
        }

        for completion in got_rpc {
            match completion.result {
                XRpcOutput::Selections(res) => {
                    if let Some(d) = self.manage_dialog.as_mut() {
                        d.set_loading_selections(false);
                    }
                    match res {
                        Ok(data) => {
                            for sel in data.selections() {
                                if let Some(profile) = sel.profile.clone() {
                                    self.engine.upsert_profile(profile);
                                }
                            }
                            self.username_hints =
                                retain_unnamed_hints(&self.username_hints, data.selections());
                            if self.config.reconcile_selections(data.selections()) {
                                self.filter = CompiledFilter::from_config(
                                    &self.config,
                                    self.search_query.as_str(),
                                );
                                self.engine.rebuild_visible(&self.filter);
                                self.heights_dirty = true;
                                ctx.mark_config_dirty();
                            }
                            self.selections = Some(data);
                            self.bump_selections_rev();
                            self.request_active_media();
                        }
                        Err(err) => {
                            if matches!(err, KytrixError::EntitlementRequired) {
                                self.handle_entitlement_lost(ctx);
                            } else if let Some(d) = self.manage_dialog.as_mut() {
                                d.set_error(Some(DialogError::Service(err)));
                                self.ui_dirty = true;
                            }
                        }
                    }
                }
                XRpcOutput::ResolvedProfile {
                    resolve_seq,
                    result,
                    ..
                } => {
                    let mapped = match result {
                        Ok(profile) => {
                            if self.manage_dialog.is_some()
                                && let Some(svc) = self.service.as_mut()
                                && !profile.avatar_url.is_empty()
                                && plausible_media_url(profile.avatar_url.as_str())
                                && self.media_cache.get(profile.avatar_url.as_str()).is_none()
                                && svc.request_media_with_tier(
                                    profile.avatar_url.clone(),
                                    MediaTier::Avatar,
                                )
                            {
                                self.media_cache.insert_with_tier(
                                    profile.avatar_url.clone(),
                                    MediaEntry::Loading,
                                    MediaTier::Avatar,
                                );
                            }
                            Ok(profile)
                        }
                        Err(KytrixError::EntitlementRequired) => {
                            self.handle_entitlement_lost(ctx);
                            Err(DialogError::Service(KytrixError::EntitlementRequired))
                        }
                        Err(KytrixError::NotFound) => Err(DialogError::HandleNotFound),
                        Err(
                            KytrixError::InvalidXHandleOrUrl | KytrixError::InvalidArgument { .. },
                        ) => Err(DialogError::InvalidHandleOrUrl),
                        Err(err) => Err(DialogError::Service(err)),
                    };
                    if let Some(d) = self.manage_dialog.as_mut() {
                        d.apply_resolve_result(resolve_seq, mapped);
                        self.ui_dirty = true;
                    }
                }
                XRpcOutput::Added {
                    x_user_id,
                    username,
                    outcome,
                } => {
                    if let Some(d) = self.manage_dialog.as_mut() {
                        d.set_mutating(false);
                    }
                    match outcome {
                        MutationOutcome::Confirmed(selections) => {
                            if !username.is_empty() {
                                self.username_hints.insert(x_user_id, username);
                            }
                            let data = SelectionData::from_vec(selections);
                            self.username_hints =
                                retain_unnamed_hints(&self.username_hints, data.selections());
                            self.selections = Some(data);
                            self.bump_selections_rev();
                            if let Some(d) = self.manage_dialog.as_mut() {
                                d.set_notice(Some(DialogNotice::Added));
                            }
                            if let Some(svc) = self.service.as_mut() {
                                svc.fetch_posts_for_user(x_user_id);
                            }
                            self.request_active_media();
                        }
                        MutationOutcome::Rejected(err) => {
                            if matches!(err, KytrixError::EntitlementRequired) {
                                self.handle_entitlement_lost(ctx);
                            } else if self.manage_dialog.is_some() {
                                let limit = self.current_quota_limit();
                                let mapped = match err {
                                    KytrixError::QuotaExceeded => {
                                        let active_count = self
                                            .selections
                                            .as_ref()
                                            .map_or(0, SelectionData::active_count);
                                        let swaps_exhausted = self
                                            .selections
                                            .as_ref()
                                            .is_some_and(|s| s.swaps_exhausted(limit));
                                        if swaps_exhausted
                                            || (limit > 0 && active_count < limit as usize)
                                        {
                                            let used = self
                                                .selections
                                                .as_ref()
                                                .map_or(0, SelectionData::swaps_used_30d);
                                            let eff_limit = self.selections.as_ref().map_or_else(
                                                || limit.saturating_mul(3),
                                                |s| s.effective_swaps_limit(limit),
                                            );
                                            DialogError::SwapsExceeded {
                                                used,
                                                limit: eff_limit,
                                            }
                                        } else {
                                            DialogError::QuotaFull {
                                                current: active_count,
                                                limit: limit as usize,
                                            }
                                        }
                                    }
                                    other => DialogError::Service(other),
                                };
                                if let Some(d) = self.manage_dialog.as_mut() {
                                    d.set_error(Some(mapped));
                                    self.ui_dirty = true;
                                }
                            }
                        }
                        MutationOutcome::Unknown(unknown) => {
                            if let Some(d) = self.manage_dialog.as_mut() {
                                d.set_error(Some(DialogError::Unknown(unknown)));
                                self.ui_dirty = true;
                            }
                            if let Some(svc) = self.service.as_mut() {
                                svc.fetch_selections();
                            }
                        }
                    }
                }
                XRpcOutput::Deleted { x_user_id, outcome } => {
                    if let Some(d) = self.manage_dialog.as_mut() {
                        d.set_mutating(false);
                    }
                    match outcome {
                        MutationOutcome::Confirmed(selections) => {
                            self.username_hints.remove(&x_user_id);
                            let data = SelectionData::from_vec(selections);
                            if self.config.reconcile_selections(data.selections()) {
                                self.filter = CompiledFilter::from_config(
                                    &self.config,
                                    self.search_query.as_str(),
                                );
                                self.engine.rebuild_visible(&self.filter);
                                self.heights_dirty = true;
                                ctx.mark_config_dirty();
                            }
                            self.selections = Some(data);
                            self.bump_selections_rev();
                            self.request_active_media();
                        }
                        MutationOutcome::Rejected(err) => {
                            if matches!(err, KytrixError::EntitlementRequired) {
                                self.handle_entitlement_lost(ctx);
                            } else if let Some(d) = self.manage_dialog.as_mut() {
                                d.set_error(Some(DialogError::Service(err)));
                                self.ui_dirty = true;
                            }
                        }
                        MutationOutcome::Unknown(unknown) => {
                            if let Some(d) = self.manage_dialog.as_mut() {
                                d.set_error(Some(DialogError::Unknown(unknown)));
                                self.ui_dirty = true;
                            }
                            if let Some(svc) = self.service.as_mut() {
                                svc.fetch_selections();
                            }
                        }
                    }
                }
                XRpcOutput::UserPosts { result, .. } => {
                    if let Ok(batch) = result {
                        let outcome =
                            self.engine
                                .accept_batch(batch, &self.filter, is_frozen, false);
                        for upd in &outcome.updated_in_place {
                            if upd.prev_outer_post_id != upd.next_outer_post_id {
                                self.view.slot_pool_mut().rekey_bound_tweet_id(
                                    upd.prev_outer_post_id,
                                    upd.next_outer_post_id,
                                );
                            }
                            if upd.text_changed {
                                let _ = self.translations.invalidate_post(upd.prev_primary_post_id);
                                let _ = self.translations.invalidate_post(upd.next_primary_post_id);
                                let _ = self.translations.invalidate_post(upd.prev_outer_post_id);
                                let _ = self.translations.invalidate_post(upd.next_outer_post_id);
                                self.list_rebind_dirty = true;
                            }
                        }
                        if outcome.visible_changed || outcome.profiles_changed {
                            self.heights_dirty = true;
                            self.ui_dirty = true;
                            self.request_active_media();
                            self.queue_auto_translations();
                        }
                    }
                }
                XRpcOutput::ResyncPosts(result) => {
                    if let Ok(batch) = result {
                        let outcome =
                            self.engine
                                .accept_batch(batch, &self.filter, is_frozen, false);
                        for upd in &outcome.updated_in_place {
                            if upd.prev_outer_post_id != upd.next_outer_post_id {
                                self.view.slot_pool_mut().rekey_bound_tweet_id(
                                    upd.prev_outer_post_id,
                                    upd.next_outer_post_id,
                                );
                            }
                            if upd.text_changed {
                                let _ = self.translations.invalidate_post(upd.prev_primary_post_id);
                                let _ = self.translations.invalidate_post(upd.next_primary_post_id);
                                let _ = self.translations.invalidate_post(upd.prev_outer_post_id);
                                let _ = self.translations.invalidate_post(upd.next_outer_post_id);
                                self.list_rebind_dirty = true;
                            }
                        }
                        let mut baseline = Vec::with_capacity(self.engine.all_posts.len());
                        for t in &self.engine.all_posts {
                            baseline.push(t.edit_root_id);
                        }
                        self.alerts.seed_baseline(baseline);
                        if outcome.visible_changed || outcome.profiles_changed {
                            self.heights_dirty = true;
                            self.ui_dirty = true;
                            self.request_active_media();
                            self.queue_auto_translations();
                        }
                    }
                }
            }
        }

        for m_upd in got_media {
            match m_upd {
                MediaUpdate::Loading(url) => {
                    if self.media_cache.get(url.as_str()).is_none() {
                        self.media_cache.insert(url, MediaEntry::Loading);
                    }
                }
                MediaUpdate::Ready {
                    url,
                    resource_id,
                    image,
                    tier,
                } => {
                    let entry = MediaEntry::Ready {
                        resource_id,
                        image: Arc::clone(&image),
                    };
                    self.media_cache
                        .insert_with_tier(url.clone(), entry.clone(), tier);
                    let _ = self.media_cache.take_evicted_resource_ids();
                    let _ = self.view.swap_media_url(
                        ctx.ui.window,
                        url.as_str(),
                        &entry,
                        &ctx.ui.theme,
                    );
                    if let Some(d) = self.manage_dialog.as_mut() {
                        let _ =
                            d.swap_media_url(ctx.ui.window, url.as_str(), &entry, &ctx.ui.theme);
                    }
                    if let Some(lb) = self.lightbox.as_mut() {
                        let _ = lb.swap_media_url(
                            ctx.ui.window,
                            url.as_str(),
                            &entry,
                            &self.media_cache,
                            &ctx.host.language,
                            &ctx.ui.theme,
                        );
                    }
                }
                MediaUpdate::Failed(url) => {
                    let entry = MediaEntry::Failed;
                    self.media_cache.insert(url.clone(), entry.clone());
                    let _ = self.view.swap_media_url(
                        ctx.ui.window,
                        url.as_str(),
                        &entry,
                        &ctx.ui.theme,
                    );
                    if let Some(lb) = self.lightbox.as_mut() {
                        let _ = lb.swap_media_url(
                            ctx.ui.window,
                            url.as_str(),
                            &entry,
                            &self.media_cache,
                            &ctx.host.language,
                            &ctx.ui.theme,
                        );
                    }
                }
            }
        }

        for avail in got_avail {
            if self.translator_availability != avail {
                self.translator_availability = avail;
                if avail == LocalTranslationStatus::Ready {
                    self.queue_auto_translations();
                }
            }
        }

        for tr_upd in got_translations {
            self.apply_translation_update(tr_upd, ctx);
        }

        let now_ms = self.clock.now_ms().as_i64();
        let tick_due = self.config.time_display == TimeDisplayMode::Relative
            && (got_clock_ticks > 0 || self.next_rel_tick_ms.is_some_and(|due| now_ms >= due));
        if tick_due && !self.heights_dirty && !self.list_rebind_dirty {
            let tz = ctx.host.current_time_zone(ctx.reactive);
            self.view.sync_relative_times(
                ctx.ui.window,
                &self.engine,
                now_ms,
                tz,
                &ctx.host.language,
            );
            if !self.ui_dirty {
                self.sync_relative_clock_schedule(now_ms);
            }
        }
    }

    fn process_ui_actions(&mut self, ctx: &mut WidgetContext<'_>) -> bool {
        let pointer_actions = self.view.drain_pointer_events(ctx.ui.window, &self.engine);
        let mut actions = self.view.drain_actions();
        actions.extend(pointer_actions);
        let mut any_acted = !actions.is_empty();

        for act in actions {
            self.handle_view_action(act, ctx);
        }

        if let Some(mut dialog) = self.manage_dialog.take() {
            let alive = ctx.ui.window.is_alive(dialog.panel());
            let d_actions = dialog.drain_actions();
            if !alive || !d_actions.is_empty() {
                any_acted = true;
            }
            let mut keep = alive;
            for act in d_actions {
                match act {
                    DialogAction::Dismissed => {
                        dialog.restore_focus(ctx.ui.window);
                        keep = false;
                    }
                    DialogAction::SwitchPage(page) => {
                        dialog.set_page(ctx.ui.window, page, &ctx.host.language, &ctx.ui.theme);
                    }
                    DialogAction::FilterChanged(q) => {
                        dialog.set_monitored_filter(q);
                    }
                    DialogAction::DraftHandleChanged(q) => {
                        dialog.set_draft_handle(q);
                    }
                    DialogAction::ResolveSubmitted(q, seq) => {
                        if let Some(canonical) = dialog.begin_resolve(q, seq)
                            && let Some(svc) = self.service.as_mut()
                        {
                            svc.resolve_handle(canonical, seq);
                        }
                    }
                    DialogAction::Refresh => {
                        dialog.set_loading_selections(true);
                        if let Some(svc) = self.service.as_mut() {
                            svc.fetch_selections();
                        }
                    }
                    DialogAction::RequestRemove(uid, uname, status) => {
                        let (swaps_used, swaps_limit) = self.selections.as_ref().map_or_else(
                            || (0, self.current_quota_limit().saturating_mul(3)),
                            |s| {
                                (
                                    s.swaps_used_30d(),
                                    s.effective_swaps_limit(self.current_quota_limit()),
                                )
                            },
                        );
                        dialog.open_confirm_remove(
                            ctx.ui.window,
                            uid,
                            uname.as_str(),
                            status,
                            swaps_used,
                            swaps_limit,
                            &ctx.host.language,
                            &ctx.ui.theme,
                        );
                    }
                    DialogAction::ConfirmRemove(uid) => {
                        dialog.set_mutating(true);
                        if let Some(svc) = self.service.as_mut() {
                            svc.delete_selection(uid);
                        }
                    }
                    DialogAction::AddUser(profile) => {
                        dialog.set_mutating(true);
                        if let Some(svc) = self.service.as_mut() {
                            svc.add_selection(profile.x_user_id, profile.username);
                        }
                    }
                    DialogAction::OpenViewPlans => {
                        self.open_account_portal(ctx);
                    }
                    DialogAction::ScrollTo(y) => {
                        dialog.set_scroll_y(y);
                    }
                }
            }
            if keep {
                self.manage_dialog = Some(dialog);
            }
        }

        if let Some(mut lb) = self.lightbox.take() {
            let alive = ctx.ui.window.is_alive(lb.panel());
            let lb_actions = lb.drain_actions();
            if !alive || !lb_actions.is_empty() {
                any_acted = true;
            }
            let mut keep = alive;
            for act in lb_actions {
                match act {
                    LightboxAction::Dismissed => {
                        lb.restore_focus(ctx.ui.window);
                        keep = false;
                    }
                    LightboxAction::Prev => {
                        lb.step(
                            ctx.ui.window,
                            -1,
                            &self.media_cache,
                            &ctx.host.language,
                            &ctx.ui.theme,
                        );
                        if let Some(item) = lb.current_item()
                            && plausible_media_url(item.preview_url.as_str())
                        {
                            let missing = self.media_cache.get(item.preview_url.as_str()).is_none();
                            let needs_upgrade = self
                                .media_cache
                                .tier_of(item.preview_url.as_str())
                                .is_some_and(|t| t < MediaTier::LightboxFull);
                            if (missing || needs_upgrade)
                                && let Some(svc) = self.service.as_mut()
                                && svc.request_media_with_tier(
                                    item.preview_url.clone(),
                                    MediaTier::LightboxFull,
                                )
                                && missing
                            {
                                self.media_cache.insert_with_tier(
                                    item.preview_url.clone(),
                                    MediaEntry::Loading,
                                    MediaTier::LightboxFull,
                                );
                            }
                        }
                    }
                    LightboxAction::Next => {
                        lb.step(
                            ctx.ui.window,
                            1,
                            &self.media_cache,
                            &ctx.host.language,
                            &ctx.ui.theme,
                        );
                        if let Some(item) = lb.current_item()
                            && plausible_media_url(item.preview_url.as_str())
                        {
                            let missing = self.media_cache.get(item.preview_url.as_str()).is_none();
                            let needs_upgrade = self
                                .media_cache
                                .tier_of(item.preview_url.as_str())
                                .is_some_and(|t| t < MediaTier::LightboxFull);
                            if (missing || needs_upgrade)
                                && let Some(svc) = self.service.as_mut()
                                && svc.request_media_with_tier(
                                    item.preview_url.clone(),
                                    MediaTier::LightboxFull,
                                )
                                && missing
                            {
                                self.media_cache.insert_with_tier(
                                    item.preview_url.clone(),
                                    MediaEntry::Loading,
                                    MediaTier::LightboxFull,
                                );
                            }
                        }
                    }
                    LightboxAction::Retry(url) => {
                        if let Some(svc) = self.service.as_mut()
                            && svc.retry_media_with_tier(url.clone(), MediaTier::LightboxFull)
                        {
                            self.media_cache.insert_with_tier(
                                url,
                                MediaEntry::Loading,
                                MediaTier::LightboxFull,
                            );
                            lb.sync_current(
                                ctx.ui.window,
                                &self.media_cache,
                                &ctx.host.language,
                                &ctx.ui.theme,
                            );
                        }
                    }
                    LightboxAction::CopyUrl(url) => {
                        ctx.host.set_clipboard(url.as_str());
                        ctx.push_toast(ToastItem::new(
                            ToastTone::Success,
                            ctx.text("widget.x_feed.copied_toast"),
                        ));
                    }
                    LightboxAction::OpenUrl(url) => {
                        if is_safe_http_url(url.as_str()) {
                            ctx.host.open_url(url.as_str());
                        }
                    }
                }
            }
            if keep {
                self.lightbox = Some(lb);
            }
        }

        self.view
            .set_modal_open(self.manage_dialog.is_some() || self.lightbox.is_some());
        any_acted
    }

    fn handle_view_action(&mut self, action: ViewAction, ctx: &mut WidgetContext<'_>) {
        match action {
            ViewAction::Toolbar(ta) => match ta {
                ToolbarAction::SearchChanged(q) => {
                    if self.search_query != q {
                        self.search_query = q;
                        self.apply_search_change();
                    }
                }
                ToolbarAction::ToggleNarrowSearch => {
                    self.view
                        .toolbar_mut()
                        .toggle_narrow_search(ctx.ui.window, &ctx.ui.theme);
                }
                ToolbarAction::ToggleFilterPopover => {
                    self.view.toggle_filter_popover(
                        ctx.ui.window,
                        &self.config,
                        self.selections.as_ref(),
                        &self.username_hints,
                        &ctx.host.language,
                        &ctx.ui.theme,
                    );
                }
                ToolbarAction::ToggleViewPopover => {
                    self.view.toggle_view_popover(
                        ctx.ui.window,
                        &self.config,
                        self.translator_availability,
                        &ctx.host.language,
                        &ctx.ui.theme,
                    );
                }
                ToolbarAction::TogglePause => {
                    self.toggle_pause(ctx);
                }
                ToolbarAction::OpenManageAccounts => {
                    self.open_manage_accounts_dialog(ctx, DialogPage::Monitored);
                }
            },
            ViewAction::Slot(sa) => match sa {
                SlotAction::ToggleTranslate(slot_idx) => {
                    if let Some(tid) = self
                        .view
                        .slot_pool()
                        .bound_tweet_ids()
                        .get(slot_idx)
                        .copied()
                        .flatten()
                    {
                        self.request_manual_translation(tid, &ctx.ui.theme);
                    }
                }
                SlotAction::ToggleVip(slot_idx) => {
                    if let Some(tid) = self
                        .view
                        .slot_pool()
                        .bound_tweet_ids()
                        .get(slot_idx)
                        .copied()
                        .flatten()
                        && let Some(tweet) = self.engine.post(tid)
                    {
                        self.config.toggle_vip(tweet.primary_user_id);
                        self.apply_filter_change(ctx);
                    }
                }
                SlotAction::OpenPost(slot_idx) => {
                    if let Some(tid) = self
                        .view
                        .slot_pool()
                        .bound_tweet_ids()
                        .get(slot_idx)
                        .copied()
                        .flatten()
                    {
                        self.open_post_permalink(tid, ctx);
                    }
                }
                SlotAction::OpenMediaCollapsed(slot_idx) => {
                    if let Some(tid) = self
                        .view
                        .slot_pool()
                        .bound_tweet_ids()
                        .get(slot_idx)
                        .copied()
                        .flatten()
                    {
                        self.open_media_or_video(tid, 0, ctx);
                    }
                }
                SlotAction::RetryMedia(slot_idx, media_idx) => {
                    if let Some(tid) = self
                        .view
                        .slot_pool()
                        .bound_tweet_ids()
                        .get(slot_idx)
                        .copied()
                        .flatten()
                        && let Some(tweet) = self.engine.post(tid)
                    {
                        let (displayed, _) = tweet.raw.displayed();
                        if let Some(item) = displayed.media.get(media_idx)
                            && !item.preview_url.is_empty()
                            && let Some(svc) = self.service.as_mut()
                            && svc.retry_media(item.preview_url.clone())
                        {
                            self.media_cache
                                .insert(item.preview_url.clone(), MediaEntry::Loading);
                            self.list_rebind_dirty = true;
                        }
                    }
                }
                SlotAction::ToggleTranslationCollapse(slot_idx) => {
                    if let Some(tid) = self
                        .view
                        .slot_pool()
                        .bound_tweet_ids()
                        .get(slot_idx)
                        .copied()
                        .flatten()
                        && let Some(tweet) = self.engine.post(tid)
                    {
                        let primary = tweet.primary_post_id;
                        self.translations.toggle_collapsed(primary);
                        self.update_single_tweet_height_for_id(tid, &ctx.ui.theme);
                    }
                }
                SlotAction::RetryTranslation(slot_idx) => {
                    if let Some(tid) = self
                        .view
                        .slot_pool()
                        .bound_tweet_ids()
                        .get(slot_idx)
                        .copied()
                        .flatten()
                    {
                        self.request_manual_translation(tid, &ctx.ui.theme);
                    }
                }
            },
            ViewAction::Popover(pa) => {
                self.handle_popover_action(pa, ctx);
            }
            ViewAction::ScrollTo(next_y) => {
                let prev_y = self.view.scroll_y();
                self.view.set_scroll_y(next_y);
                if prev_y > FROZEN_SCROLL_EPSILON_PX
                    && next_y <= FROZEN_SCROLL_EPSILON_PX
                    && !self.paused
                {
                    self.flush_pending_to_top(ctx);
                }
            }
            ViewAction::JumpToTop | ViewAction::ResumeStream => {
                self.paused = false;
                self.view.set_scroll_y(0.0);
                self.flush_pending_to_top(ctx);
            }
            ViewAction::OpenUrl(url) => {
                if is_safe_http_url(url.as_str()) {
                    ctx.host.open_url(url.as_str());
                }
            }
            ViewAction::OpenMedia(tid, media_idx) => {
                self.open_media_or_video(tid, media_idx, ctx);
            }
            ViewAction::OpenQuote(tid) => {
                if let Some(tweet) = self.engine.post(tid) {
                    let (displayed, _) = tweet.raw.displayed();
                    if let Some(q) = displayed.quoted() {
                        let q_author = self.engine.author(q.x_user_id);
                        let url = q_author.permalink(q.tweet_id);
                        if is_safe_http_url(url.as_str()) {
                            ctx.host.open_url(url.as_str());
                        }
                    }
                }
            }
            ViewAction::OpenPostById(tid) => {
                self.open_post_permalink(tid, ctx);
            }
            ViewAction::OpenContextMenu(tid, pos) => {
                if let Some(tweet) = self.engine.post(tid) {
                    let is_vip = self.filter.vip_accounts.contains(&tweet.primary_user_id);
                    let is_muted = self.filter.muted_accounts.contains(&tweet.primary_user_id);
                    let has_tr = self
                        .translations
                        .peek_current(tweet.primary_post_id)
                        .is_some();
                    let target_lang = target_language_for_locale(self.last_language);
                    let can_tr = tweet.needs_translation_for(target_lang);
                    self.view.open_context_menu(
                        ctx.ui.window,
                        pos,
                        tid,
                        (is_vip, is_muted, has_tr, can_tr),
                        &ctx.host.language,
                        &ctx.ui.theme,
                    );
                }
            }
            ViewAction::HoverAuthor(uid, anchor) => {
                let profile = self.engine.author(uid);
                let is_vip = self.filter.vip_accounts.contains(&uid);
                let is_muted = self.filter.muted_accounts.contains(&uid);
                let selection_status = self.selection_status_for_user(uid);
                let lang = &ctx.host.language;
                let mc = &self.media_cache;
                let theme = &ctx.ui.theme;
                self.view.hover_card_mut().show_for_author(
                    ctx.ui.window,
                    HoverCardTarget {
                        profile: profile.as_ref(),
                        is_vip,
                        is_muted,
                        selection_status,
                        anchor_point: Some(anchor),
                    },
                    mc,
                    lang,
                    theme,
                );
            }
            ViewAction::HideHoverCard => {
                if !ctx.ui.window.is_hovered(self.view.hover_card().root()) {
                    self.view
                        .hover_card_mut()
                        .hide(ctx.ui.window, &ctx.ui.theme);
                }
            }
            ViewAction::OpenViewPlans => {
                self.open_account_portal(ctx);
            }
            ViewAction::OpenManageAccounts => {
                self.open_manage_accounts_dialog(ctx, DialogPage::Monitored);
            }
            ViewAction::SelectDelta(delta) => {
                let len = self.engine.visible_len();
                if len == 0 {
                    self.view.set_selected_row_idx(None);
                } else {
                    let cur = self.view.selected_row_idx().unwrap_or(0) as isize;
                    let next = (cur + delta).clamp(0, len as isize - 1) as usize;
                    self.view.set_selected_row_idx(Some(next));
                    if let Some(&top) = self.engine.height_table.row_offsets.get(next) {
                        let (_, vp_h) = self.view.viewport_size(ctx.ui.window);
                        let h = self
                            .engine
                            .height_table
                            .row_heights
                            .get(next)
                            .copied()
                            .unwrap_or(68.0);
                        let sy = self.view.scroll_y();
                        if top < sy {
                            self.view.set_scroll_y(top);
                        } else if vp_h > 0.0 && top + h > sy + vp_h {
                            self.view.set_scroll_y((top + h - vp_h).max(0.0));
                        }
                    }
                }
            }
            ViewAction::OpenSelectedPost => {
                if let Some(idx) = self.view.selected_row_idx()
                    && let Some(row) = self.engine.visible_rows.get(idx)
                {
                    self.open_post_permalink(row.tweet_id, ctx);
                }
            }
            ViewAction::CopySelectedPost => {
                if let Some(idx) = self.view.selected_row_idx()
                    && let Some(row) = self.engine.visible_rows.get(idx)
                    && let Some(tweet) = self.engine.post(row.tweet_id)
                {
                    let (displayed, _) = tweet.raw.displayed();
                    ctx.host.set_clipboard(displayed.text.text.as_str());
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Success,
                        ctx.text("widget.x_feed.copied_toast"),
                    ));
                }
            }
            ViewAction::TogglePause => {
                self.toggle_pause(ctx);
            }
            ViewAction::FocusSearch => {
                self.view
                    .toolbar_mut()
                    .focus_search(ctx.ui.window, &ctx.ui.theme);
            }
            ViewAction::ClearSearchOrClose => {
                if !self.view.dismiss_popovers(ctx.ui.window, &ctx.ui.theme) {
                    if self.view.hover_card().is_visible() {
                        self.view
                            .hover_card_mut()
                            .hide(ctx.ui.window, &ctx.ui.theme);
                    } else if !self.search_query.is_empty() {
                        self.search_query = SmolStr::new_static("");
                        self.apply_search_change();
                    }
                }
            }
        }
    }

    fn handle_popover_action(&mut self, action: PopoverAction, ctx: &mut WidgetContext<'_>) {
        match action {
            PopoverAction::SetAccountScope(scope) => {
                self.config.account_scope = scope;
                self.apply_filter_change(ctx);
            }
            PopoverAction::ToggleContentMask(mask) => {
                self.config.content_mask = self.config.content_mask.toggle(mask);
                self.apply_filter_change(ctx);
            }
            PopoverAction::ToggleMatchHighlightOnly => {
                self.config.match_highlight_only = !self.config.match_highlight_only;
                self.apply_filter_change(ctx);
            }
            PopoverAction::AddHighlightKeyword(kw) => {
                if self.config.add_highlight_keyword(kw.as_str()) {
                    if let Some(fp) = self.view.filter_popover_mut() {
                        fp.clear_highlight_input(ctx.ui.window);
                    }
                    self.apply_filter_change(ctx);
                }
            }
            PopoverAction::RemoveHighlightKeyword(kw) => {
                if self.config.remove_highlight_keyword(kw.as_str()) {
                    self.apply_filter_change(ctx);
                }
            }
            PopoverAction::AddDiscardKeyword(kw) => {
                if self.config.add_discard_keyword(kw.as_str()) {
                    if let Some(fp) = self.view.filter_popover_mut() {
                        fp.clear_discard_input(ctx.ui.window);
                    }
                    self.apply_filter_change(ctx);
                }
            }
            PopoverAction::RemoveDiscardKeyword(kw) => {
                if self.config.remove_discard_keyword(kw.as_str()) {
                    self.apply_filter_change(ctx);
                }
            }
            PopoverAction::RemoveVipAccount(uid) => {
                self.config.vip_accounts.retain(|&id| id != uid);
                self.apply_filter_change(ctx);
            }
            PopoverAction::RemoveMutedAccount(uid) => {
                self.config.muted_accounts.retain(|&id| id != uid);
                self.apply_filter_change(ctx);
            }
            PopoverAction::ResetFilters => {
                self.config.account_scope = Default::default();
                self.config.content_mask = ContentFilterMask::DEFAULT;
                self.config.vip_accounts.clear();
                self.config.muted_accounts.clear();
                self.config.highlight_keywords.clear();
                self.config.discard_keywords.clear();
                self.config.match_highlight_only = false;
                self.search_query = SmolStr::new_static("");
                self.apply_filter_change(ctx);
            }
            PopoverAction::SetLayoutMode(mode) => {
                if self.config.layout_mode != mode {
                    self.config.layout_mode = mode;
                    self.heights_dirty = true;
                    ctx.mark_config_dirty();
                    self.request_active_media();
                }
            }
            PopoverAction::SetMediaDisplay(mode) => {
                if self.config.media_display != mode {
                    self.config.media_display = mode;
                    self.heights_dirty = true;
                    ctx.mark_config_dirty();
                    self.request_active_media();
                }
            }
            PopoverAction::SetTimeDisplay(mode) => {
                if self.config.time_display != mode {
                    self.config.time_display = mode;
                    self.list_rebind_dirty = true;
                    ctx.mark_config_dirty();
                }
            }
            PopoverAction::ToggleAutoTranslate => {
                self.config.auto_translate = !self.config.auto_translate;
                ctx.mark_config_dirty();
                if self.config.auto_translate {
                    self.queue_auto_translations();
                }
            }
            PopoverAction::ToggleSoundEnabled => {
                self.config.alerts.sound_enabled = !self.config.alerts.sound_enabled;
                ctx.mark_config_dirty();
            }
            PopoverAction::ToggleToastEnabled => {
                self.config.alerts.toast_enabled = !self.config.alerts.toast_enabled;
                ctx.mark_config_dirty();
            }
            PopoverAction::SetAlertScope(scope) => {
                self.config.alerts.scope = scope;
                ctx.mark_config_dirty();
            }
            PopoverAction::HoverToggleVip(uid) => {
                self.config.toggle_vip(uid);
                self.apply_filter_change(ctx);
                let profile = self.engine.author(uid);
                let is_vip = self.filter.vip_accounts.contains(&uid);
                let is_muted = self.filter.muted_accounts.contains(&uid);
                let selection_status = self.selection_status_for_user(uid);
                if self.view.hover_card().is_visible() {
                    self.view.hover_card_mut().show_for_author(
                        ctx.ui.window,
                        HoverCardTarget {
                            profile: profile.as_ref(),
                            is_vip,
                            is_muted,
                            selection_status,
                            anchor_point: None,
                        },
                        &self.media_cache,
                        &ctx.host.language,
                        &ctx.ui.theme,
                    );
                }
            }
            PopoverAction::HoverToggleMute(uid) => {
                self.config.toggle_muted(uid);
                self.view
                    .hover_card_mut()
                    .hide(ctx.ui.window, &ctx.ui.theme);
                self.apply_filter_change(ctx);
            }
            PopoverAction::HoverFilterAuthor(uid) => {
                self.config.set_single_author_scope(uid);
                self.view
                    .hover_card_mut()
                    .hide(ctx.ui.window, &ctx.ui.theme);
                self.apply_filter_change(ctx);
            }
            PopoverAction::HoverCardLeave => {
                if !ctx.ui.window.is_hovered(self.view.hover_card().root()) {
                    self.view
                        .hover_card_mut()
                        .hide(ctx.ui.window, &ctx.ui.theme);
                }
            }
            PopoverAction::ContextOpenX(tid) => {
                self.open_post_permalink(tid, ctx);
            }
            PopoverAction::ContextCopyText(tid) => {
                if let Some(tweet) = self.engine.post(tid) {
                    let (displayed, _) = tweet.raw.displayed();
                    ctx.host.set_clipboard(displayed.text.text.as_str());
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Success,
                        ctx.text("widget.x_feed.copied_toast"),
                    ));
                }
            }
            PopoverAction::ContextCopyLink(tid) => {
                if let Some(tweet) = self.engine.post(tid) {
                    let author = self.engine.author(tweet.primary_user_id);
                    let url = if author.is_fallback {
                        tweet_url("", tweet.primary_post_id)
                    } else {
                        author.permalink(tweet.primary_post_id)
                    };
                    ctx.host.set_clipboard(url.as_str());
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Success,
                        ctx.text("widget.x_feed.copied_toast"),
                    ));
                }
            }
            PopoverAction::ContextCopyHandle(tid) => {
                if let Some(tweet) = self.engine.post(tid) {
                    let author = self.engine.author(tweet.primary_user_id);
                    let handle = smol_str::format_smolstr!("@{}", author.username);
                    ctx.host.set_clipboard(handle.as_str());
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Success,
                        ctx.text("widget.x_feed.copied_toast"),
                    ));
                }
            }
            PopoverAction::ContextTranslate(tid) => {
                self.request_manual_translation(tid, &ctx.ui.theme);
            }
            PopoverAction::ContextFilterAuthor(tid) => {
                if let Some(tweet) = self.engine.post(tid) {
                    self.config.set_single_author_scope(tweet.primary_user_id);
                    self.apply_filter_change(ctx);
                }
            }
            PopoverAction::ContextToggleVip(tid) => {
                if let Some(tweet) = self.engine.post(tid) {
                    self.config.toggle_vip(tweet.primary_user_id);
                    self.apply_filter_change(ctx);
                }
            }
            PopoverAction::ContextToggleMute(tid) => {
                if let Some(tweet) = self.engine.post(tid) {
                    self.config.toggle_muted(tweet.primary_user_id);
                    self.apply_filter_change(ctx);
                }
            }
        }
        if let Some(fp) = self.view.filter_popover_mut() {
            fp.sync(ctx.ui.window, &self.config, &ctx.ui.theme);
        }
        if let Some(vp) = self.view.view_popover_mut() {
            vp.sync(ctx.ui.window, &self.config, &ctx.ui.theme);
        }
    }

    fn apply_search_change(&mut self) {
        self.filter.set_search_query(self.search_query.as_str());
        self.engine.rebuild_visible(&self.filter);
        self.view.set_scroll_y(0.0);
        self.heights_dirty = true;
        self.ui_dirty = true;
        self.queue_auto_translations();
    }

    fn apply_filter_change(&mut self, ctx: &mut WidgetContext<'_>) {
        self.config.normalize();
        self.filter = CompiledFilter::from_config(&self.config, self.search_query.as_str());
        self.engine.rebuild_visible(&self.filter);
        self.view.set_scroll_y(0.0);
        self.heights_dirty = true;
        self.ui_dirty = true;
        ctx.mark_config_dirty();
        self.queue_auto_translations();
    }

    fn toggle_pause(&mut self, ctx: &WidgetContext<'_>) {
        if self.paused {
            self.paused = false;
            self.view.set_scroll_y(0.0);
            self.flush_pending_to_top(ctx);
        } else {
            self.paused = true;
        }
    }

    fn flush_pending_to_top(&mut self, ctx: &WidgetContext<'_>) {
        let before_len = self.engine.visible_len();
        let flushed = self.engine.flush_pending(&self.filter);
        if !flushed.is_empty() {
            let now_s = ctx.ui.window.clock_s();
            let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
            for (tid, tier) in flushed {
                self.flash.trigger(tid, tier, now_s, reduce_motion);
            }
            self.heights_dirty = true;
            self.queue_auto_translations();
        } else if self.engine.visible_len() != before_len {
            self.heights_dirty = true;
            self.queue_auto_translations();
        }
    }

    fn open_post_permalink(&self, tid: u64, ctx: &WidgetContext<'_>) {
        if let Some(tweet) = self.engine.post(tid) {
            let author = self.engine.author(tweet.primary_user_id);
            let url = if author.is_fallback {
                tweet_url("", tweet.primary_post_id)
            } else {
                author.permalink(tweet.primary_post_id)
            };
            if is_safe_http_url(url.as_str()) {
                ctx.host.open_url(url.as_str());
            }
        }
    }

    fn open_media_or_video(&mut self, tid: u64, media_idx: usize, ctx: &mut WidgetContext<'_>) {
        let Some(tweet) = self.engine.post(tid).cloned() else {
            return;
        };
        let (displayed, _) = tweet.raw.displayed();
        let Some(item) = displayed.media.get(media_idx) else {
            return;
        };
        if item.kind == crate::engine::TweetMediaKind::Video
            && let Some(play_url) = item.action_url.as_ref()
            && is_safe_http_url(play_url.as_str())
        {
            ctx.host.open_url(play_url.as_str());
            return;
        }
        let author = self.engine.author(tweet.primary_user_id);
        let t_url = if author.is_fallback {
            tweet_url("", tweet.primary_post_id)
        } else {
            author.permalink(tweet.primary_post_id)
        };
        if let Some(prev) = self.lightbox.take() {
            prev.close(ctx.ui.window);
        }
        let lb = MediaLightbox::open(
            ctx.ui.window,
            displayed.media.to_vec(),
            media_idx,
            t_url,
            &self.media_cache,
            &ctx.host.language,
            &ctx.ui.theme,
        );
        self.lightbox = Some(lb);
        self.view.set_modal_open(true);
        self.request_active_media();
    }

    fn open_manage_accounts_dialog(&mut self, ctx: &mut WidgetContext<'_>, page: DialogPage) {
        if let Some(prev) = self.manage_dialog.take() {
            prev.close(ctx.ui.window);
        }
        let mut dialog =
            ManageAccountsDialog::open(ctx.ui.window, &ctx.host.language, &ctx.ui.theme);
        if page != DialogPage::Monitored {
            dialog.set_page(ctx.ui.window, page, &ctx.host.language, &ctx.ui.theme);
        }
        if let Some(svc) = self.service.as_mut() {
            dialog.set_loading_selections(true);
            svc.fetch_selections();
        }
        dialog.sync(
            ctx.ui.window,
            self.selections.as_ref(),
            self.selections_rev,
            &self.username_hints,
            (self.entitlements.as_ref(), self.session_quota),
            &self.media_cache,
            &ctx.host.language,
            &ctx.ui.theme,
        );
        self.manage_dialog = Some(dialog);
        self.view.set_modal_open(true);
        self.ui_dirty = true;
        self.request_active_media();
    }

    fn open_account_portal(&mut self, ctx: &WidgetContext<'_>) {
        if let Some(source) = self
            .source
            .clone()
            .or_else(|| ctx.host.service::<dyn KytrixDataSource>())
        {
            let url = source.account_portal_url();
            if is_safe_http_url(url) {
                ctx.host.open_url(url);
            }
        }
    }

    fn compute_empty_notice(&self) -> EmptyNoticeKind {
        if self.account_id.is_none() {
            return EmptyNoticeKind::SignedOut;
        }
        if !self.is_entitled() {
            return EmptyNoticeKind::EntitlementRequired;
        }
        if self.engine.visible_is_empty() {
            if self
                .selections
                .as_ref()
                .is_some_and(SelectionData::is_empty)
            {
                return EmptyNoticeKind::NoSelections;
            }
            if !self.engine.is_empty() {
                return EmptyNoticeKind::NoFilteredPosts;
            }
        }
        EmptyNoticeKind::None
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (
                WidgetStatusState::Waiting(NoticeSpec::new(LocalizedText::literal(
                    lang.text("widget.x_feed.logged_out"),
                ))),
                false,
            );
        }
        if let Some(err) = &self.error {
            let has_content = !self.engine.is_empty() && !err.is_entitlement_required();
            return (
                WidgetStatusState::Failed(err.to_failure_spec(lang)),
                has_content,
            );
        }
        if !self.engine.is_empty() || self.subscribed {
            (WidgetStatusState::Ready, true)
        } else {
            (WidgetStatusState::Connecting, false)
        }
    }

    pub fn flush_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        self.ui_dirty = false;
        let (vp_w, vp_h) = self.view.viewport_size(ctx.ui.window);
        let body_w = self.view.body_width(ctx.ui.window);
        self.last_vp_w = vp_w;
        self.last_vp_h = vp_h;
        self.last_body_w = body_w;

        if vp_w > 0.0 && (vp_w - self.last_measure_width).abs() > 1.0 {
            self.heights_dirty = true;
        }
        if self.heights_dirty {
            self.recompute_heights(ctx);
        }
        if self.measure_visible_heights(ctx) {
            self.list_rebind_dirty = true;
        }

        let (active_count, paused_count) = self
            .selections
            .as_ref()
            .map_or((0, 0), |s| (s.active_count(), s.paused_count()));
        let quota_limit = self.current_quota_limit();
        self.view.sync_toolbar(
            ctx.ui.window,
            &self.config,
            self.search_query.as_str(),
            (self.paused, active_count, paused_count, quota_limit),
            &ctx.host.language,
            &ctx.ui.theme,
        );

        let now_ms = self.clock.now_ms().as_i64();
        let tz = ctx.host.current_time_zone(ctx.reactive);
        let force_rebind = self.list_rebind_dirty;
        self.list_rebind_dirty = false;

        let prev_vis_range = self.view.visible_range();
        self.view.sync_list(
            ctx.ui.window,
            ListSyncArgs {
                engine: &self.engine,
                config: &self.config,
                filter: &self.filter,
                media_cache: &self.media_cache,
                translations: &self.translations,
                flash: &mut self.flash,
                now_ms,
                zone: tz,
                lang: &ctx.host.language,
                theme: &ctx.ui.theme,
                force_rebind,
            },
        );
        if self.view.visible_range() != prev_vis_range {
            self.request_active_media();
            self.queue_auto_translations();
        }

        self.view.sync_jump_pill(
            ctx.ui.window,
            &self.engine.pending_unread,
            &ctx.host.language,
            &ctx.ui.theme,
        );

        let notice = self.compute_empty_notice();
        self.view
            .sync_empty_notice(ctx.ui.window, notice, &ctx.host.language, &ctx.ui.theme);

        let _ = self.view.sync_popovers_alive(ctx.ui.window, &ctx.ui.theme);

        let mut dialog_range_changed = false;
        if let Some(d) = self.manage_dialog.as_mut() {
            let prev_dlg_range = d.visible_range();
            d.sync(
                ctx.ui.window,
                self.selections.as_ref(),
                self.selections_rev,
                &self.username_hints,
                (self.entitlements.as_ref(), self.session_quota),
                &self.media_cache,
                &ctx.host.language,
                &ctx.ui.theme,
            );
            dialog_range_changed = d.visible_range() != prev_dlg_range;
        }
        if dialog_range_changed {
            self.request_active_media();
        }

        self.sync_relative_clock_schedule(now_ms);

        if self.status_dirty {
            self.status_dirty = false;
            let (st, has_content) = self.current_status(&ctx.host.language);
            ctx.set_status(st, has_content);
        }
    }
}

impl Widget for XFeedWidget {
    type Config = XFeedConfig;
    type Warm = XFeedWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WIDGET_ID,
        "widget.names.x_feed",
        WidgetCategory::Intelligence,
        IconName::Globe,
        XFeedConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.x_feed")
    .with_min_size(340.0, 220.0)
    .with_sound_cues(X_FEED_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        config.normalize();

        mount_trailing_header(&mut ctx.ui, init.header_slot);

        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let clock: Arc<dyn XFeedClock> = ctx
            .host
            .service::<dyn XFeedClock>()
            .unwrap_or_else(|| Arc::new(SystemXFeedClock));

        let search_query = SmolStr::new_static("");
        let filter = CompiledFilter::from_config(&config, search_query.as_str());

        let mut selections = None;
        let mut session_quota = None;
        let mut scroll_y = 0.0f32;
        let mut paused = false;
        let mut engine = XFeedEngine::new();

        if let Some(warm) = init.warm
            && account_id.as_deref() == Some(warm.account_id.as_str())
        {
            selections = warm.selections;
            session_quota = warm.session_quota;
            scroll_y = warm.scroll_y;
            paused = warm.paused;
            engine = XFeedEngine::from_warm(warm.tweets, warm.profiles, &filter);
            if let Some(sel) = selections.as_ref() {
                for item in sel.selections() {
                    if let Some(profile) = item.profile.clone() {
                        engine.upsert_profile(profile);
                    }
                }
                if config.reconcile_selections(sel.selections()) {
                    let next_filter = CompiledFilter::from_config(&config, search_query.as_str());
                    engine.rebuild_visible(&next_filter);
                    ctx.mark_config_dirty();
                }
            }
        }

        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let translations = TranslationCache::new(
            crate::translate::TRANSLATION_CACHE_CAPACITY,
            target_language_for_locale(last_language),
        );

        let mut view = XFeedView::mount(&mut ctx.ui, init.body_slot, &ctx.host.language);
        view.set_scroll_y(scroll_y);

        let mut widget = Self {
            config,
            search_query,
            engine,
            filter,
            media_cache: MediaCache::new(),
            translations,
            alerts: AlertEngine::new(),
            flash: XFeedFlashTracker::new(),
            service: None,
            source: None,
            clock,
            view,
            manage_dialog: None,
            lightbox: None,
            account_id,
            last_account_gen,
            selections,
            selections_rev: 1,
            username_hints: AHashMap::new(),
            entitlements: None,
            session_quota,
            translator_availability: LocalTranslationStatus::Unavailable,
            paused,
            subscribed: false,
            error: None,
            last_language,
            last_time_zone,
            last_measure_width: 0.0,
            last_vp_w: 0.0,
            last_vp_h: 0.0,
            last_body_w: 0.0,
            next_rel_tick_ms: None,
            heights_dirty: true,
            list_rebind_dirty: true,
            status_dirty: true,
            ui_dirty: true,
        };

        let keep_existing = !widget.engine.is_empty();
        widget.start_for_current_account(ctx, keep_existing);
        widget.flush_ui(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let cur_gen = ctx.host.account.generation();
        if cur_gen != self.last_account_gen {
            self.last_account_gen = cur_gen;
            self.account_id = ctx.host.account.current();
            self.start_for_current_account(ctx, false);
            self.ui_dirty = true;
        }

        let cur_lang = ctx.host.language.current();
        let cur_tz = ctx.host.current_time_zone(ctx.reactive);
        if cur_lang != self.last_language || cur_tz != self.last_time_zone {
            let lang_changed = cur_lang != self.last_language;
            self.last_language = cur_lang;
            self.last_time_zone = cur_tz;
            if lang_changed {
                self.translations
                    .set_current_target_lang(target_language_for_locale(cur_lang));
                self.queue_auto_translations();
            }
            self.heights_dirty = true;
            self.list_rebind_dirty = true;
            self.status_dirty = true;
            self.ui_dirty = true;
        }

        self.drain_async_inputs(ctx);
        let acted_ui = self.process_ui_actions(ctx);
        if acted_ui {
            self.ui_dirty = true;
        }

        if self.view.has_open_popovers()
            && self.view.sync_popovers_alive(ctx.ui.window, &ctx.ui.theme)
        {
            self.ui_dirty = true;
        }

        let (vp_w, vp_h) = self.view.viewport_size(ctx.ui.window);
        let body_w = self.view.body_width(ctx.ui.window);
        if (vp_w - self.last_vp_w).abs() > 0.5
            || (vp_h - self.last_vp_h).abs() > 0.5
            || (body_w - self.last_body_w).abs() > 0.5
        {
            self.ui_dirty = true;
        }

        let dialog_dirty = self
            .manage_dialog
            .as_ref()
            .is_some_and(|d| d.needs_sync(ctx.ui.window, self.selections_rev, self.last_language));

        if !self.ui_dirty
            && !self.heights_dirty
            && !self.list_rebind_dirty
            && !self.status_dirty
            && !dialog_dirty
        {
            return;
        }

        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if matches!(self.error, Some(ref e) if e.is_entitlement_required()) {
            self.open_account_portal(ctx);
            return;
        }
        let keep_existing = !self.engine.is_empty();
        self.start_for_current_account(ctx, keep_existing);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let next_lang = ctx.host.language.current();
        if next_lang != self.last_language {
            self.last_language = next_lang;
            self.translations
                .set_current_target_lang(target_language_for_locale(next_lang));
            self.queue_auto_translations();
            self.heights_dirty = true;
        }
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.list_rebind_dirty = true;
        self.status_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        if self.engine.is_empty() && self.selections.is_none() {
            return None;
        }
        Some(XFeedWarm {
            account_id,
            selections: self.selections.clone(),
            session_quota: self.session_quota,
            tweets: self.engine.to_warm_tweets(),
            profiles: self.engine.profiles_clone(),
            scroll_y: self.view.scroll_y(),
            paused: self.paused,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(svc) = self.service.as_mut() {
            svc.shutdown();
        }
        let _ = self.view.dismiss_popovers(ctx.ui.window, &ctx.ui.theme);
        self.view.hover_card_mut().unmount(ctx.ui.window);
        if let Some(d) = self.manage_dialog.take() {
            d.close(ctx.ui.window);
        }
        if let Some(lb) = self.lightbox.take() {
            lb.close(ctx.ui.window);
        }
    }
}
