use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use ahash::AHashSet;
use data_core::{
    time::UnixMillis,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{domains::NewsItem, ports::KytrixDataSource};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::{
        feedback::{ToastItem, ToastTone},
        icon::IconName,
    },
    math::clamp_f32,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
};

use crate::{
    alerts::{NewsAlertBatch, NewsAlertEngine},
    clock::{NewsClock, SystemNewsClock, format_full_timestamp, next_relative_bucket_boundary_ms},
    config::{CategoryMask, NewsConfig, NewsViewMode, NewsWarm},
    engine::{DisplayRow, IndexedNewsItem, NewsEngine, quantize_width_px},
    flash::NewsFlashTracker,
    inspector::{
        INSPECTOR_DOCK_BREAKPOINT_PX, InspectorAction, InspectorPresentation, InspectorRenderData,
        format_copy_payload,
    },
    service::{NewsError, NewsService, NewsStreamMessage},
    sound::{CUE_NEWS_ALERT, NEWS_SOUND_CUES, NewsSoundThrottle},
    text::normalize_search_lower,
    translation::{NewsTranslationController, TranslationEntryRef},
    view::{EmptyViewKind, NewsUiAction, NewsViewDom},
};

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
    clock: Arc<dyn NewsClock>,
    zone: UtcOffset,
    locale: Locale,
    search_query: SmolStr,
    search_needle_lower: SmolStr,
    selected_wire_id: Option<SmolStr>,
    presentation: InspectorPresentation,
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
    pending_live_unseen: Option<(Vec<SmolStr>, Option<SmolStr>)>,
    last_auto_tr_range: Option<Range<usize>>,
    auto_tr_dirty: bool,
    scratch_visible_set: AHashSet<SmolStr>,
    had_active_flash: bool,
    pending_warm_dock_open: bool,
    next_rel_tick_ms: Option<i64>,
    last_panel_width: f32,
    last_feed_width: f32,
    last_viewport_height: f32,
    last_scale_milli: u32,
    projection_dirty: bool,
    toolbar_dirty: bool,
    feed_dirty: bool,
    inspector_dirty: bool,
    force_inspector_rebuild: bool,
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
        self.had_active_flash = false;
        self.alerts.reset();
        self.sound_throttle.reset();
        self.translations.clear();
        self.manual_translation_ids.clear();
        self.deferred_manual_ids.clear();
        self.active_auto_batch_ids.clear();
        self.pending_live_unseen = None;
        self.last_auto_tr_range = None;
        self.auto_tr_dirty = true;
        self.pending_warm_dock_open = false;
        self.selected_wire_id = None;
        self.presentation = InspectorPresentation::Closed;
        self.search_query = SmolStr::default();
        self.search_needle_lower = SmolStr::default();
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
            view.close_all_overlays(ctx.ui.window);
            view.clear_list_content(ctx.ui.window);
            view.invalidate_slot_bindings();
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
        if !(self.scroll_y.is_finite() && self.scroll_y > 0.5) || self.engine.rows.is_empty() {
            return None;
        }
        let idx = self
            .engine
            .row_offsets
            .partition_point(|&offset| offset <= self.scroll_y);
        for candidate in idx..self.engine.rows.len() {
            if let DisplayRow::Item { wire_id } = &self.engine.rows[candidate] {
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
        }
    }

    fn ensure_row_visible(&mut self, wire_id: &str, window: &ui::app::Window) {
        let Some(idx) = self
            .engine
            .rows
            .iter()
            .position(|r| matches!(r, DisplayRow::Item { wire_id: id } if id == wire_id))
        else {
            return;
        };
        let top = self.engine.row_offsets[idx];
        let bottom = top + self.engine.row_heights[idx];
        let vp_h = self.effective_vp_h(window);
        if vp_h <= 1.0 {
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
        let next_id: Option<SmolStr> = match self.selected_wire_id.as_deref() {
            Some(cur) => {
                let cur_row_idx = self
                    .engine
                    .rows
                    .iter()
                    .position(|r| matches!(r, DisplayRow::Item { wire_id } if wire_id == cur));
                match cur_row_idx {
                    Some(mut row_idx) => {
                        let steps = delta.unsigned_abs();
                        if delta >= 0 {
                            let mut rem = steps;
                            let mut found = cur;
                            while rem > 0 && row_idx + 1 < self.engine.rows.len() {
                                row_idx += 1;
                                if let DisplayRow::Item { wire_id } = &self.engine.rows[row_idx] {
                                    found = wire_id.as_str();
                                    rem -= 1;
                                }
                            }
                            Some(SmolStr::new(found))
                        } else {
                            let mut rem = steps;
                            let mut found = cur;
                            while rem > 0 && row_idx > 0 {
                                row_idx -= 1;
                                if let DisplayRow::Item { wire_id } = &self.engine.rows[row_idx] {
                                    found = wire_id.as_str();
                                    rem -= 1;
                                }
                            }
                            Some(SmolStr::new(found))
                        }
                    }
                    None => self.engine.rows.iter().find_map(|r| match r {
                        DisplayRow::Item { wire_id } => Some(wire_id.clone()),
                        DisplayRow::DayHeader { .. } => None,
                    }),
                }
            }
            None => self.engine.rows.iter().find_map(|r| match r {
                DisplayRow::Item { wire_id } => Some(wire_id.clone()),
                DisplayRow::DayHeader { .. } => None,
            }),
        };
        let Some(next_id) = next_id else {
            return;
        };
        self.selected_wire_id = Some(next_id.clone());
        self.ensure_row_visible(next_id.as_str(), window);
        self.feed_dirty = true;
        if self.presentation != InspectorPresentation::Closed {
            self.inspector_dirty = true;
        }
    }

    fn open_detail_for(&mut self, wire_id: SmolStr, window: &ui::app::Window) {
        let panel_w = self.effective_panel_w(window);
        let target_pres = if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX {
            InspectorPresentation::Docked
        } else {
            InspectorPresentation::Modal
        };
        let pres_changed = self.presentation != target_pres;
        self.selected_wire_id = Some(wire_id);
        self.presentation = target_pres;
        self.inspector_dirty = true;
        self.feed_dirty = true;
        if pres_changed {
            self.projection_dirty = true;
        }
    }

    fn handle_translate_or_toggle(&mut self, wire_id: SmolStr, ctx: &WidgetContext<'_>) {
        match self.translations.peek_state(wire_id.as_str(), self.locale) {
            TranslationEntryRef::Ready(_) => {
                self.translations.toggle_show_original(wire_id.as_str());
                self.projection_dirty = true;
                self.feed_dirty = true;
                if self.presentation != InspectorPresentation::Closed
                    && self.selected_wire_id.as_deref() == Some(wire_id.as_str())
                {
                    self.inspector_dirty = true;
                }
                if let Some(view) = &mut self.view {
                    view.mark_window_dirty();
                }
            }
            TranslationEntryRef::Pending => {}
            TranslationEntryRef::Idle | TranslationEntryRef::Failed(_) => {
                self.manual_translation_ids.insert(wire_id.clone());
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
                    self.translations
                        .enqueue_manual(wire_id.clone(), self.locale);
                } else if self.translation_status.is_loading() {
                    self.deferred_manual_ids.insert(wire_id.clone());
                }
                self.auto_tr_dirty = true;
                self.feed_dirty = true;
                if self.presentation != InspectorPresentation::Closed
                    && self.selected_wire_id.as_deref() == Some(wire_id.as_str())
                {
                    self.inspector_dirty = true;
                }
                if let Some(view) = &mut self.view {
                    view.mark_window_dirty();
                }
            }
        }
    }

    fn copy_wire_to_clipboard(&self, ctx: &mut WidgetContext<'_>, tr: &Translate, wire_id: &str) {
        if let Some(item) = self.engine.get_by_id(wire_id) {
            let payload = format_copy_payload(item.raw.title.as_deref(), &item.raw.content);
            ctx.host.set_clipboard(&payload);
            ctx.host.push_toast(ToastItem::new(
                ToastTone::Success,
                tr.text("widget.news.copied_toast"),
            ));
        }
    }

    fn process_ui_actions(&mut self, ctx: &mut WidgetContext<'_>) -> bool {
        let actions: Vec<NewsUiAction> = self.pending_actions.borrow_mut().drain(..).collect();
        let mut any = false;

        if let Some(view) = &mut self.view
            && view.check_external_modal_dismiss(ctx.ui.window)
            && self.presentation == InspectorPresentation::Modal
        {
            self.presentation = InspectorPresentation::Closed;
            self.inspector_dirty = true;
            any = true;
        }

        if actions.is_empty() {
            return any;
        }
        any = true;

        let tr = ctx.host.language.translate();

        for action in actions {
            match action {
                NewsUiAction::SearchChanged(next) => {
                    if self.search_query != next {
                        self.search_query = next.clone();
                        self.search_needle_lower = normalize_search_lower(next.as_str());
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                    }
                }
                NewsUiAction::ToggleToolbarPopover(kind) => {
                    if let Some(view) = &mut self.view {
                        view.toggle_toolbar_popover(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            tr,
                            kind,
                            &self.config,
                            self.translation_status,
                        );
                    }
                    self.toolbar_dirty = true;
                }
                NewsUiAction::ToolbarPopoverDismissed(pid) => {
                    if let Some(view) = &mut self.view {
                        view.on_toolbar_popover_dismissed(pid);
                    }
                    self.toolbar_dirty = true;
                }
                NewsUiAction::ViewModeChanged(mode) => {
                    if self.config.view_mode != mode {
                        self.config.view_mode = mode;
                        self.engine.clear_exact_heights();
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.feed_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::ToggleCategoryFlag(kind) => {
                    self.config.categories = self.config.categories.toggle(kind);
                    self.projection_dirty = true;
                    self.toolbar_dirty = true;
                    self.feed_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ResetCategories => {
                    if !self.config.categories.is_all() {
                        self.config.categories = CategoryMask::ALL;
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.feed_dirty = true;
                        self.popover_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                NewsUiAction::ToggleSoundEnabled => {
                    self.config.alerts.sound_enabled = !self.config.alerts.sound_enabled;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleToastEnabled => {
                    self.config.alerts.toast_enabled = !self.config.alerts.toast_enabled;
                    self.toolbar_dirty = true;
                    self.popover_dirty = true;
                    ctx.mark_config_dirty();
                }
                NewsUiAction::ToggleAutoTranslate => {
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
                NewsUiAction::SelectRow(wire_id) => {
                    self.selected_wire_id = Some(wire_id);
                    self.feed_dirty = true;
                    if self.presentation != InspectorPresentation::Closed {
                        self.inspector_dirty = true;
                    }
                }
                NewsUiAction::OpenRowDetail(wire_id) => {
                    self.open_detail_for(wire_id, ctx.ui.window);
                }
                NewsUiAction::OpenRowDetailAt(row_idx) => {
                    if let Some(crate::engine::DisplayRow::Item { wire_id }) =
                        self.engine.rows.get(row_idx)
                    {
                        self.open_detail_for(wire_id.clone(), ctx.ui.window);
                    }
                }
                NewsUiAction::ToggleRowTranslation(wire_id) => {
                    self.handle_translate_or_toggle(wire_id, ctx);
                }
                NewsUiAction::CopyRow(wire_id) => {
                    self.copy_wire_to_clipboard(ctx, tr, wire_id.as_str());
                }
                NewsUiAction::JumpToNew => {
                    self.engine.clear_unseen_above();
                    self.set_scroll_y(0.0, ctx.ui.window);
                    self.feed_dirty = true;
                }
                NewsUiAction::ScrollTo(offset) => {
                    self.set_scroll_y(offset, ctx.ui.window);
                }
                NewsUiAction::KeyArrowUp => {
                    self.step_selection(-1, ctx.ui.window);
                }
                NewsUiAction::KeyArrowDown => {
                    self.step_selection(1, ctx.ui.window);
                }
                NewsUiAction::KeyEnter => {
                    if let Some(wid) = self.selected_wire_id.clone() {
                        self.open_detail_for(wid, ctx.ui.window);
                    }
                }
                NewsUiAction::KeyEscape => {
                    let search_focused = self
                        .view
                        .as_ref()
                        .is_some_and(|v| v.is_search_focused(ctx.ui.window));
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
                    } else if self.presentation == InspectorPresentation::Docked {
                        self.presentation = InspectorPresentation::Closed;
                        self.projection_dirty = true;
                        self.inspector_dirty = true;
                        self.feed_dirty = true;
                    } else if !self.search_query.is_empty() {
                        self.search_query = SmolStr::default();
                        self.search_needle_lower = SmolStr::default();
                        self.projection_dirty = true;
                        self.toolbar_dirty = true;
                        self.feed_dirty = true;
                        self.inspector_dirty = true;
                    }
                }
                NewsUiAction::FocusSearch => {
                    if let Some(view) = &self.view {
                        view.focus_search(ctx.ui.window);
                    }
                }
                NewsUiAction::ContextMenu { wire_id, pos } => {
                    self.selected_wire_id = Some(wire_id.clone());
                    self.feed_dirty = true;
                    let tr_state = self.translations.peek_state(wire_id.as_str(), self.locale);
                    let show_tr = !self.translations.is_showing_original(wire_id.as_str());
                    if let Some(view) = &mut self.view {
                        view.open_context_menu(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            tr,
                            wire_id,
                            pos,
                            tr_state,
                            show_tr,
                        );
                    }
                }
                NewsUiAction::ContextMenuAt { row_idx, pos } => {
                    if let Some(crate::engine::DisplayRow::Item { wire_id }) =
                        self.engine.rows.get(row_idx)
                    {
                        let wire_id = wire_id.clone();
                        self.selected_wire_id = Some(wire_id.clone());
                        self.feed_dirty = true;
                        let tr_state = self.translations.peek_state(wire_id.as_str(), self.locale);
                        let show_tr = !self.translations.is_showing_original(wire_id.as_str());
                        if let Some(view) = &mut self.view {
                            view.open_context_menu(
                                ctx.ui.window,
                                &ctx.ui.theme,
                                tr,
                                wire_id,
                                pos,
                                tr_state,
                                show_tr,
                            );
                        }
                    }
                }
                NewsUiAction::ContextMenuClosed(pid) => {
                    if let Some(view) = &mut self.view {
                        view.on_context_menu_closed(pid);
                    }
                }
                NewsUiAction::Inspector(insp_action) => match insp_action {
                    InspectorAction::TranslateOrToggle(wid) => {
                        self.handle_translate_or_toggle(wid, ctx);
                    }
                    InspectorAction::Copy(wid) => {
                        self.copy_wire_to_clipboard(ctx, tr, wid.as_str());
                    }
                    InspectorAction::Close => {
                        let was_docked = self.presentation == InspectorPresentation::Docked;
                        if self.presentation != InspectorPresentation::Closed {
                            self.presentation = InspectorPresentation::Closed;
                            self.inspector_dirty = true;
                            self.feed_dirty = true;
                            if was_docked {
                                self.projection_dirty = true;
                            }
                        }
                    }
                },
                NewsUiAction::UpgradePlans => {
                    if let Some(source) = ctx.host.service::<dyn KytrixDataSource>() {
                        ctx.host.open_url(source.account_portal_url());
                    }
                }
            }
        }
        any
    }

    fn drain_streams(&mut self, ctx: &mut WidgetContext<'_>, now_ms: UnixMillis) -> bool {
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
        let mut pending_live: Vec<NewsItem> = Vec::new();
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
                    pending_live.clear();
                    self.pending_live_unseen = None;
                    self.engine.ingest_snapshot(items, self.zone);
                    let engine_ids = &self.engine.id_index;
                    self.translations
                        .retain_live(|id| engine_ids.contains_key(id));
                    self.manual_translation_ids
                        .retain(|id| engine_ids.contains_key(id.as_str()));
                    self.deferred_manual_ids
                        .retain(|id| engine_ids.contains_key(id.as_str()));
                    let baseline: Vec<&str> = self
                        .engine
                        .items
                        .iter()
                        .map(|it| it.wire_id.as_str())
                        .collect();
                    self.alerts.seed_baseline(baseline);
                    self.last_synced_ms = Some(now_ms.as_i64());
                    self.last_error = None;
                    self.projection_dirty = true;
                    self.feed_dirty = true;
                    self.auto_tr_dirty = true;
                    self.status_dirty = true;
                }
                NewsStreamMessage::LiveBatch(items) => {
                    pending_live.extend(items);
                }
                NewsStreamMessage::Failed(err) => {
                    self.last_error = Some(err);
                    self.status_dirty = true;
                }
            }
        }
        if !pending_live.is_empty() {
            self.handle_live_batch(ctx, pending_live, now_ms);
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
                if self.presentation != InspectorPresentation::Closed {
                    self.inspector_dirty = true;
                }
                self.popover_dirty = true;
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
                self.auto_tr_dirty = true;
                self.feed_dirty = true;
                if self.presentation != InspectorPresentation::Closed
                    && self
                        .selected_wire_id
                        .as_ref()
                        .is_some_and(|sel| done.wire_ids.iter().any(|w| w == sel))
                {
                    self.inspector_dirty = true;
                }
                if let Some(view) = &mut self.view {
                    view.mark_window_dirty();
                }
                if !self.search_needle_lower.is_empty() {
                    self.projection_dirty = true;
                } else if self.config.view_mode == NewsViewMode::Feed {
                    let feed_w = self.effective_feed_w(ctx.ui.window, false);
                    let vp_h = self.effective_vp_h(ctx.ui.window);
                    let badge_w = self.view.as_ref().map_or(48.0, |v| v.badge_width_px());
                    let first_vis = self
                        .engine
                        .visible_window(self.scroll_y, vp_h, 0)
                        .start
                        .min(self.engine.rows.len());
                    let delta = self.engine.update_rows_for_translations(
                        &done.wire_ids,
                        feed_w,
                        badge_w,
                        &self.translations,
                        &ctx.ui.theme,
                        self.locale,
                        first_vis,
                    );
                    if delta.abs() > 0.001 && self.scroll_y > 0.0 {
                        let max_scroll = (self.engine.total_height - vp_h).max(0.0);
                        self.scroll_y = clamp_f32(self.scroll_y + delta, 0.0, max_scroll);
                    }
                }
            }
        }

        any
    }

    fn handle_live_batch(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        items: Vec<NewsItem>,
        now_ms: UnixMillis,
    ) {
        self.last_synced_ms = Some(now_ms.as_i64());
        let tr = ctx.host.language.translate();
        let was_scrolled = self.scroll_y > 1.0;
        let anchor = was_scrolled
            .then(|| self.current_scroll_anchor().map(|(id, _)| id))
            .flatten();
        let outcome = self.engine.ingest_live(items, self.zone);
        if !outcome.evicted_wire_ids.is_empty() {
            self.translations.prune_evicted(&outcome.evicted_wire_ids);
            for evicted in &outcome.evicted_wire_ids {
                self.manual_translation_ids.remove(evicted.as_str());
                self.deferred_manual_ids.remove(evicted.as_str());
            }
        }
        if !outcome.inserted_wire_ids.is_empty() {
            if was_scrolled {
                self.pending_live_unseen = Some((outcome.inserted_wire_ids.clone(), anchor));
            }
            self.projection_dirty = true;
            self.auto_tr_dirty = true;
            self.feed_dirty = true;
            self.status_dirty = true;
        } else {
            self.feed_dirty = true;
        }

        let refs: Vec<&IndexedNewsItem> = outcome
            .inserted_wire_ids
            .iter()
            .filter_map(|id| self.engine.get_by_id(id.as_str()))
            .collect();
        let batch = self.alerts.evaluate_live_batch(&refs, &self.config, tr);
        self.dispatch_alerts(ctx, batch, now_ms.as_i64());
    }

    fn dispatch_alerts(&mut self, ctx: &mut WidgetContext<'_>, batch: NewsAlertBatch, now_ms: i64) {
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        for wire_id in batch.flash_ids {
            self.flash_tracker.trigger(wire_id, now_s, reduce_motion);
        }
        if batch.should_play_sound
            && self.sound_throttle.allow_and_record(now_ms)
            && let Some(audio) = ctx.host.audio()
        {
            audio.play_cue(CUE_NEWS_ALERT.as_str());
        }
        if let Some(toast) = batch.toast {
            ctx.host.push_toast(toast);
        }
    }

    fn schedule_translations(&mut self, ctx: &WidgetContext<'_>) {
        let has_pending_work = self.config.auto_translate
            || self.translations.manual_queue_len() > 0
            || self.translations.auto_queue_len() > 0
            || !self.deferred_manual_ids.is_empty();
        if !has_pending_work {
            return;
        }
        let Some(tr_svc) = ctx.host.service::<dyn LocalTranslationService>() else {
            return;
        };
        if !self.translation_status.is_ready() {
            if self.translation_status.can_auto_load()
                && ((self.config.auto_translate && !self.engine.items.is_empty())
                    || !self.deferred_manual_ids.is_empty())
            {
                let next_status = tr_svc.ensure_model_loaded();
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
                let pending_manual: Vec<SmolStr> = self.deferred_manual_ids.drain().collect();
                for wire_id in pending_manual {
                    self.translations.enqueue_manual(wire_id, self.locale);
                }
            }
        }
        let translator: Arc<dyn LocalTranslator> = tr_svc;

        if self.config.auto_translate {
            let vp_h = self.effective_vp_h(ctx.ui.window);
            let visible = self.engine.visible_window(self.scroll_y, vp_h, 0);
            if self.auto_tr_dirty || self.last_auto_tr_range.as_ref() != Some(&visible) {
                self.last_auto_tr_range = Some(visible.clone());
                self.auto_tr_dirty = false;
                let locale = self.locale;
                self.scratch_visible_set.clear();
                let mut visible_ids: Vec<(SmolStr, bool)> = Vec::with_capacity(visible.len());
                for idx in visible {
                    if let Some(DisplayRow::Item { wire_id }) = self.engine.rows.get(idx) {
                        self.scratch_visible_set.insert(wire_id.clone());
                        if let Some(item) = self.engine.get_by_id(wire_id.as_str()) {
                            let needs = match locale {
                                Locale::En => item.needs_tr_en,
                                Locale::ZhCn => item.needs_tr_zh,
                            };
                            visible_ids.push((wire_id.clone(), needs));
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
                    for wire_id in self.manual_translation_ids.iter().cloned() {
                        self.translations.enqueue_manual(wire_id, locale);
                    }
                    if let Some(view) = &mut self.view {
                        view.mark_window_dirty();
                    }
                    self.feed_dirty = true;
                }
                for (wire_id, needs) in visible_ids {
                    self.translations.enqueue_auto(wire_id, needs, locale);
                }
            }
        } else {
            self.auto_tr_dirty = false;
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
                view.mark_window_dirty();
            }
            self.feed_dirty = true;
            if self.presentation != InspectorPresentation::Closed
                && self.selected_wire_id.as_ref().is_some_and(|sel| {
                    self.translations.peek_state(sel.as_str(), self.locale)
                        == TranslationEntryRef::Pending
                })
            {
                self.inspector_dirty = true;
            }
        }
    }

    fn apply_projection_rebuild(&mut self, ctx: &WidgetContext<'_>, presentation_changed: bool) {
        let mut feed_w = self.effective_feed_w(ctx.ui.window, presentation_changed);
        let vp_h = self.effective_vp_h(ctx.ui.window);
        let badge_w = self.view.as_ref().map_or(48.0, |v| v.badge_width_px());
        let anchor = self.current_scroll_anchor();

        let adjusted = self.engine.rebuild_projection(
            &self.config,
            self.search_query.as_str(),
            feed_w,
            badge_w,
            &self.translations,
            &ctx.ui.theme,
            anchor.as_ref().map(|(id, off)| (id.as_str(), *off)),
            self.locale,
        );
        if let Some(next_y) = adjusted {
            self.scroll_y = next_y;
        }
        if let Some((inserted_ids, unseen_anchor)) = self.pending_live_unseen.take() {
            self.engine
                .update_unseen_above_for_arrivals(&inserted_ids, unseen_anchor.as_deref());
        }

        if let Some(selected_id) = self.selected_wire_id.as_deref()
            && !self
                .engine
                .rows
                .iter()
                .any(|r| matches!(r, DisplayRow::Item { wire_id } if wire_id == selected_id))
        {
            let was_docked = self.presentation == InspectorPresentation::Docked;
            self.selected_wire_id = None;
            self.presentation = InspectorPresentation::Closed;
            self.inspector_dirty = true;
            if was_docked {
                feed_w = self.effective_feed_w(ctx.ui.window, true);
                let _ = self.engine.rebuild_projection(
                    &self.config,
                    self.search_query.as_str(),
                    feed_w,
                    badge_w,
                    &self.translations,
                    &ctx.ui.theme,
                    None,
                    self.locale,
                );
            }
        }

        if let Some(view) = &mut self.view {
            view.mark_window_dirty();
            view.shape_visible_and_reconcile(
                &mut self.engine,
                &self.config,
                &self.translations,
                &ctx.ui.theme,
                self.locale,
                feed_w,
                vp_h,
                ctx.ui.window.scale().value(),
                &mut self.scroll_y,
            );
        } else {
            let max_scroll = (self.engine.total_height - vp_h).max(0.0);
            self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);
        }

        self.last_feed_width = feed_w;
        self.projection_dirty = false;
        self.feed_dirty = true;
    }

    fn recompute_relative_tick(&mut self, now_ms: UnixMillis, window: &ui::app::Window) {
        let vp_h = self.effective_vp_h(window);
        let vis = self.engine.visible_window(self.scroll_y, vp_h, 0);
        let mut earliest: Option<i64> = None;
        for idx in vis {
            let DisplayRow::Item { ref wire_id } = self.engine.rows[idx] else {
                continue;
            };
            let Some(item) = self.engine.get_by_id(wire_id.as_str()) else {
                continue;
            };
            if let Some(boundary) =
                next_relative_bucket_boundary_ms(item.raw.published_at_ms, now_ms)
            {
                earliest = Some(earliest.map_or(boundary, |cur| cur.min(boundary)));
            }
        }
        self.next_rel_tick_ms = earliest;
    }

    fn current_empty_kind(&self) -> EmptyViewKind {
        if self.active_account_id.is_none() || self.entitled == Some(false) {
            return EmptyViewKind::None;
        }
        if self.engine.items.is_empty() {
            if self.last_synced_ms.is_some() {
                EmptyViewKind::EmptyFeed
            } else {
                EmptyViewKind::None
            }
        } else if self.engine.rows.is_empty() {
            EmptyViewKind::EmptyFiltered
        } else {
            EmptyViewKind::None
        }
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
        if !self.engine.items.is_empty() || self.last_synced_ms.is_some() {
            return (WidgetStatusState::Ready, true);
        }
        (WidgetStatusState::Connecting, false)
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

    pub const fn presentation(&self) -> InspectorPresentation {
        self.presentation
    }

    pub const fn inspector_open(&self) -> bool {
        !matches!(self.presentation, InspectorPresentation::Closed)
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
        let zone = ctx.host.current_time_zone(ctx.reactive);
        let locale = ctx.host.language.current();
        let active_account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let runtime = ctx.host.runtime.clone();
        let raw_scale = ctx.ui.window.scale().value();
        let initial_scale = if raw_scale.is_finite() {
            raw_scale.max(0.5)
        } else {
            1.0
        };
        let last_scale_milli = (initial_scale * 1000.0).round() as u32;

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            config,
            engine: NewsEngine::new(),
            service: NewsService::new(runtime),
            alerts: NewsAlertEngine::new(),
            sound_throttle: NewsSoundThrottle::new(),
            flash_tracker: NewsFlashTracker::new(),
            translations: NewsTranslationController::new(),
            clock: Arc::new(SystemNewsClock),
            zone,
            locale,
            search_query: SmolStr::default(),
            search_needle_lower: SmolStr::default(),
            selected_wire_id: None,
            presentation: InspectorPresentation::Closed,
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
            pending_live_unseen: None,
            last_auto_tr_range: None,
            auto_tr_dirty: true,
            scratch_visible_set: AHashSet::new(),
            had_active_flash: false,
            pending_warm_dock_open: false,
            next_rel_tick_ms: None,
            last_panel_width: 0.0,
            last_feed_width: 0.0,
            last_viewport_height: 0.0,
            last_scale_milli,
            projection_dirty: true,
            toolbar_dirty: true,
            feed_dirty: true,
            inspector_dirty: true,
            force_inspector_rebuild: false,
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
            widget
                .engine
                .hydrate_warm(&warm, active_account_id.as_deref(), widget.zone);
            widget.selected_wire_id = warm.selected_wire_id;
            widget.scroll_y = if warm.scroll_y.is_finite() {
                warm.scroll_y.max(0.0)
            } else {
                0.0
            };
            widget.search_needle_lower = normalize_search_lower(warm.search_query.as_str());
            widget.search_query = warm.search_query;
            widget.pending_warm_dock_open = widget.selected_wire_id.is_some();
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
        let on_action = move |action| {
            actions.borrow_mut().push(action);
            wake.wake();
        };

        let tr = ctx.host.language.translate();
        let view = NewsViewDom::mount(
            &mut ctx.ui,
            init.header_slot,
            init.body_slot,
            &widget.config,
            locale,
            tr,
            on_action,
        );
        let panel_w = view.panel_width(ctx.ui.window);
        let (feed_w, vp_h) = view.rows_viewport_size(ctx.ui.window);
        widget.last_panel_width = panel_w;
        widget.last_feed_width = feed_w;
        widget.last_viewport_height = vp_h;
        if widget.pending_warm_dock_open && panel_w > 1.0 {
            widget.pending_warm_dock_open = false;
            if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX && widget.selected_wire_id.is_some() {
                widget.presentation = InspectorPresentation::Docked;
            }
        }
        widget.view = Some(view);

        widget.start_backend_streams(ctx);
        widget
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

        let drained_streams = self.drain_streams(ctx, now_ms);
        let prev_presentation = self.presentation;
        let processed_ui = self.process_ui_actions(ctx);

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
            if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX && self.selected_wire_id.is_some() {
                self.presentation = InspectorPresentation::Docked;
                self.projection_dirty = true;
                self.inspector_dirty = true;
            }
        }

        if panel_w > 1.0 && panel_w < INSPECTOR_DOCK_BREAKPOINT_PX {
            if self.presentation == InspectorPresentation::Docked {
                self.presentation = InspectorPresentation::Closed;
                self.projection_dirty = true;
                self.inspector_dirty = true;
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
            self.projection_dirty = true;
            if self.presentation != InspectorPresentation::Closed {
                self.inspector_dirty = true;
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

        let mut rel_tick_due = false;
        if let Some(tick_ms) = self.next_rel_tick_ms
            && now_ms.as_i64() >= tick_ms
        {
            rel_tick_due = true;
            self.next_rel_tick_ms = None;
        }

        let mut time_only_dirty = false;
        if !drained_streams
            && !processed_ui
            && !presentation_changed
            && !self.projection_dirty
            && !self.toolbar_dirty
            && !self.feed_dirty
            && !self.inspector_dirty
            && !self.popover_dirty
            && !self.status_dirty
        {
            if rel_tick_due {
                time_only_dirty = true;
                self.feed_dirty = true;
            } else {
                return;
            }
        }

        if self.status_dirty {
            let (status, has_content) = self.current_status(ctx);
            ctx.set_status(status, has_content);
            self.status_dirty = false;
        }

        let tr = ctx.host.language.translate();

        let mut shaped_this_frame = false;
        if self.projection_dirty {
            self.apply_projection_rebuild(ctx, presentation_changed);
            shaped_this_frame = true;
        }

        if !time_only_dirty {
            self.schedule_translations(ctx);
        }

        if self.toolbar_dirty
            && let Some(view) = &mut self.view
        {
            view.sync_toolbar(
                ctx.ui.window,
                &ctx.ui.theme,
                tr,
                &self.config,
                self.search_query.as_str(),
                self.locale,
            );
            self.toolbar_dirty = false;
        }

        if self.popover_dirty
            && let Some(view) = &mut self.view
        {
            view.sync_toolbar_popover(
                ctx.ui.window,
                &ctx.ui.theme,
                tr,
                &self.config,
                self.translation_status,
            );
            self.popover_dirty = false;
        }

        if self.inspector_dirty {
            let pres = self.presentation;
            let eff_panel_w = self.effective_panel_w(ctx.ui.window);
            let selected_item = if pres != InspectorPresentation::Closed {
                self.selected_wire_id
                    .as_deref()
                    .and_then(|id| self.engine.get_by_id(id))
            } else {
                None
            };
            let force_rebuild = self.force_inspector_rebuild;
            self.force_inspector_rebuild = false;
            if let Some(item) = selected_item {
                let raw_tr_state = self
                    .translations
                    .peek_state(item.wire_id.as_str(), self.locale);
                let tr_state = if self.translation_status.is_loading()
                    && self.deferred_manual_ids.contains(&item.wire_id)
                    && matches!(
                        raw_tr_state,
                        TranslationEntryRef::Idle | TranslationEntryRef::Failed(_)
                    ) {
                    TranslationEntryRef::Pending
                } else {
                    raw_tr_state
                };
                let show_translated = !self.translations.is_showing_original(item.wire_id.as_str());
                let time_label = format_full_timestamp(item.raw.published_at_ms, self.zone);
                let model_missing = !self.translation_status.is_ready()
                    && !self.translation_status.is_loading()
                    && !self.translation_status.can_auto_load()
                    && (self.manual_translation_ids.contains(&item.wire_id)
                        || !matches!(tr_state, TranslationEntryRef::Idle));
                let data = InspectorRenderData {
                    item,
                    time_label,
                    tr_state,
                    show_translated,
                    is_modal: pres == InspectorPresentation::Modal,
                    search_needle_lower: self.search_needle_lower.as_str(),
                    model_missing,
                    locale: self.locale,
                };
                if let Some(view) = &mut self.view {
                    view.sync_presentation_and_inspector(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        tr,
                        pres,
                        eff_panel_w,
                        Some(data),
                        force_rebuild,
                    );
                }
            } else if let Some(view) = &mut self.view {
                view.sync_presentation_and_inspector(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    tr,
                    InspectorPresentation::Closed,
                    eff_panel_w,
                    None,
                    force_rebuild,
                );
            }
            self.inspector_dirty = false;
        }

        if self.feed_dirty {
            let empty_kind = self.current_empty_kind();
            let feed_w = self.effective_feed_w(ctx.ui.window, presentation_changed);
            let vp_h = self.effective_vp_h(ctx.ui.window);
            let mut window_recomputed = false;
            if let Some(view) = &mut self.view {
                if !time_only_dirty {
                    window_recomputed = view.needs_window_recompute(
                        &self.engine,
                        self.config.view_mode,
                        self.selected_wire_id.as_deref(),
                        self.search_needle_lower.as_str(),
                        self.scroll_y,
                        vp_h,
                        self.locale,
                    );
                    if !shaped_this_frame && window_recomputed {
                        view.shape_visible_and_reconcile(
                            &mut self.engine,
                            &self.config,
                            &self.translations,
                            &ctx.ui.theme,
                            self.locale,
                            feed_w,
                            vp_h,
                            ctx.ui.window.scale().value(),
                            &mut self.scroll_y,
                        );
                    }
                }
                view.sync_feed_view(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    self.locale,
                    tr,
                    &self.engine,
                    &self.config,
                    &self.translations,
                    &mut self.flash_tracker,
                    self.selected_wire_id.as_deref(),
                    self.search_needle_lower.as_str(),
                    self.scroll_y,
                    vp_h,
                    now_ms,
                    self.zone,
                    empty_kind,
                    self.engine.unseen_above_count,
                );
            }
            if time_only_dirty || rel_tick_due || shaped_this_frame || window_recomputed {
                self.recompute_relative_tick(now_ms, ctx.ui.window);
            }
            self.feed_dirty = false;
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
        let locale_changed = next_locale != self.locale;
        if locale_changed {
            self.locale = next_locale;
            self.service.cancel_translation_batch();
            self.active_auto_batch_ids.clear();
            self.translations.invalidate_generation();
            self.auto_tr_dirty = true;
            self.projection_dirty = true;
        }
        let tr = ctx.host.language.translate();
        if let Some(view) = &mut self.view {
            let badge_or_loc_changed =
                view.refresh_theme_and_locale(ctx.ui.window, &ctx.ui.theme, self.locale, tr);
            if badge_or_loc_changed {
                self.projection_dirty = true;
            }
            view.invalidate_slot_bindings();
            view.close_toolbar_popover_immediately(ctx.ui.window);
            view.sync_toolbar(
                ctx.ui.window,
                &ctx.ui.theme,
                tr,
                &self.config,
                self.search_query.as_str(),
                self.locale,
            );
        }
        self.toolbar_dirty = true;
        self.feed_dirty = true;
        self.inspector_dirty = true;
        self.force_inspector_rebuild = true;
        self.popover_dirty = true;
        self.status_dirty = true;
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
            view.close_all_overlays(ctx.ui.window);
        }
        self.service.stop_all();
        self.view = None;
        ctx.ui.window.clear_children(self.header_slot);
        ctx.ui.window.clear_children(self.body_slot);
    }
}
