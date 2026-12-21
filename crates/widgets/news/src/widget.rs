use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashSet;
use data_core::{
    download::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{domains::NewsItem, ports::KytrixDataSource};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::feedback::{ToastItem, ToastTone},
    kit::icon::IconName,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    header::mount_trailing_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
};

use crate::{
    alerts::NewsAlertEngine,
    clock::{NewsClock, SystemNewsClock, next_relative_bucket_boundary_ms},
    config::{DEFAULT_SPLITTER_RATIO, NewsConfig, NewsWarm, clamp_splitter_ratio},
    engine::{DisplayRow, IndexedNewsItem, NewsEngine},
    flash::{NewsFlashKind, NewsFlashTracker},
    inspector::{
        INSPECTOR_DOCK_BREAKPOINT_PX, InspectorAction, InspectorRenderData, format_copy_payload,
    },
    service::{NewsError, NewsService, NewsStreamMessage},
    sound::{NEWS_SOUND_CUES, NewsSoundThrottle},
    text::CompiledKeywordRules,
    translation::{NewsTranslationController, TranslationEntryState},
    view::{NewsUiAction, NewsViewDom},
};

const MAX_PENDING_PAUSED_FLASHES: usize = 64;

pub struct NewsWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    config: NewsConfig,
    engine: NewsEngine,
    service: NewsService,
    alerts: NewsAlertEngine,
    sound_throttle: NewsSoundThrottle,
    flash_tracker: NewsFlashTracker,
    translations: NewsTranslationController,
    keyword_rules: CompiledKeywordRules,
    clock: Arc<dyn NewsClock>,
    zone: UtcOffset,
    locale: Locale,
    search_query: SmolStr,
    search_query_lower: String,
    selected_wire_id: Option<SmolStr>,
    inspector_open: bool,
    scroll_y: f32,
    active_account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_synced_ms: Option<i64>,
    last_error: Option<NewsError>,
    entitled: Option<bool>,
    translation_status: LocalTranslationStatus,
    manual_translation_ids: AHashSet<SmolStr>,
    deferred_manual_ids: AHashSet<SmolStr>,
    active_auto_batch_ids: Vec<SmolStr>,
    pending_paused_flashes: Vec<(SmolStr, NewsFlashKind)>,
    had_active_flash: bool,
    pending_warm_inspector_open: bool,
    next_rel_tick_ms: Option<i64>,
    last_viewport_width: f32,
    last_viewport_height: f32,
    projection_dirty: bool,
    toolbar_dirty: bool,
    feed_dirty: bool,
    inspector_dirty: bool,
    popover_dirty: bool,
    status_dirty: bool,
    pending_actions: Rc<RefCell<Vec<NewsUiAction>>>,
    view: Option<NewsViewDom>,
}

impl NewsWidget {
    fn resolve_clock(&mut self, ctx: &WidgetContext<'_>) {
        if let Some(clock) = ctx.host.service::<dyn NewsClock>() {
            self.clock = clock;
        }
    }

    fn purge_for_account_change(&mut self, ctx: &mut WidgetContext<'_>) {
        self.service.stop_all();
        self.engine.clear();
        self.flash_tracker.clear();
        self.pending_paused_flashes.clear();
        self.had_active_flash = false;
        self.alerts.reset();
        self.sound_throttle.reset();
        self.translations.clear();
        self.manual_translation_ids.clear();
        self.deferred_manual_ids.clear();
        self.active_auto_batch_ids.clear();
        self.pending_warm_inspector_open = false;
        self.selected_wire_id = None;
        self.inspector_open = false;
        self.search_query = SmolStr::default();
        self.search_query_lower.clear();
        self.scroll_y = 0.0;
        self.last_synced_ms = None;
        self.last_error = None;
        self.entitled = None;
        self.next_rel_tick_ms = None;
        self.projection_dirty = true;
        self.toolbar_dirty = true;
        self.feed_dirty = true;
        self.inspector_dirty = true;
        self.popover_dirty = true;
        self.status_dirty = true;

        if let Some(view) = &mut self.view {
            view.close_popovers(ctx.ui.window);
            view.invalidate_slot_contents();
        }

        self.start_backend_streams(ctx);
    }

    fn start_backend_streams(&mut self, ctx: &WidgetContext<'_>) {
        if self.active_account_id.is_none() {
            return;
        }
        if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
            self.service.start_entitlements(source);
        }
        if let Some(tr_svc) = ctx.host.service::<dyn LocalTranslationService>() {
            self.translation_status = tr_svc.status();
            self.service.start_translation_status(tr_svc);
        }
    }

    fn current_scroll_anchor(&self) -> Option<(SmolStr, f32)> {
        if self.scroll_y <= 0.5 || self.engine.rows.is_empty() {
            return None;
        }
        let idx = self
            .engine
            .row_offsets
            .partition_point(|&offset| offset <= self.scroll_y);
        for candidate in idx..self.engine.rows.len() {
            if let DisplayRow::Item { wire_id, .. } = &self.engine.rows[candidate] {
                let rel_offset = self
                    .engine
                    .row_offsets
                    .get(candidate)
                    .copied()
                    .unwrap_or(self.scroll_y)
                    - self.scroll_y;
                return Some((wire_id.clone(), rel_offset));
            }
        }
        let back_end = idx.min(self.engine.rows.len());
        for candidate in (0..back_end).rev() {
            if let DisplayRow::Item { wire_id, .. } = &self.engine.rows[candidate] {
                let rel_offset = self
                    .engine
                    .row_offsets
                    .get(candidate)
                    .copied()
                    .unwrap_or(self.scroll_y)
                    - self.scroll_y;
                return Some((wire_id.clone(), rel_offset));
            }
        }
        None
    }

    fn process_ui_actions(&mut self, ctx: &mut WidgetContext<'_>) -> bool {
        let actions: Vec<NewsUiAction> = {
            let mut q = self.pending_actions.borrow_mut();
            if q.is_empty() {
                return false;
            }
            std::mem::take(&mut *q)
        };

        let tr = ctx.host.language.translate();

        for action in actions {
            match action {
                NewsUiAction::QuickCategory(cat) => {
                    let mask = cat.to_mask();
                    if self.config.categories != mask {
                        self.config.categories = mask;
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::SearchChanged(q) => {
                    if self.search_query != q {
                        self.search_query_lower = q.trim().to_lowercase();
                        self.search_query = q;
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.inspector_dirty = true;
                        if let Some(view) = &mut self.view {
                            view.invalidate_slot_contents();
                        }
                    }
                }
                NewsUiAction::ViewModeChanged(mode) => {
                    if self.config.view_mode != mode {
                        self.config.view_mode = mode;
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::TogglePause => {
                    let next_paused = !self.engine.paused;
                    self.set_paused_state(next_paused, ctx);
                }
                NewsUiAction::ToggleAutoTranslate => {
                    self.config.auto_translate = !self.config.auto_translate;
                    if !self.config.auto_translate {
                        self.service.cancel_translation_batch();
                        self.active_auto_batch_ids.clear();
                        self.translations.invalidate_generation();
                        for wire_id in self.manual_translation_ids.iter().cloned() {
                            if self.translation_status.is_ready() {
                                self.translations.enqueue_manual(wire_id, self.locale);
                            }
                        }
                        self.projection_dirty = true;
                    }
                    self.toolbar_dirty = true;
                    self.feed_dirty = true;
                    self.inspector_dirty = true;
                    if let Some(view) = &mut self.view {
                        view.invalidate_slot_contents();
                    }
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleFilterPopover => {
                    let channels = self.engine.channel_registry.active_channels();
                    if let Some(view) = &mut self.view {
                        view.toggle_filter_popover(&mut ctx.ui, tr, &channels, &self.config);
                        self.toolbar_dirty = true;
                    }
                }
                NewsUiAction::ToggleAlertsPopover => {
                    if let Some(view) = &mut self.view {
                        view.toggle_alerts_popover(&mut ctx.ui, tr, &self.config);
                        self.toolbar_dirty = true;
                    }
                }
                NewsUiAction::ToggleCategoryFlag(kind) => {
                    self.config.categories = self.config.categories.toggle(kind);
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleSourceFlag(source) => {
                    self.config.sources = self.config.sources.toggle(source);
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::SetSelectedChannels(channels) => {
                    self.config.selected_channels = channels;
                    self.config.normalize();
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleOnlyBookmarked => {
                    self.config.only_bookmarked = !self.config.only_bookmarked;
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleOnlyPriority => {
                    self.config.only_priority = !self.config.only_priority;
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleDedupEnabled => {
                    self.config.dedup_enabled = !self.config.dedup_enabled;
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::UnblockChannel(ch) => {
                    if self.config.unblock_channel(ch.as_str()) {
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::AddExcludedKeyword(kw) => {
                    if self.config.add_excluded_keyword(kw.as_str()) {
                        self.keyword_rules = CompiledKeywordRules::from_config(&self.config);
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        ctx.mark_config_dirty();
                    }
                    self.popover_dirty = true;
                }
                NewsUiAction::RemoveExcludedKeyword(kw) => {
                    if self.config.remove_excluded_keyword(kw.as_str()) {
                        self.keyword_rules = CompiledKeywordRules::from_config(&self.config);
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::ResetFilters => {
                    self.config.reset_filters();
                    self.keyword_rules = CompiledKeywordRules::from_config(&self.config);
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    if let Some(view) = &mut self.view {
                        view.invalidate_slot_contents();
                    }
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleSoundEnabled => {
                    self.config.alerts.sound_enabled = !self.config.alerts.sound_enabled;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleToastEnabled => {
                    self.config.alerts.toast_enabled = !self.config.alerts.toast_enabled;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::SetAlertScope(scope) => {
                    self.config.alerts.scope = scope;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleBreakingEnabled => {
                    self.config.alerts.breaking_enabled = !self.config.alerts.breaking_enabled;
                    self.projection_dirty = true;
                    self.feed_dirty = true;
                    self.inspector_dirty = true;
                    self.popover_dirty = true;
                    if let Some(view) = &mut self.view {
                        view.invalidate_slot_contents();
                    }
                    ctx.mark_config_dirty();
                }
                NewsUiAction::AddWatchKeyword(kw) => {
                    if self.config.add_watch_keyword(kw.as_str()) {
                        self.keyword_rules = CompiledKeywordRules::from_config(&self.config);
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                        if let Some(view) = &mut self.view {
                            view.invalidate_slot_contents();
                        }
                        ctx.mark_config_dirty();
                    }
                    self.popover_dirty = true;
                }
                NewsUiAction::RemoveWatchKeyword(kw) => {
                    if self.config.remove_watch_keyword(kw.as_str()) {
                        self.keyword_rules = CompiledKeywordRules::from_config(&self.config);
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                        self.popover_dirty = true;
                        if let Some(view) = &mut self.view {
                            view.invalidate_slot_contents();
                        }
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::SelectRow(wire_id) | NewsUiAction::OpenRowDetail(wire_id) => {
                    let was_open = self.inspector_open;
                    self.selected_wire_id = Some(wire_id);
                    self.inspector_open = true;
                    if !was_open && self.last_viewport_width >= INSPECTOR_DOCK_BREAKPOINT_PX {
                        self.projection_dirty = true;
                    }
                    self.feed_dirty = true;
                    self.inspector_dirty = true;
                }
                NewsUiAction::ToggleBookmark(wire_id) => {
                    self.engine.toggle_bookmark(wire_id.as_str());
                    if self.config.only_bookmarked {
                        self.projection_dirty = true;
                    }
                    self.feed_dirty = true;
                    self.inspector_dirty = true;
                }
                NewsUiAction::ToggleRowTranslation(wire_id) => {
                    self.handle_translate_or_toggle(wire_id);
                }
                NewsUiAction::CopyRow(wire_id) => {
                    self.copy_wire_to_clipboard(ctx, tr, wire_id.as_str());
                }
                NewsUiAction::OpenRowUrl(url) => {
                    ctx.host.open_url(url.as_str());
                }
                NewsUiAction::BlockChannel(ch) => {
                    if self.config.block_channel(ch.as_str()) {
                        if let Some(selected_id) = self.selected_wire_id.as_deref()
                            && self.engine.get_by_id(selected_id).is_some_and(|it| {
                                it.raw.channel.as_deref().is_some_and(|item_ch| {
                                    item_ch.eq_ignore_ascii_case(ch.as_str())
                                })
                            })
                        {
                            self.selected_wire_id = None;
                            self.inspector_open = false;
                            self.inspector_dirty = true;
                        }
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.popover_dirty = true;
                        let msg = tr.format(
                            "widget.news.channel_blocked_toast",
                            &[("channel", &ch.as_str())],
                        );
                        ctx.host.push_toast(ToastItem::new(ToastTone::Info, msg));
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::JumpToNew => {
                    if self.engine.paused {
                        self.set_paused_state(false, ctx);
                    }
                    self.scroll_y = 0.0;
                    self.engine.clear_unseen_above();
                    self.feed_dirty = true;
                }
                NewsUiAction::ScrollTo(y) => {
                    self.set_scroll_y(y, ctx.ui.window);
                }
                NewsUiAction::ScrollDelta(delta) => {
                    self.set_scroll_y(self.scroll_y + delta, ctx.ui.window);
                }
                NewsUiAction::DragSplitter(ratio) => {
                    self.config.splitter_ratio = clamp_splitter_ratio(ratio);
                    self.projection_dirty = true;
                    self.inspector_dirty = true;
                }
                NewsUiAction::CommitSplitter(ratio) => {
                    self.config.splitter_ratio = clamp_splitter_ratio(ratio);
                    self.projection_dirty = true;
                    self.inspector_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ResetSplitter => {
                    self.config.splitter_ratio = DEFAULT_SPLITTER_RATIO;
                    self.projection_dirty = true;
                    self.inspector_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::KeyArrowUp => {
                    self.move_selection(-1, ctx.ui.window);
                }
                NewsUiAction::KeyArrowDown => {
                    self.move_selection(1, ctx.ui.window);
                }
                NewsUiAction::KeyEnter => {
                    if self.selected_wire_id.is_none() {
                        self.selected_wire_id = self.first_visible_item_id();
                    }
                    if self.selected_wire_id.is_some() {
                        let was_open = self.inspector_open;
                        self.inspector_open = true;
                        if !was_open && self.last_viewport_width >= INSPECTOR_DOCK_BREAKPOINT_PX {
                            self.projection_dirty = true;
                        }
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                    }
                }
                NewsUiAction::KeyEscape => {
                    if let Some(view) = &mut self.view
                        && (view.filter_popover_open() || view.alerts_popover_open())
                    {
                        view.close_popovers(ctx.ui.window);
                        self.toolbar_dirty = true;
                    } else if self.inspector_open {
                        self.inspector_open = false;
                        if self.last_viewport_width >= INSPECTOR_DOCK_BREAKPOINT_PX {
                            self.projection_dirty = true;
                        }
                        self.inspector_dirty = true;
                    } else if !self.search_query.is_empty() {
                        self.search_query = SmolStr::default();
                        self.search_query_lower.clear();
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        if let Some(view) = &mut self.view {
                            view.invalidate_slot_contents();
                        }
                    }
                }
                NewsUiAction::FocusSearch => {
                    if let Some(view) = &self.view {
                        view.focus_search(ctx.ui.window);
                    }
                }
                NewsUiAction::ContextMenu { wire_id, position } => {
                    if let Some(item) = self.engine.get_by_id(wire_id.as_str())
                        && let Some(view) = &self.view
                    {
                        let is_bookmarked = self.engine.is_bookmarked(wire_id.as_str());
                        let url = item.urls.first().cloned();
                        let channel = item.raw.channel.clone();
                        let tr_state = self.translations.state_for(wire_id.as_str(), self.locale);
                        let is_translated_showing =
                            matches!(tr_state, TranslationEntryState::Ready(_))
                                && !self.translations.is_showing_original(wire_id.as_str());
                        view.open_row_context_menu(
                            &mut ctx.ui,
                            position,
                            wire_id,
                            is_bookmarked,
                            url.is_some(),
                            url,
                            channel,
                            is_translated_showing,
                            tr,
                        );
                    }
                }
                NewsUiAction::Inspector(act) => match act {
                    InspectorAction::Prev => self.move_selection(-1, ctx.ui.window),
                    InspectorAction::Next => self.move_selection(1, ctx.ui.window),
                    InspectorAction::ToggleBookmark(id) => {
                        self.engine.toggle_bookmark(id.as_str());
                        if self.config.only_bookmarked {
                            self.projection_dirty = true;
                        }
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                    }
                    InspectorAction::TranslateOrToggle(id) => {
                        self.handle_translate_or_toggle(id);
                    }
                    InspectorAction::Copy(id) => {
                        self.copy_wire_to_clipboard(ctx, tr, id.as_str());
                    }
                    InspectorAction::OpenUrl(url) => {
                        ctx.host.open_url(url.as_str());
                    }
                    InspectorAction::Close => {
                        if self.inspector_open {
                            self.inspector_open = false;
                            if self.last_viewport_width >= INSPECTOR_DOCK_BREAKPOINT_PX {
                                self.projection_dirty = true;
                            }
                            self.inspector_dirty = true;
                        }
                    }
                },
            }
        }
        true
    }

    fn set_paused_state(&mut self, paused: bool, ctx: &WidgetContext<'_>) {
        if paused {
            self.engine.set_paused(true);
            self.toolbar_dirty = true;
            self.feed_dirty = true;
            return;
        }
        self.engine.set_paused(false);
        let outcome = self.engine.flush_paused(self.zone, &self.keyword_rules);
        if !outcome.inserted_wire_ids.is_empty() {
            let was_scrolled = self.scroll_y > 1.0;
            let anchor = self.current_scroll_anchor();
            self.apply_projection_rebuild(ctx);
            if was_scrolled {
                self.engine.update_unseen_above_for_arrivals(
                    &outcome.inserted_wire_ids,
                    anchor.as_ref().map(|(id, _)| id.as_str()),
                );
            }
            let now_s = ctx.ui.window.clock_s();
            let reduce_motion = ctx.ui.window.reduce_motion();
            for (wire_id, kind) in self.pending_paused_flashes.drain(..) {
                if outcome.inserted_wire_ids.iter().any(|id| id == &wire_id) {
                    self.flash_tracker
                        .trigger(wire_id, kind, now_s, reduce_motion);
                }
            }
        } else {
            self.pending_paused_flashes.clear();
        }
        self.toolbar_dirty = true;
        self.feed_dirty = true;
    }

    fn handle_translate_or_toggle(&mut self, wire_id: SmolStr) {
        match self.translations.state_for(wire_id.as_str(), self.locale) {
            TranslationEntryState::Ready(_) => {
                self.translations.toggle_show_original(wire_id.as_str());
                self.feed_dirty = true;
                self.inspector_dirty = true;
                if let Some(view) = &mut self.view {
                    view.invalidate_slot_contents();
                }
            }
            TranslationEntryState::Pending => {}
            TranslationEntryState::Idle | TranslationEntryState::Failed(_) => {
                self.manual_translation_ids.insert(wire_id.clone());
                if self.translation_status.is_ready() {
                    self.translations.enqueue_manual(wire_id, self.locale);
                } else if matches!(self.translation_status, LocalTranslationStatus::Loading) {
                    self.deferred_manual_ids.insert(wire_id);
                }
                self.feed_dirty = true;
                self.inspector_dirty = true;
                if let Some(view) = &mut self.view {
                    view.invalidate_slot_contents();
                }
            }
        }
    }

    fn copy_wire_to_clipboard(&self, ctx: &mut WidgetContext<'_>, tr: &Translate, wire_id: &str) {
        if let Some(item) = self.engine.get_by_id(wire_id) {
            let payload = format_copy_payload(item, tr);
            ctx.host.set_clipboard(&payload);
            ctx.host.push_toast(ToastItem::new(
                ToastTone::Success,
                tr.text("widget.news.copied_toast"),
            ));
        }
    }

    fn set_scroll_y(&mut self, raw_y: f32, window: &ui::app::Window) {
        let max_scroll = if let Some(view) = &self.view {
            let (_, vp_h) = view.feed_viewport_size(window);
            (self.engine.total_height - vp_h).max(0.0)
        } else {
            self.engine.total_height.max(0.0)
        };
        let safe_y = if raw_y.is_finite() { raw_y } else { 0.0 };
        let clamped = safe_y.clamp(0.0, max_scroll);
        if (clamped - self.scroll_y).abs() > 0.01 {
            self.scroll_y = clamped;
            if clamped <= 1.0 && self.engine.unseen_above_count > 0 {
                self.engine.clear_unseen_above();
            }
            self.feed_dirty = true;
        }
    }

    fn first_visible_item_id(&self) -> Option<SmolStr> {
        self.engine.rows.iter().find_map(|r| match r {
            DisplayRow::Item { wire_id, .. } => Some(wire_id.clone()),
            DisplayRow::DayHeader { .. } => None,
        })
    }

    fn move_selection(&mut self, delta: isize, window: &ui::app::Window) {
        let item_rows: Vec<(usize, &SmolStr)> = self
            .engine
            .rows
            .iter()
            .enumerate()
            .filter_map(|(idx, r)| match r {
                DisplayRow::Item { wire_id, .. } => Some((idx, wire_id)),
                DisplayRow::DayHeader { .. } => None,
            })
            .collect();
        if item_rows.is_empty() {
            return;
        }
        let next_pos = match self.selected_wire_id.as_deref() {
            Some(cur) => match item_rows.iter().position(|(_, id)| id.as_str() == cur) {
                Some(pos) => {
                    let target = (pos as isize + delta).clamp(0, item_rows.len() as isize - 1);
                    target as usize
                }
                None => 0,
            },
            None => 0,
        };
        let (row_idx, wire_id) = item_rows[next_pos];
        let next_id = wire_id.clone();
        if self.selected_wire_id.as_ref() != Some(&next_id) {
            self.selected_wire_id = Some(next_id);
            self.feed_dirty = true;
            self.inspector_dirty = true;
            self.ensure_row_visible(row_idx, window);
        }
    }

    fn ensure_row_visible(&mut self, row_idx: usize, window: &ui::app::Window) {
        let Some(view) = &self.view else {
            return;
        };
        let (_, vp_h) = view.feed_viewport_size(window);
        let row_top = self.engine.row_offsets.get(row_idx).copied().unwrap_or(0.0);
        let row_h = self.engine.row_heights.get(row_idx).copied().unwrap_or(0.0);
        let row_bottom = row_top + row_h;
        if row_top < self.scroll_y {
            self.set_scroll_y(row_top, window);
        } else if row_bottom > self.scroll_y + vp_h {
            self.set_scroll_y(row_bottom - vp_h, window);
        }
    }

    fn prev_next_flags(&self) -> (bool, bool) {
        let Some(selected) = self.selected_wire_id.as_deref() else {
            return (false, false);
        };
        let mut seen_selected = false;
        let mut has_prev = false;
        let mut has_next = false;
        for row in &self.engine.rows {
            if let DisplayRow::Item { wire_id, .. } = row {
                if wire_id.as_str() == selected {
                    seen_selected = true;
                } else if !seen_selected {
                    has_prev = true;
                } else {
                    has_next = true;
                    break;
                }
            }
        }
        (has_prev, has_next)
    }

    fn drain_streams(&mut self, ctx: &mut WidgetContext<'_>, now_ms: i64) -> bool {
        let mut any = false;

        for ent in self.service.drain_entitlements() {
            any = true;
            let allowed = ent.as_ref().is_some_and(|e| e.features.news);
            if self.entitled != Some(allowed) {
                self.entitled = Some(allowed);
                if allowed {
                    self.last_error = None;
                    if !self.service.is_news_running()
                        && let Some(source) = ctx.host.service::<dyn KytrixDataSource>()
                    {
                        self.service.start_news(source);
                    }
                } else {
                    self.service.stop_news();
                    self.last_error = Some(NewsError::EntitlementRequired);
                }
                self.status_dirty = true;
            }
        }

        let messages = self.service.drain_news();
        for msg in messages {
            any = true;
            match msg {
                NewsStreamMessage::Connecting => {
                    self.status_dirty = true;
                }
                NewsStreamMessage::Active => {
                    self.last_error = None;
                    self.status_dirty = true;
                }
                NewsStreamMessage::Snapshot(items) => {
                    self.engine
                        .ingest_snapshot(items, self.zone, &self.keyword_rules);
                    let baseline: Vec<&str> = self
                        .engine
                        .items
                        .iter()
                        .map(|it| it.wire_id.as_str())
                        .collect();
                    self.alerts.seed_baseline(baseline);
                    self.last_synced_ms = Some(now_ms);
                    self.last_error = None;
                    self.projection_dirty = true;
                    self.feed_dirty = true;
                    self.popover_dirty = true;
                    self.status_dirty = true;
                }
                NewsStreamMessage::LiveBatch(items) => {
                    self.handle_live_batch(ctx, items, now_ms);
                }
                NewsStreamMessage::Failed(err) => {
                    self.last_error = Some(err);
                    self.status_dirty = true;
                }
            }
        }

        for status in self.service.drain_translation_status() {
            any = true;
            if self.translation_status != status {
                let was_ready = self.translation_status.is_ready();
                self.translation_status = status;
                if !was_ready && status.is_ready() {
                    let pending_manual: Vec<SmolStr> = self.deferred_manual_ids.drain().collect();
                    for wire_id in pending_manual {
                        self.translations.enqueue_manual(wire_id, self.locale);
                    }
                } else if was_ready && !status.is_ready() {
                    let had_pending = self.translations.pending_len() > 0;
                    self.service.cancel_translation_batch();
                    self.active_auto_batch_ids.clear();
                    self.translations.invalidate_generation();
                    if had_pending {
                        self.projection_dirty = true;
                    }
                    if let Some(view) = &mut self.view {
                        view.invalidate_slot_contents();
                    }
                }
                self.inspector_dirty = true;
                self.feed_dirty = true;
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
                &done.wire_ids,
                done.result,
            ) {
                self.projection_dirty = true;
                self.feed_dirty = true;
                self.inspector_dirty = true;
                if let Some(view) = &mut self.view {
                    view.invalidate_slot_contents();
                }
            }
        }

        any
    }

    fn handle_live_batch(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        items: Vec<NewsItem>,
        now_ms: i64,
    ) {
        self.last_synced_ms = Some(now_ms);
        let tr = ctx.host.language.translate();

        if self.engine.paused {
            let staged = self
                .engine
                .stage_paused(items, self.zone, &self.keyword_rules);
            let refs: Vec<&IndexedNewsItem> = staged.iter().collect();
            let mut batch =
                self.alerts
                    .evaluate_live_batch(&refs, &self.config, &self.keyword_rules, tr);
            for flash in batch.flash_items.drain(..) {
                if self.pending_paused_flashes.len() >= MAX_PENDING_PAUSED_FLASHES {
                    self.pending_paused_flashes.remove(0);
                }
                self.pending_paused_flashes.push(flash);
            }
            self.dispatch_alerts(ctx, batch, now_ms);
            self.feed_dirty = true;
            return;
        }

        let was_scrolled = self.scroll_y > 1.0;
        let anchor = self.current_scroll_anchor();
        let outcome = self
            .engine
            .ingest_live(items, self.zone, &self.keyword_rules);
        if !outcome.inserted_wire_ids.is_empty() {
            self.apply_projection_rebuild(ctx);
            if was_scrolled {
                self.engine.update_unseen_above_for_arrivals(
                    &outcome.inserted_wire_ids,
                    anchor.as_ref().map(|(id, _)| id.as_str()),
                );
            }
            self.popover_dirty = true;
        } else {
            self.feed_dirty = true;
        }

        let refs: Vec<&IndexedNewsItem> = outcome
            .inserted_wire_ids
            .iter()
            .filter_map(|id| self.engine.get_by_id(id.as_str()))
            .collect();
        let batch = self
            .alerts
            .evaluate_live_batch(&refs, &self.config, &self.keyword_rules, tr);
        self.dispatch_alerts(ctx, batch, now_ms);
    }

    fn dispatch_alerts(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        batch: crate::alerts::NewsAlertBatch,
        now_ms: i64,
    ) {
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.window.reduce_motion();
        for (wire_id, kind) in batch.flash_items {
            self.flash_tracker
                .trigger(wire_id, kind, now_s, reduce_motion);
        }
        if let Some(tone) = batch.highest_tone
            && self.sound_throttle.allow_and_record(tone, now_ms)
            && let Some(audio) = ctx.host.audio()
        {
            audio.play_cue(tone.cue_id().as_str());
        }
        if let Some(toast) = batch.toast {
            ctx.host.push_toast(toast);
        }
    }

    fn schedule_translations(&mut self, ctx: &WidgetContext<'_>) {
        if !self.translation_status.is_ready() {
            return;
        }
        let Some(tr_svc) = ctx.host.service::<dyn LocalTranslationService>() else {
            return;
        };
        let translator: Arc<dyn LocalTranslator> = tr_svc;

        if self.config.auto_translate
            && let Some(view) = &self.view
        {
            let (_, vp_h) = view.feed_viewport_size(ctx.ui.window);
            let visible = self.engine.visible_window(self.scroll_y, vp_h, 0);
            let locale = self.locale;
            let mut visible_set = AHashSet::new();
            let visible_ids: Vec<(SmolStr, bool)> = visible
                .filter_map(|idx| match self.engine.rows.get(idx) {
                    Some(DisplayRow::Item { wire_id, .. }) => {
                        visible_set.insert(wire_id.clone());
                        let item = self.engine.get_by_id(wire_id.as_str())?;
                        let needs = match locale {
                            Locale::En => item.needs_tr_en,
                            Locale::ZhCn => item.needs_tr_zh,
                        };
                        Some((wire_id.clone(), needs))
                    }
                    _ => None,
                })
                .collect();
            self.translations.retain_auto_queue(&visible_set);
            if self.service.is_translation_batch_in_flight()
                && !self.active_auto_batch_ids.is_empty()
                && !self
                    .active_auto_batch_ids
                    .iter()
                    .any(|id| visible_set.contains(id))
            {
                self.service.cancel_translation_batch();
                self.active_auto_batch_ids.clear();
                self.translations.invalidate_generation();
                for wire_id in self.manual_translation_ids.iter().cloned() {
                    self.translations.enqueue_manual(wire_id, locale);
                }
                if let Some(view) = &mut self.view {
                    view.invalidate_slot_contents();
                }
                self.projection_dirty = true;
            }
            for (wire_id, needs) in visible_ids {
                self.translations.enqueue_auto(wire_id, needs, locale);
            }
        }

        if !self.service.is_translation_batch_in_flight()
            && let Some(req) = self.translations.take_next_batch(self.locale, |id| {
                self.engine
                    .get_by_id(id)
                    .map(|it| (it.raw.title.clone(), it.raw.content.clone()))
            })
        {
            let auto_only = req
                .wire_ids
                .iter()
                .all(|id| !self.manual_translation_ids.contains(id));
            if auto_only {
                self.active_auto_batch_ids = req.wire_ids.clone();
            } else {
                self.active_auto_batch_ids.clear();
            }
            self.service.start_translation_batch(translator, req);
            if let Some(view) = &mut self.view {
                view.invalidate_slot_contents();
            }
            self.apply_projection_rebuild(ctx);
        } else if self.projection_dirty {
            self.apply_projection_rebuild(ctx);
        }
    }

    fn apply_projection_rebuild(&mut self, ctx: &WidgetContext<'_>) {
        let container_w = self.view.as_ref().map_or(self.last_viewport_width, |v| {
            v.container_width(ctx.ui.window)
        });
        let feed_w = if self.inspector_open && container_w >= INSPECTOR_DOCK_BREAKPOINT_PX {
            (container_w * clamp_splitter_ratio(self.config.splitter_ratio))
                .round()
                .max(180.0)
        } else {
            container_w.max(240.0)
        };
        let anchor = self.current_scroll_anchor();
        let adjusted_scroll = self.engine.rebuild_projection(
            &self.config,
            self.search_query_lower.as_str(),
            feed_w,
            self.zone,
            &self.translations,
            &ctx.ui.theme,
            anchor.as_ref().map(|(id, off)| (id.as_str(), *off)),
            self.locale,
        );
        if let Some(next_y) = adjusted_scroll {
            self.scroll_y = next_y;
        }
        let max_scroll = if let Some(view) = &self.view {
            let (_, vp_h) = view.feed_viewport_size(ctx.ui.window);
            (self.engine.total_height - vp_h).max(0.0)
        } else {
            self.engine.total_height.max(0.0)
        };
        let safe_y = if self.scroll_y.is_finite() {
            self.scroll_y
        } else {
            0.0
        };
        self.scroll_y = safe_y.clamp(0.0, max_scroll);
        if let Some(selected_id) = self.selected_wire_id.as_deref()
            && !self.engine.rows.iter().any(|r| {
                matches!(r, DisplayRow::Item { wire_id, .. } if wire_id.as_str() == selected_id)
            })
        {
            self.selected_wire_id = None;
            self.inspector_open = false;
        }
        if let Some(view) = &mut self.view {
            view.invalidate_window();
        }
        self.projection_dirty = false;
        self.feed_dirty = true;
        if self.inspector_open {
            self.inspector_dirty = true;
        }
    }

    fn recompute_relative_tick(&mut self, now_ms: i64, window: &ui::app::Window) {
        let Some(view) = &self.view else {
            self.next_rel_tick_ms = None;
            return;
        };
        let now_unix = UnixMillis::new(now_ms).unwrap_or(UnixMillis::ZERO);
        let (_, vp_h) = view.feed_viewport_size(window);
        let visible = self.engine.visible_window(self.scroll_y, vp_h, 0);
        let mut earliest: Option<i64> = None;
        for row_idx in visible {
            if let Some(DisplayRow::Item { wire_id, .. }) = self.engine.rows.get(row_idx)
                && let Some(item) = self.engine.get_by_id(wire_id.as_str())
                && let Some(next) =
                    next_relative_bucket_boundary_ms(item.raw.published_at_ms, now_unix)
            {
                earliest = Some(match earliest {
                    Some(cur) => cur.min(next),
                    None => next,
                });
            }
        }
        self.next_rel_tick_ms = earliest;
    }

    fn current_status(&self, ctx: &WidgetContext<'_>) -> (WidgetStatusState, bool) {
        if self.active_account_id.is_none() {
            return (
                WidgetStatusState::Waiting(NoticeSpec::new(LocalizedText::key(
                    "widget.news.logged_out",
                ))),
                false,
            );
        }
        if let Some(err) = &self.last_error {
            let has_content =
                !matches!(err, NewsError::EntitlementRequired) && !self.engine.items.is_empty();
            return (
                WidgetStatusState::Failed(err.to_failure_spec(&ctx.host.language)),
                has_content,
            );
        }
        if !self.engine.items.is_empty() {
            return (WidgetStatusState::Ready, true);
        }
        (WidgetStatusState::Connecting, false)
    }

    fn is_item_priority(&self, item: &IndexedNewsItem) -> bool {
        (self.config.alerts.breaking_enabled && item.is_breaking)
            || !self
                .keyword_rules
                .matched_watch_keywords(item.search_haystack_lower.as_str())
                .is_empty()
    }

    pub const fn engine(&self) -> &NewsEngine {
        &self.engine
    }

    pub const fn config_ref(&self) -> &NewsConfig {
        &self.config
    }

    pub const fn translations(&self) -> &NewsTranslationController {
        &self.translations
    }

    pub const fn flash_tracker(&self) -> &NewsFlashTracker {
        &self.flash_tracker
    }

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub fn selected_wire_id(&self) -> Option<&str> {
        self.selected_wire_id.as_deref()
    }

    pub const fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    pub const fn view(&self) -> Option<&NewsViewDom> {
        self.view.as_ref()
    }

    pub const fn translation_status(&self) -> LocalTranslationStatus {
        self.translation_status
    }
}

impl Widget for NewsWidget {
    type Config = NewsConfig;
    type Warm = NewsWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.news"),
        "widget.names.news",
        WidgetCategory::Intelligence,
        IconName::Bell,
        NewsConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.news")
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(260.0, 200.0)
    .with_sound_cues(NEWS_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut config = init.config;
        config.normalize();
        let keyword_rules = CompiledKeywordRules::from_config(&config);
        let zone = ctx.host.current_time_zone(ctx.reactive);
        let locale = ctx.host.language.current();
        let active_account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let header_slot = mount_trailing_header(&mut ctx.ui, init.header_slot);
        let runtime = ctx.host.runtime.clone();

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot,
            config,
            engine: NewsEngine::new(),
            service: NewsService::new(runtime),
            alerts: NewsAlertEngine::new(),
            sound_throttle: NewsSoundThrottle::new(),
            flash_tracker: NewsFlashTracker::new(),
            translations: NewsTranslationController::new(),
            keyword_rules,
            clock: Arc::new(SystemNewsClock),
            zone,
            locale,
            search_query: SmolStr::default(),
            search_query_lower: String::new(),
            selected_wire_id: None,
            inspector_open: false,
            scroll_y: 0.0,
            active_account_id: active_account_id.clone(),
            last_account_gen,
            last_synced_ms: None,
            last_error: None,
            entitled: None,
            translation_status: LocalTranslationStatus::Unavailable,
            manual_translation_ids: AHashSet::new(),
            deferred_manual_ids: AHashSet::new(),
            active_auto_batch_ids: Vec::new(),
            pending_paused_flashes: Vec::new(),
            had_active_flash: false,
            pending_warm_inspector_open: false,
            next_rel_tick_ms: None,
            last_viewport_width: 0.0,
            last_viewport_height: 0.0,
            projection_dirty: true,
            toolbar_dirty: true,
            feed_dirty: true,
            inspector_dirty: true,
            popover_dirty: false,
            status_dirty: true,
            pending_actions: Rc::new(RefCell::new(Vec::new())),
            view: None,
        };

        widget.resolve_clock(ctx);

        if let Some(mut warm) = init.warm
            && Some(warm.account_id.as_str()) == active_account_id.as_deref()
        {
            warm.normalize();
            widget.engine.hydrate_warm(
                &warm,
                active_account_id.as_deref(),
                widget.zone,
                &widget.keyword_rules,
            );
            widget.selected_wire_id = warm.selected_wire_id;
            widget.scroll_y = if warm.scroll_y.is_finite() {
                warm.scroll_y.max(0.0)
            } else {
                0.0
            };
            widget.search_query_lower = warm.search_query.trim().to_lowercase();
            widget.search_query = warm.search_query;
            widget.pending_warm_inspector_open = widget.selected_wire_id.is_some();
            let baseline: Vec<&str> = widget
                .engine
                .items
                .iter()
                .map(|it| it.wire_id.as_str())
                .collect();
            widget.alerts.seed_baseline(baseline);
        }

        let actions = Rc::clone(&widget.pending_actions);
        let wake = ctx.host.dispatcher.clone();
        let on_action: Rc<dyn Fn(NewsUiAction)> = Rc::new(move |action| {
            actions.borrow_mut().push(action);
            wake.wake();
        });

        let tr = ctx.host.language.translate();
        let view = NewsViewDom::mount(&mut ctx.ui, init.body_slot, tr, on_action);
        widget.last_viewport_width = view.container_width(ctx.ui.window);
        widget.last_viewport_height = view.feed_viewport_size(ctx.ui.window).1;
        if widget.pending_warm_inspector_open
            && widget.last_viewport_width >= INSPECTOR_DOCK_BREAKPOINT_PX
        {
            widget.inspector_open = true;
            widget.pending_warm_inspector_open = false;
        }
        widget.view = Some(view);

        widget.start_backend_streams(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms().as_i64();
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.window.reduce_motion();

        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let current_account = ctx.host.account.current();
            if current_account != self.active_account_id {
                self.active_account_id = current_account;
                self.purge_for_account_change(ctx);
            }
        }

        let drained_streams = self.drain_streams(ctx, now_ms);
        let processed_ui = self.process_ui_actions(ctx);

        let (container_w, vp_h) =
            self.view
                .as_ref()
                .map_or((self.last_viewport_width, self.last_viewport_height), |v| {
                    (
                        v.container_width(ctx.ui.window),
                        v.feed_viewport_size(ctx.ui.window).1,
                    )
                });
        if self.pending_warm_inspector_open && container_w > 1.0 {
            self.pending_warm_inspector_open = false;
            if container_w >= INSPECTOR_DOCK_BREAKPOINT_PX && self.selected_wire_id.is_some() {
                self.inspector_open = true;
                self.projection_dirty = true;
                self.inspector_dirty = true;
            }
        }
        if (container_w - self.last_viewport_width).abs() > 0.5 {
            self.last_viewport_width = container_w;
            self.toolbar_dirty = true;
            self.projection_dirty = true;
            self.inspector_dirty = true;
        }
        if (vp_h - self.last_viewport_height).abs() > 0.5 {
            self.last_viewport_height = vp_h;
            self.set_scroll_y(self.scroll_y, ctx.ui.window);
        }

        let flash_active = self.flash_tracker.has_active(now_s, reduce_motion);
        if !flash_active && self.had_active_flash {
            self.feed_dirty = true;
        }
        self.had_active_flash = flash_active;

        let mut rel_tick_due = false;
        if let Some(tick_ms) = self.next_rel_tick_ms
            && now_ms >= tick_ms
        {
            rel_tick_due = true;
            self.next_rel_tick_ms = None;
        }

        if !drained_streams
            && !processed_ui
            && !self.projection_dirty
            && !self.toolbar_dirty
            && !self.feed_dirty
            && !self.inspector_dirty
            && !self.popover_dirty
            && !self.status_dirty
        {
            if rel_tick_due {
                let tr = ctx.host.language.translate();
                if let Some(view) = &mut self.view {
                    let _ = view.sync_visible_relative_times(
                        ctx.ui.window,
                        &self.engine,
                        self.scroll_y,
                        now_ms,
                        self.zone,
                        tr,
                    );
                }
                self.recompute_relative_tick(now_ms, ctx.ui.window);
            }
            return;
        }

        if rel_tick_due && !self.feed_dirty {
            let tr = ctx.host.language.translate();
            if let Some(view) = &mut self.view {
                let _ = view.sync_visible_relative_times(
                    ctx.ui.window,
                    &self.engine,
                    self.scroll_y,
                    now_ms,
                    self.zone,
                    tr,
                );
            }
            self.recompute_relative_tick(now_ms, ctx.ui.window);
        }

        if self.status_dirty {
            let (status, has_content) = self.current_status(ctx);
            ctx.set_status(status, has_content);
            self.status_dirty = false;
        }

        let tr = ctx.host.language.translate();

        if self.projection_dirty {
            self.apply_projection_rebuild(ctx);
        }

        self.schedule_translations(ctx);

        if self.toolbar_dirty
            && let Some(view) = &mut self.view
        {
            view.sync_toolbar(
                ctx.ui.window,
                &ctx.ui.theme,
                container_w,
                &self.config,
                self.search_query.as_str(),
                self.engine.paused,
                tr,
            );
            self.toolbar_dirty = false;
        }

        if self.popover_dirty
            && let Some(view) = &mut self.view
        {
            let channels = self.engine.channel_registry.active_channels();
            view.sync_open_popovers(ctx.ui.window, &ctx.ui.theme, &self.config, &channels);
            self.popover_dirty = false;
        }

        if self.feed_dirty {
            if let Some(view) = &mut self.view {
                view.sync_feed(
                    &mut ctx.ui,
                    &self.engine,
                    &mut self.flash_tracker,
                    &self.translations,
                    &self.config,
                    &self.keyword_rules,
                    self.search_query_lower.as_str(),
                    self.selected_wire_id.as_deref(),
                    self.scroll_y,
                    now_ms,
                    self.zone,
                    self.locale,
                    tr,
                );
            }
            self.recompute_relative_tick(now_ms, ctx.ui.window);
            self.feed_dirty = false;
        }

        if self.inspector_dirty {
            let (has_prev, has_next) = self.prev_next_flags();
            let selected_item = if self.inspector_open {
                self.selected_wire_id
                    .as_deref()
                    .and_then(|id| self.engine.get_by_id(id))
            } else {
                None
            };
            let splitter_ratio = self.config.splitter_ratio;
            if let Some(item) = selected_item {
                let is_priority = self.is_item_priority(item);
                let cluster = self.engine.cluster_for(item.wire_id.as_str());
                let is_bookmarked = self.engine.is_bookmarked(item.wire_id.as_str());
                let tr_state = self
                    .translations
                    .state_for(item.wire_id.as_str(), self.locale);
                let show_original = self.translations.is_showing_original(item.wire_id.as_str());
                let manual_requested = self.manual_translation_ids.contains(&item.wire_id);
                if let Some(view) = &mut self.view {
                    let data = InspectorRenderData {
                        item,
                        is_priority,
                        cluster,
                        is_bookmarked,
                        has_prev,
                        has_next,
                        translation_state: tr_state,
                        show_original,
                        translation_status: self.translation_status,
                        manual_translation_requested: manual_requested,
                        search_query_lower: self.search_query_lower.as_str(),
                        watch_keywords: self.keyword_rules.watch_keywords(),
                        zone: self.zone,
                        locale: self.locale,
                        tr,
                    };
                    view.sync_inspector(&mut ctx.ui, container_w, splitter_ratio, Some(data), tr);
                }
            } else if let Some(view) = &mut self.view {
                view.sync_inspector(&mut ctx.ui, container_w, splitter_ratio, None, tr);
            }
            self.inspector_dirty = false;
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if matches!(self.last_error, Some(NewsError::EntitlementRequired))
            && let Some(source) = ctx.host.service::<dyn KytrixDataSource>()
        {
            ctx.host.open_url(source.account_portal_url());
            return;
        }
        self.last_error = None;
        self.service.stop_news();
        self.status_dirty = true;
        self.start_backend_streams(ctx);
        if self.entitled == Some(true)
            && let Some(source) = ctx.host.service::<dyn KytrixDataSource>()
        {
            self.service.start_news(source);
        }
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let next_zone = ctx.host.current_time_zone(ctx.reactive);
        let next_locale = ctx.host.language.current();
        if next_zone != self.zone {
            self.zone = next_zone;
            self.engine.regroup_timezone(next_zone);
            self.projection_dirty = true;
        }
        if next_locale != self.locale {
            self.locale = next_locale;
            self.service.cancel_translation_batch();
            self.active_auto_batch_ids.clear();
            self.translations.invalidate_generation();
            self.projection_dirty = true;
        }
        self.toolbar_dirty = true;
        self.feed_dirty = true;
        self.inspector_dirty = true;
        self.popover_dirty = true;
        self.status_dirty = true;
        if let Some(view) = &mut self.view {
            view.invalidate_slot_contents();
        }
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        if self.active_account_id.is_none() || self.engine.items.is_empty() {
            return None;
        }
        let account_id = self.active_account_id.clone()?;
        Some(self.engine.dehydrate_warm(
            account_id,
            self.selected_wire_id.clone(),
            self.scroll_y,
            self.search_query.clone(),
        ))
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(view) = &mut self.view {
            view.close_popovers(ctx.ui.window);
        }
        self.service.stop_all();
        self.view = None;
        ctx.ui.window.clear_children(self.header_slot);
        ctx.ui.window.clear_children(self.body_slot);
    }
}
