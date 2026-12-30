use std::{sync::Arc, time::Duration};

use audio::hub::AudioHub;
use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::{
    domains::{CalendarDate, EconomicCalendarDetail},
    error::KytrixError,
    ports::KytrixDataSource,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::icon::IconName,
    math::{LogicalPoint, clamp_f32},
    runtime::types::Dispatcher,
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
};

use crate::{
    alerts::AlertEngine,
    clock::{
        CalendarClock, SystemCalendarClock, local_today, next_countdown_or_elapsed_boundary_ms,
        resolve_preset_range,
    },
    config::{
        CalendarWarm, DateRangePreset, EconomicCalendarConfig, HistoryPeriod,
        PINNED_EVENT_EXPIRY_GRACE_MS, clamp_splitter_ratio,
    },
    engine::{ActiveRangeSource, CalendarEngine, IndexedEvent, ReleaseChangeKind, SnapshotDiff},
    flash::CalendarFlashTracker,
    format::format_clipboard_summary,
    inspector::{InspectorAction, ModalInspectorDom},
    service::{CalendarRpcOutput, CalendarService, CalendarStreamEvent, EconomicCalendarError},
    sound::{CalendarTone, ECONOMIC_CALENDAR_SOUND_CUES},
    view::{
        CalRenderCounters, EconomicCalendarView, INSPECTOR_DOCK_BREAKPOINT_PX, ViewAction,
        bump_detail_fetch, bump_range_fetch, cal_render_counters, reset_cal_render_counters,
    },
};

const DEFAULT_HISTORY_LIMIT: u16 = 36;

pub struct EconomicCalendarWidget {
    body_slot: NodeId,
    view: EconomicCalendarView,
    view_actions: Vec<ViewAction>,
    inspector_actions: Vec<InspectorAction>,
    config: EconomicCalendarConfig,
    search_query: SmolStr,
    custom_range: Option<(CalendarDate, CalendarDate)>,
    active_from: CalendarDate,
    active_to: CalendarDate,
    selected_event_id: Option<SmolStr>,
    docked_inspector_open: bool,
    modal_inspector: Option<ModalInspectorDom>,
    modal_event_id: Option<SmolStr>,
    inspector_period: HistoryPeriod,
    splitter_ratio: f32,
    scroll_y: f32,
    user_scrolled: bool,
    auto_now_applied: bool,
    last_list_width: f32,
    last_list_height: f32,
    engine: CalendarEngine,
    alert_engine: AlertEngine,
    flash_tracker: CalendarFlashTracker,
    clock: Arc<dyn CalendarClock>,
    dispatcher: Dispatcher,
    audio: Option<Arc<AudioHub>>,
    data_source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<CalendarService>,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_market_scheme: MarketColorScheme,
    live_connecting: bool,
    live_error: Option<EconomicCalendarError>,
    range_loading: bool,
    range_error: Option<EconomicCalendarError>,
    detail_loading: bool,
    detail_error: Option<EconomicCalendarError>,
    model_dirty: bool,
    values_dirty: bool,
    last_rebuild_minute: i64,
    scroll_dirty: bool,
    styles_dirty: bool,
    toolbar_dirty: bool,
    inspector_dirty: bool,
    status_dirty: bool,
    last_hover_pos: Option<LogicalPoint>,
    last_1hz_sec: i64,
    last_visible: bool,
    wake_schedule_dirty: bool,
}

impl EconomicCalendarWidget {
    pub fn engine(&self) -> &CalendarEngine {
        &self.engine
    }

    pub fn config_ref(&self) -> &EconomicCalendarConfig {
        &self.config
    }

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub fn selected_event_id(&self) -> Option<&str> {
        self.selected_event_id.as_deref()
    }

    pub const fn active_from(&self) -> CalendarDate {
        self.active_from
    }

    pub const fn active_to(&self) -> CalendarDate {
        self.active_to
    }

    pub const fn docked_inspector_open(&self) -> bool {
        self.docked_inspector_open
    }

    pub const fn is_modal_inspector_open(&self) -> bool {
        self.modal_inspector.is_some()
    }

    pub fn modal_root_node(&self) -> Option<NodeId> {
        self.modal_inspector.as_ref().map(|m| m.modal.panel())
    }

    pub const fn view(&self) -> &EconomicCalendarView {
        &self.view
    }

    pub const fn inspector_period(&self) -> HistoryPeriod {
        self.inspector_period
    }

    pub fn detail_cache_len(&self) -> usize {
        self.engine.detail_cache.len()
    }

    pub fn is_countdown_wake_active(&mut self) -> bool {
        self.service
            .as_mut()
            .is_some_and(CalendarService::is_countdown_wake_active)
    }

    pub fn has_active_flash(&self, now_s: f64, reduce_motion: bool) -> bool {
        self.flash_tracker.has_active(now_s, reduce_motion)
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.view.active_popup_root()
    }

    pub fn render_counters() -> CalRenderCounters {
        cal_render_counters()
    }

    pub fn reset_render_counters() {
        reset_cal_render_counters();
    }

    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.data_source.is_none() {
            self.data_source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(data_source) = &self.data_source
        {
            self.service = Some(CalendarService::new(
                Arc::clone(data_source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.live_error {
            let has_content = self.engine.live_initialized && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        if self.engine.live_initialized || self.engine.active_dataset().is_some() {
            return (WidgetStatusState::Ready, true);
        }
        if self.live_connecting {
            (WidgetStatusState::Connecting, false)
        } else {
            (WidgetStatusState::Ready, true)
        }
    }

    fn clear_data_for_account_switch(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop_all();
        }
        self.close_all_overlays(ctx);
        self.engine = CalendarEngine::new();
        self.alert_engine.reset_all();
        self.flash_tracker.clear();
        self.live_connecting = false;
        self.live_error = None;
        self.range_loading = false;
        self.range_error = None;
        self.detail_loading = false;
        self.detail_error = None;
        self.auto_now_applied = false;
        self.user_scrolled = false;
        self.scroll_y = 0.0;
        self.model_dirty = true;
        self.styles_dirty = true;
        self.toolbar_dirty = true;
        self.inspector_dirty = true;
        self.status_dirty = true;
        self.wake_schedule_dirty = true;
    }

    fn close_all_overlays(&mut self, ctx: &mut WidgetContext<'_>) {
        self.view.close_popup_immediately(ctx.ui.window);
        let theme = ctx.ui.theme.clone();
        self.view.hide_row_hover(ctx.ui.window, &theme);
        if let Some(mut modal) = self.modal_inspector.take() {
            modal.unmount(ctx.ui.window);
        }
        self.modal_event_id = None;
        self.docked_inspector_open = false;
        self.last_hover_pos = None;
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.account_id.is_none() {
            self.live_connecting = false;
            self.live_error = None;
            self.status_dirty = true;
            return;
        }
        if !self.ensure_service(ctx) {
            self.live_connecting = false;
            self.live_error = Some(EconomicCalendarError::Unavailable);
            self.status_dirty = true;
            return;
        }
        let now_ms = self.clock.now_ms();
        self.live_connecting = true;
        self.live_error = None;
        self.status_dirty = true;
        self.wake_schedule_dirty = true;
        if let Some(service) = self.service.as_mut() {
            service.start_live_stream();
        }
        self.activate_current_range(now_ms, false);
    }

    fn activate_current_range(&mut self, now_ms: UnixMillis, reset_scroll: bool) {
        let source = self.engine.activate_range_from_cache_or_store(
            self.active_from,
            self.active_to,
            self.last_time_zone,
            now_ms,
        );
        match source {
            ActiveRangeSource::Live | ActiveRangeSource::RangeCache => {
                if let Some(service) = self.service.as_mut() {
                    service.cancel_range();
                }
                self.range_loading = false;
                self.range_error = None;
                if reset_scroll {
                    self.scroll_y = 0.0;
                }
                self.model_dirty = true;
            }
            ActiveRangeSource::NeedsFetch => {
                let live_pending_cover = self.custom_range.is_none()
                    && !self.engine.live_initialized
                    && matches!(
                        self.config.date_preset,
                        DateRangePreset::Today | DateRangePreset::ThisWeek
                    );
                if live_pending_cover {
                    self.range_loading = false;
                    self.range_error = None;
                    return;
                }
                self.range_loading = true;
                self.range_error = None;
                if reset_scroll {
                    self.scroll_y = 0.0;
                }
                if let Some(service) = self.service.as_mut() {
                    service.request_range(self.active_from, self.active_to);
                    bump_range_fetch();
                }
                self.model_dirty = true;
            }
        }
    }

    fn detail_cache_key(event: &IndexedEvent) -> SmolStr {
        event
            .raw
            .series_id
            .clone()
            .unwrap_or_else(|| event.raw.event_id.clone())
    }

    fn active_detail_for(
        &mut self,
        event: &IndexedEvent,
        now_ms: UnixMillis,
    ) -> Option<Arc<EconomicCalendarDetail>> {
        let key = Self::detail_cache_key(event);
        if let Some(cached) = self.engine.detail_cache.get(&key, now_ms.as_i64()) {
            return Some(cached);
        }
        if key != event.raw.event_id {
            return self
                .engine
                .detail_cache
                .get(&event.raw.event_id, now_ms.as_i64());
        }
        None
    }

    fn request_open_detail(&mut self, force: bool, now_ms: UnixMillis) {
        let Some(eid) = self.selected_event_id.clone() else {
            return;
        };
        let Some(ev) = self
            .engine
            .active_dataset()
            .and_then(|ds| ds.get_by_id(eid.as_str()))
            .cloned()
        else {
            return;
        };
        if !force && self.active_detail_for(&ev, now_ms).is_some() {
            self.detail_loading = false;
            self.detail_error = None;
            return;
        }
        if let Some(service) = self.service.as_mut()
            && service.request_detail(
                ev.raw.event_id.clone(),
                ev.raw.series_id.clone(),
                Some(DEFAULT_HISTORY_LIMIT),
                force,
            )
        {
            bump_detail_fetch();
            self.detail_loading = true;
            self.detail_error = None;
        }
    }

    fn open_inspector_for_selected(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(_eid) = self.selected_event_id.clone() else {
            return;
        };
        let now_ms = self.clock.now_ms();
        self.request_open_detail(false, now_ms);
        let panel_w = self.view.measure_panel_width(ctx.ui.window);
        if panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX {
            if let Some(mut modal) = self.modal_inspector.take() {
                modal.unmount(ctx.ui.window);
            }
            self.modal_event_id = None;
            self.docked_inspector_open = true;
            self.inspector_dirty = true;
            self.model_dirty = true;
        } else {
            self.docked_inspector_open = false;
            self.open_or_sync_modal_inspector(ctx);
        }
    }

    fn open_or_sync_modal_inspector(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(eid) = self.selected_event_id.clone() else {
            if let Some(mut modal) = self.modal_inspector.take() {
                modal.unmount(ctx.ui.window);
            }
            self.modal_event_id = None;
            return;
        };
        let now_ms = self.clock.now_ms();
        let Some(ev) = self
            .engine
            .active_dataset()
            .and_then(|ds| ds.get_by_id(eid.as_str()))
            .cloned()
        else {
            return;
        };
        let detail = self.active_detail_for(&ev, now_ms);
        let pinned = self
            .config
            .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref());
        let actions = self.view.inspector_actions_rc();

        if self.modal_inspector.is_some() && self.modal_event_id.as_ref() != Some(&eid) {
            if let Some(mut modal) = self.modal_inspector.take() {
                modal.unmount(ctx.ui.window);
            }
            self.modal_event_id = None;
        }

        if let Some(modal) = self.modal_inspector.as_mut() {
            let theme = ctx.ui.theme.clone();
            modal.body.sync_event(
                ctx.ui.window,
                &theme,
                &ctx.host.language,
                &ev,
                detail.as_ref(),
                self.detail_loading,
                self.detail_error.is_some(),
                pinned,
                self.inspector_period,
                self.last_time_zone,
                now_ms,
            );
        } else {
            let modal = ModalInspectorDom::open(
                &mut ctx.ui,
                &ctx.host.language,
                &ev,
                detail.as_ref(),
                self.detail_loading,
                self.detail_error.is_some(),
                pinned,
                self.inspector_period,
                self.last_time_zone,
                now_ms,
                self.dispatcher.clone(),
                actions,
            );
            self.modal_inspector = Some(modal);
            self.modal_event_id = Some(eid);
        }
    }

    fn close_inspector(&mut self, ctx: &mut WidgetContext<'_>) {
        let had_modal = if let Some(mut modal) = self.modal_inspector.take() {
            modal.unmount(ctx.ui.window);
            self.modal_event_id = None;
            true
        } else {
            false
        };
        let had_docked = self.docked_inspector_open;
        self.docked_inspector_open = false;
        if let Some(service) = self.service.as_mut() {
            service.cancel_detail();
        }
        self.detail_loading = false;
        self.detail_error = None;
        if had_docked || had_modal {
            let _ = ctx.ui.window.focus_node(self.view.list_stage_node(), false);
        }
        self.model_dirty = true;
    }

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let (stream_events, rpc_results, countdown_ticks) = {
            let Some(service) = self.service.as_mut() else {
                return;
            };
            (
                service.drain_stream_events(),
                service.drain_rpc_results(),
                service.drain_countdown_ticks(),
            )
        };

        let now_ms = self.clock.now_ms();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        let now_s = ctx.ui.window.clock_s();
        let tr = ctx.host.language.translate();
        let mut alert_diff: Option<SnapshotDiff> = None;

        for event in stream_events {
            match event {
                CalendarStreamEvent::Connecting => {
                    self.live_connecting = true;
                    self.status_dirty = true;
                }
                CalendarStreamEvent::Active => {
                    self.live_connecting = false;
                    self.live_error = None;
                    self.status_dirty = true;
                }
                CalendarStreamEvent::Loaded(snapshot) => {
                    self.live_connecting = false;
                    self.live_error = None;
                    let open_detail_id = (self.docked_inspector_open
                        || self.modal_inspector.is_some())
                    .then_some(self.selected_event_id.as_deref())
                    .flatten();
                    let diff = self.engine.ingest_live_snapshot(
                        &snapshot,
                        self.last_time_zone,
                        open_detail_id,
                    );
                    for change in &diff.landed_events {
                        if matches!(
                            change.kind,
                            ReleaseChangeKind::ActualLanded | ReleaseChangeKind::ActualRevised
                        ) {
                            self.flash_tracker.trigger(
                                change.event_id.clone(),
                                change.beat_outcome,
                                now_s,
                                reduce_motion,
                            );
                        }
                    }
                    if diff.invalidated_open_detail {
                        self.request_open_detail(true, now_ms);
                    }
                    let values_only = diff.values_only_incremental
                        && self.engine.view_rebuild_count() > 0
                        && self.engine.active_is_live
                        && !self.model_dirty
                        && now_ms.as_i64().div_euclid(60_000) == self.last_rebuild_minute;
                    if let Some(acc) = alert_diff.as_mut() {
                        acc.baseline_loaded |= diff.baseline_loaded;
                        acc.invalidated_open_detail |= diff.invalidated_open_detail;
                        acc.values_only_incremental &= diff.values_only_incremental;
                        acc.landed_events.extend(diff.landed_events);
                    } else {
                        alert_diff = Some(diff);
                    }
                    self.status_dirty = true;
                    if values_only {
                        self.values_dirty = true;
                    } else {
                        self.model_dirty = true;
                    }
                    self.inspector_dirty = true;
                    self.wake_schedule_dirty = true;
                    self.view.invalidate_row_hover_cache();

                    if self.custom_range.is_none() {
                        let today = local_today(now_ms, self.last_time_zone);
                        let (from, to) = resolve_preset_range(self.config.date_preset, today);
                        self.active_from = from;
                        self.active_to = to;
                    }
                    let keep_active_range_store = self.custom_range.is_some()
                        && self.engine.range_store.as_ref().is_some_and(|ds| {
                            ds.range_start == self.active_from && ds.range_end == self.active_to
                        });
                    if !keep_active_range_store {
                        self.activate_current_range(now_ms, false);
                    }
                }
                CalendarStreamEvent::Failed(err) => {
                    self.live_connecting = false;
                    self.live_error = Some(err);
                    self.alert_engine.mark_reconnecting();
                    self.engine.mark_reconnecting();
                    self.status_dirty = true;
                }
            }
        }

        for completion in rpc_results {
            match completion.result {
                CalendarRpcOutput::Range { from, to, result } => {
                    if (from, to) != (self.active_from, self.active_to) {
                        continue;
                    }
                    self.range_loading = false;
                    match result {
                        Ok(range) => {
                            self.range_error = None;
                            self.engine
                                .ingest_fetched_range(range, self.last_time_zone, now_ms);
                            self.scroll_y = 0.0;
                            self.model_dirty = true;
                            self.inspector_dirty = true;
                            self.view.invalidate_row_hover_cache();
                        }
                        Err(KytrixError::Cancelled) => {}
                        Err(err) => {
                            self.range_error = Some(EconomicCalendarError::from(err));
                            self.model_dirty = true;
                        }
                    }
                }
                CalendarRpcOutput::Detail {
                    event_id,
                    series_id,
                    result,
                } => {
                    let matches_selected = self.selected_event_id.as_deref()
                        == Some(event_id.as_str())
                        || self
                            .selected_event_id
                            .as_deref()
                            .and_then(|eid| self.engine.active_dataset()?.get_by_id(eid))
                            .is_some_and(|ev| {
                                ev.raw.event_id == event_id
                                    || (series_id.is_some() && ev.raw.series_id == series_id)
                            });
                    if matches_selected {
                        self.detail_loading = false;
                    }
                    match result {
                        Ok(detail) => {
                            let cache_key = detail
                                .series_id
                                .clone()
                                .or_else(|| series_id.clone())
                                .unwrap_or_else(|| detail.event_id.clone());
                            self.engine.detail_cache.insert(
                                cache_key,
                                Arc::clone(&detail),
                                now_ms.as_i64(),
                            );
                            if matches_selected {
                                self.detail_error = None;
                                self.inspector_dirty = true;
                            }
                        }
                        Err(KytrixError::Cancelled) => {}
                        Err(err) => {
                            if matches_selected {
                                self.detail_error = Some(EconomicCalendarError::from(err));
                                self.inspector_dirty = true;
                            }
                        }
                    }
                }
            }
        }

        if let Some(diff) = alert_diff.as_ref() {
            let alert_out = self.alert_engine.evaluate(
                &self.engine.live_store,
                self.engine.live_initialized,
                Some(diff),
                &self.config,
                self.search_query.as_str(),
                now_ms,
                tr,
            );
            if let Some(toast) = alert_out.toast {
                ctx.push_toast(toast);
            }
            if let Some(tone) = alert_out.chime {
                self.play_sound_tone(tone);
            }
        }

        let now_sec = now_ms.as_i64().div_euclid(1_000);
        let is_visible = ctx.is_visible();
        let visibility_changed = is_visible != self.last_visible;
        if visibility_changed {
            self.last_visible = is_visible;
            self.wake_schedule_dirty = true;
        }

        if countdown_ticks > 0
            || (self.engine.live_initialized
                && (now_sec != self.last_1hz_sec || (visibility_changed && is_visible)))
        {
            self.last_1hz_sec = now_sec;
            self.wake_schedule_dirty = true;
            if alert_diff.is_none() && self.engine.live_initialized {
                let alert_out = self.alert_engine.evaluate(
                    &self.engine.live_store,
                    self.engine.live_initialized,
                    None,
                    &self.config,
                    self.search_query.as_str(),
                    now_ms,
                    tr,
                );
                if let Some(toast) = alert_out.toast {
                    ctx.push_toast(toast);
                }
                if let Some(tone) = alert_out.chime {
                    self.play_sound_tone(tone);
                }
            }
            if is_visible {
                self.tick_1hz(ctx, now_ms);
            }
        }
    }

    fn sync_countdown_wake_schedule(&mut self, now_ms: UnixMillis, is_visible: bool) {
        if !self.wake_schedule_dirty {
            return;
        }
        self.wake_schedule_dirty = false;
        let delay = self.compute_next_wake_delay(now_ms, is_visible);
        if let Some(service) = self.service.as_mut() {
            service.set_next_wake_delay(delay);
        }
    }

    fn compute_next_wake_delay(&self, now_ms: UnixMillis, is_visible: bool) -> Option<Duration> {
        if self.account_id.is_none() || !self.engine.live_initialized {
            return None;
        }
        let now_i64 = now_ms.as_i64();
        let mut earliest: Option<i64> = None;
        let mut consider = |ts: i64| {
            if ts > now_i64 {
                earliest = Some(earliest.map_or(ts, |cur| cur.min(ts)));
            }
        };

        if let Some(alert_ms) = self
            .engine
            .next_pre_release_alert_wake_ms(&self.config, now_ms)
        {
            consider(alert_ms);
        }

        if is_visible {
            if self.engine.next_up_event(&self.config, now_ms).is_some() {
                let next_sec = (now_i64.div_euclid(1_000) + 1) * 1_000;
                consider(next_sec);
            }
            if let Some(vis_ms) = self
                .view
                .next_visible_countdown_wake_ms(&self.engine, now_ms)
            {
                consider(vis_ms);
            }
            if (self.docked_inspector_open || self.modal_inspector.is_some())
                && let Some(eid) = self.selected_event_id.as_deref()
                && let Some(ev) = self
                    .engine
                    .active_dataset()
                    .and_then(|ds| ds.get_by_id(eid))
                && let Some(at) = ev.at_ms
                && let Some(insp_ms) = next_countdown_or_elapsed_boundary_ms(at, now_i64)
            {
                consider(insp_ms);
            }
        }

        earliest.map(|ts| Duration::from_millis((ts - now_i64).max(1) as u64))
    }

    fn play_sound_tone(&self, tone: CalendarTone) {
        if let Some(audio) = &self.audio {
            let _ = audio.play_cue(tone.cue_id().as_str());
        }
    }

    fn tick_1hz(&mut self, ctx: &mut WidgetContext<'_>, now_ms: UnixMillis) {
        let theme = ctx.ui.theme.clone();
        let next_up = self.engine.next_up_event(&self.config, now_ms);
        self.view
            .sync_next_up(ctx.ui.window, &theme, &ctx.host.language, next_up, now_ms);
        self.view.sync_1hz_countdowns(
            ctx.ui.window,
            &theme,
            &ctx.host.language,
            &self.engine,
            self.last_time_zone,
            now_ms,
        );
        if self.docked_inspector_open
            && let Some(eid) = self.selected_event_id.as_deref()
            && let Some(ev) = self
                .engine
                .active_dataset()
                .and_then(|ds| ds.get_by_id(eid))
        {
            self.view.dock_inspector_mut().sync_countdown_only(
                ctx.ui.window,
                ev,
                now_ms,
                &ctx.host.language,
            );
        }
        if let Some(modal) = self.modal_inspector.as_mut()
            && let Some(eid) = self.selected_event_id.as_deref()
            && let Some(ev) = self
                .engine
                .active_dataset()
                .and_then(|ds| ds.get_by_id(eid))
        {
            modal
                .body
                .sync_countdown_only(ctx.ui.window, ev, now_ms, &ctx.host.language);
        }
    }

    fn apply_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        self.view_actions.clear();
        self.view.drain_actions(&mut self.view_actions);
        let actions = std::mem::take(&mut self.view_actions);
        for action in actions {
            self.handle_view_action(action, ctx);
        }

        self.inspector_actions.clear();
        self.view
            .drain_inspector_actions(&mut self.inspector_actions);
        let i_actions = std::mem::take(&mut self.inspector_actions);
        for action in i_actions {
            self.handle_inspector_action(action, ctx);
        }
    }

    fn handle_view_action(&mut self, action: ViewAction, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        let today = local_today(now_ms, self.last_time_zone);

        match action {
            ViewAction::SelectPreset(preset) => {
                self.config.date_preset = preset;
                self.custom_range = None;
                let (from, to) = resolve_preset_range(preset, today);
                self.active_from = from;
                self.active_to = to;
                self.auto_now_applied = false;
                self.user_scrolled = false;
                self.view.close_popup(ctx.ui.window);
                ctx.mark_config_dirty();
                self.toolbar_dirty = true;
                self.activate_current_range(now_ms, true);
            }
            ViewAction::ToggleDatePopover => {
                if self.view.is_date_popover_open() {
                    self.view.close_popup(ctx.ui.window);
                } else {
                    let theme = ctx.ui.theme.clone();
                    self.view.hide_row_hover(ctx.ui.window, &theme);
                    self.view.open_date_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        self.active_from,
                        self.active_to,
                    );
                }
            }
            ViewAction::ApplyCustomRange(from, to) => {
                self.custom_range = Some((from, to));
                self.active_from = from;
                self.active_to = to;
                self.view.close_popup(ctx.ui.window);
                self.toolbar_dirty = true;
                self.activate_current_range(now_ms, true);
            }
            ViewAction::BackToThisWeek => {
                self.config.date_preset = DateRangePreset::ThisWeek;
                self.custom_range = None;
                let (from, to) = resolve_preset_range(DateRangePreset::ThisWeek, today);
                self.active_from = from;
                self.active_to = to;
                self.auto_now_applied = false;
                self.user_scrolled = false;
                ctx.mark_config_dirty();
                self.toolbar_dirty = true;
                self.activate_current_range(now_ms, true);
            }
            ViewAction::TogglePinnedOnly => {
                self.config.pinned_only = !self.config.pinned_only;
                self.sync_filters_changed(ctx);
            }
            ViewAction::ToggleUpcomingOnly => {
                self.config.upcoming_only = !self.config.upcoming_only;
                self.sync_filters_changed(ctx);
            }
            ViewAction::ToggleFilterPopover => {
                if self.view.is_filter_popover_open() {
                    self.view.close_popup(ctx.ui.window);
                } else {
                    let theme = ctx.ui.theme.clone();
                    self.view.hide_row_hover(ctx.ui.window, &theme);
                    let extra: Vec<SmolStr> = self
                        .engine
                        .active_dataset()
                        .map(|ds| ds.extra_countries.keys().cloned().collect())
                        .unwrap_or_default();
                    self.view.open_filter_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &self.config,
                        &extra,
                    );
                }
            }
            ViewAction::SetImportanceFilter(mask) => {
                if self.config.importances != mask {
                    self.config.importances = mask;
                    self.sync_filters_changed(ctx);
                } else {
                    let theme = ctx.ui.theme.clone();
                    self.view
                        .sync_open_filter_popover(ctx.ui.window, &theme, &self.config);
                }
            }
            ViewAction::SetCountryFilter(countries) => {
                if self.config.countries != countries {
                    self.config.countries = countries;
                    self.sync_filters_changed(ctx);
                } else {
                    let theme = ctx.ui.theme.clone();
                    self.view
                        .sync_open_filter_popover(ctx.ui.window, &theme, &self.config);
                }
            }
            ViewAction::ApplyRegionPreset(region) => {
                let next: Vec<SmolStr> = region
                    .codes()
                    .iter()
                    .map(|c| SmolStr::new_static(c))
                    .collect();
                if self.config.countries != next {
                    self.config.countries = next;
                    self.sync_filters_changed(ctx);
                }
            }
            ViewAction::SetCategoryFilter(mask) => {
                if self.config.categories != mask {
                    self.config.categories = mask;
                    self.sync_filters_changed(ctx);
                } else {
                    let theme = ctx.ui.theme.clone();
                    self.view
                        .sync_open_filter_popover(ctx.ui.window, &theme, &self.config);
                }
            }
            ViewAction::ResetAllFilters => {
                self.config.reset_filters();
                self.search_query = SmolStr::new_static("");
                let _ = self
                    .view
                    .search_input_mut()
                    .set_value(ctx.ui.window, "", false);
                self.sync_filters_changed(ctx);
            }
            ViewAction::SearchChanged(q) => {
                if self.search_query != q {
                    self.search_query = q;
                    self.scroll_y = 0.0;
                    self.model_dirty = true;
                }
            }
            ViewAction::ToggleAlertPopover => {
                if self.view.is_alert_popover_open() {
                    self.view.close_popup(ctx.ui.window);
                } else {
                    let theme = ctx.ui.theme.clone();
                    self.view.hide_row_hover(ctx.ui.window, &theme);
                    self.view
                        .open_alert_popover(&mut ctx.ui, &ctx.host.language, &self.config);
                }
            }
            ViewAction::ToggleSoundEnabled => {
                self.config.alerts.sound_enabled = !self.config.alerts.sound_enabled;
                self.wake_schedule_dirty = true;
                ctx.mark_config_dirty();
                let theme = ctx.ui.theme.clone();
                self.view
                    .sync_open_alert_popover(ctx.ui.window, &theme, &self.config);
            }
            ViewAction::ToggleToastEnabled => {
                self.config.alerts.toast_enabled = !self.config.alerts.toast_enabled;
                self.wake_schedule_dirty = true;
                ctx.mark_config_dirty();
                let theme = ctx.ui.theme.clone();
                self.view
                    .sync_open_alert_popover(ctx.ui.window, &theme, &self.config);
            }
            ViewAction::ToggleOnRelease => {
                self.config.alerts.on_release = !self.config.alerts.on_release;
                self.wake_schedule_dirty = true;
                ctx.mark_config_dirty();
                let theme = ctx.ui.theme.clone();
                self.view
                    .sync_open_alert_popover(ctx.ui.window, &theme, &self.config);
            }
            ViewAction::SetAlertScope(scope) => {
                if self.config.alerts.scope != scope {
                    self.config.alerts.scope = scope;
                    self.wake_schedule_dirty = true;
                    ctx.mark_config_dirty();
                    let theme = ctx.ui.theme.clone();
                    self.view
                        .sync_open_alert_popover(ctx.ui.window, &theme, &self.config);
                }
            }
            ViewAction::SetPreReleaseLead(lead) => {
                if self.config.alerts.lead_time != lead {
                    self.config.alerts.lead_time = lead;
                    self.wake_schedule_dirty = true;
                    ctx.mark_config_dirty();
                    let theme = ctx.ui.theme.clone();
                    self.view
                        .sync_open_alert_popover(ctx.ui.window, &theme, &self.config);
                }
            }
            ViewAction::JumpToNow => {
                let (_, vp_h, _) = self.view.measure_list_viewport(ctx.ui.window);
                if let Some(target_y) = self.engine.initial_now_scroll_y(vp_h) {
                    self.scroll_y = target_y;
                } else if let Some(now_idx) = self.engine.now_row_index {
                    let y = self.engine.row_offsets.get(now_idx).copied().unwrap_or(0.0);
                    let max_y = (self.engine.total_height - vp_h).max(0.0);
                    self.scroll_y = clamp_f32(y, 0.0, max_y);
                }
                self.user_scrolled = true;
                self.scroll_dirty = true;
            }
            ViewAction::JumpToNextUp(eid) => {
                if !self.engine.active_is_live {
                    self.config.date_preset = DateRangePreset::ThisWeek;
                    self.custom_range = None;
                    let (from, to) = resolve_preset_range(DateRangePreset::ThisWeek, today);
                    self.active_from = from;
                    self.active_to = to;
                    self.activate_current_range(now_ms, false);
                    let tier_heights = self.view.list_tier().row_heights();
                    self.engine.rebuild_view(
                        &self.config,
                        self.search_query.as_str(),
                        self.active_from,
                        self.active_to,
                        self.last_time_zone,
                        now_ms,
                        tier_heights,
                    );
                }
                self.selected_event_id = Some(eid.clone());
                if let Some(row_idx) = self.engine.row_index_for_event_id(eid.as_str()) {
                    let (_, vp_h, _) = self.view.measure_list_viewport(ctx.ui.window);
                    let y = self.engine.row_offsets.get(row_idx).copied().unwrap_or(0.0);
                    let max_y = (self.engine.total_height - vp_h).max(0.0);
                    self.scroll_y = clamp_f32(y - vp_h * 0.35, 0.0, max_y);
                    self.user_scrolled = true;
                }
                self.open_inspector_for_selected(ctx);
                self.model_dirty = true;
            }
            ViewAction::ScrollBy(dy) => {
                let (_, vp_h, _) = self.view.measure_list_viewport(ctx.ui.window);
                let max_y = self.view.max_scroll_y(&self.engine, vp_h);
                let next_y = clamp_f32(self.scroll_y + dy, 0.0, max_y);
                if (next_y - self.scroll_y).abs() > 0.01 {
                    self.scroll_y = next_y;
                    self.user_scrolled = true;
                    let theme = ctx.ui.theme.clone();
                    self.view.hide_row_hover(ctx.ui.window, &theme);
                    self.scroll_dirty = true;
                }
            }
            ViewAction::ScrollToY(target_y) => {
                let (_, vp_h, _) = self.view.measure_list_viewport(ctx.ui.window);
                let max_y = self.view.max_scroll_y(&self.engine, vp_h);
                let next_y = clamp_f32(target_y, 0.0, max_y);
                if (next_y - self.scroll_y).abs() > 0.01 {
                    self.scroll_y = next_y;
                    self.user_scrolled = true;
                    let theme = ctx.ui.theme.clone();
                    self.view.hide_row_hover(ctx.ui.window, &theme);
                    self.scroll_dirty = true;
                }
            }
            ViewAction::HoverRow { row_idx, pos } => {
                let was_hovering = self.view.row_hover_card_root().is_some();
                self.last_hover_pos = Some(pos);
                self.show_row_hover_for(ctx, row_idx, pos);
                if was_hovering != self.view.row_hover_card_root().is_some() {
                    self.wake_schedule_dirty = true;
                }
            }
            ViewAction::HoverMove { row_idx, pos } => {
                let was_hovering = self.view.row_hover_card_root().is_some();
                self.last_hover_pos = Some(pos);
                if self.view.active_popup_root().is_some() || self.modal_inspector.is_some() {
                    self.view.hide_row_hover(ctx.ui.window, &ctx.ui.theme);
                } else if self.view.is_row_hover_visible_for(row_idx) {
                    self.view.move_row_hover(ctx.ui.window, &ctx.ui.theme, pos);
                } else {
                    self.show_row_hover_for(ctx, row_idx, pos);
                }
                if was_hovering != self.view.row_hover_card_root().is_some() {
                    self.wake_schedule_dirty = true;
                }
            }
            ViewAction::HoverLeave => {
                self.last_hover_pos = None;
                let was_hovering = self.view.row_hover_card_root().is_some();
                self.view.hide_row_hover(ctx.ui.window, &ctx.ui.theme);
                if was_hovering {
                    self.wake_schedule_dirty = true;
                }
            }
            ViewAction::ClickRow(row_idx) => {
                if let Some(ev) = self.engine.row_event(row_idx) {
                    let eid = ev.raw.event_id.clone();
                    let theme = ctx.ui.theme.clone();
                    self.view.hide_row_hover(ctx.ui.window, &theme);
                    self.selected_event_id = Some(eid);
                    self.open_inspector_for_selected(ctx);
                }
            }
            ViewAction::OpenRowContextMenu { row_idx, pos } => {
                let Some(ev) = self.engine.row_event(row_idx).cloned() else {
                    return;
                };
                let pinned = self
                    .config
                    .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref());
                let has_filters = self.config.has_active_filters() || !self.search_query.is_empty();
                let theme = ctx.ui.theme.clone();
                self.view.hide_row_hover(ctx.ui.window, &theme);
                self.view.open_row_context_menu(
                    &mut ctx.ui,
                    &ctx.host.language,
                    &ev,
                    pinned,
                    has_filters,
                    pos,
                );
            }
            ViewAction::ContextPin(eid) => {
                self.toggle_pin_by_id(eid.as_str(), ctx, now_ms);
            }
            ViewAction::ContextInspect(eid) => {
                self.selected_event_id = Some(eid);
                self.open_inspector_for_selected(ctx);
            }
            ViewAction::ContextCopy(eid) => {
                self.copy_event_summary(eid.as_str(), ctx);
            }
            ViewAction::ContextOnlyCountry(cc) => {
                self.config.countries = vec![cc];
                self.sync_filters_changed(ctx);
            }
            ViewAction::ContextOnlyCategory(cat) => {
                self.config.categories = crate::config::CategoryMask::EMPTY.with(cat);
                self.sync_filters_changed(ctx);
            }
            ViewAction::ContextClearFilters => {
                self.config.reset_filters();
                self.search_query = SmolStr::new_static("");
                let _ = self
                    .view
                    .search_input_mut()
                    .set_value(ctx.ui.window, "", false);
                self.sync_filters_changed(ctx);
            }
            ViewAction::KeyStep(delta) => {
                self.step_selection(delta, ctx);
            }
            ViewAction::KeyActivate => {
                if self.selected_event_id.is_some() {
                    self.open_inspector_for_selected(ctx);
                }
            }
            ViewAction::EscapePressed => {
                if self.view.active_popup_root().is_some() {
                    self.view.close_popup(ctx.ui.window);
                } else if self.modal_inspector.is_some() || self.docked_inspector_open {
                    self.close_inspector(ctx);
                }
            }
            ViewAction::PopupDismissed(pid) => {
                self.view.clear_popup_if_id(pid);
            }
        }
    }

    fn handle_inspector_action(&mut self, action: InspectorAction, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        match action {
            InspectorAction::TogglePin(eid) => {
                self.toggle_pin_by_id(eid.as_str(), ctx, now_ms);
            }
            InspectorAction::CopySummary(eid) => {
                self.copy_event_summary(eid.as_str(), ctx);
            }
            InspectorAction::Close => {
                self.close_inspector(ctx);
            }
            InspectorAction::SelectPeriod(period) => {
                if self.inspector_period != period {
                    self.inspector_period = period;
                    self.inspector_dirty = true;
                }
            }
            InspectorAction::ChartHoverMove(pos) => {
                if let Some(modal) = self.modal_inspector.as_mut() {
                    modal
                        .body
                        .handle_chart_hover(ctx.ui.window, &ctx.ui.theme, pos);
                } else if self.docked_inspector_open {
                    self.view.dock_inspector_mut().handle_chart_hover(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        pos,
                    );
                }
            }
            InspectorAction::ChartHoverLeave => {
                if let Some(modal) = self.modal_inspector.as_mut() {
                    modal.body.clear_chart_hover(ctx.ui.window, &ctx.ui.theme);
                }
                if self.docked_inspector_open {
                    self.view
                        .dock_inspector_mut()
                        .clear_chart_hover(ctx.ui.window, &ctx.ui.theme);
                }
            }
            InspectorAction::OpenSourceUrl(url) => {
                ctx.host.open_url(url.as_str());
            }
            InspectorAction::FilterCountry(cc) => {
                self.config.countries = vec![cc];
                self.sync_filters_changed(ctx);
            }
            InspectorAction::FilterCategory(cat) => {
                self.config.categories = crate::config::CategoryMask::EMPTY.with(cat);
                self.sync_filters_changed(ctx);
            }
            InspectorAction::PlotLayoutChanged => {
                let needs_sync = self
                    .modal_inspector
                    .as_ref()
                    .is_some_and(|m| m.body.plot_size_changed(ctx.ui.window))
                    || (self.docked_inspector_open
                        && self.view.dock_inspector().plot_size_changed(ctx.ui.window));
                if needs_sync {
                    self.inspector_dirty = true;
                }
            }
            InspectorAction::ModalDismissed(pid) => {
                let matches = self
                    .modal_inspector
                    .as_ref()
                    .is_some_and(|m| m.modal.id() == pid);
                if matches {
                    if let Some(mut modal) = self.modal_inspector.take() {
                        modal.body.unmount(ctx.ui.window);
                    }
                    self.modal_event_id = None;
                    if let Some(service) = self.service.as_mut() {
                        service.cancel_detail();
                    }
                    self.detail_loading = false;
                    self.detail_error = None;
                    let _ = ctx.ui.window.focus_node(self.view.list_stage_node(), false);
                }
            }
        }
    }

    fn sync_filters_changed(&mut self, ctx: &mut WidgetContext<'_>) {
        ctx.mark_config_dirty();
        self.scroll_y = 0.0;
        self.toolbar_dirty = true;
        self.model_dirty = true;
        let theme = ctx.ui.theme.clone();
        self.view
            .sync_open_filter_popover(ctx.ui.window, &theme, &self.config);
    }

    fn toggle_pin_by_id(
        &mut self,
        event_id: &str,
        ctx: &mut WidgetContext<'_>,
        now_ms: UnixMillis,
    ) {
        let ev = self
            .engine
            .active_dataset()
            .and_then(|ds| ds.get_by_id(event_id))
            .cloned();
        let series_id = ev.as_ref().and_then(|e| e.raw.series_id.as_deref());
        let expires_at_ms = ev
            .as_ref()
            .and_then(|e| e.at_ms)
            .unwrap_or_else(|| now_ms.as_i64())
            .saturating_add(PINNED_EVENT_EXPIRY_GRACE_MS);
        self.config
            .toggle_pin(event_id, series_id, expires_at_ms, now_ms.as_i64());
        self.engine.sync_pin_cache(&self.config);
        self.wake_schedule_dirty = true;
        ctx.mark_config_dirty();
        let theme = ctx.ui.theme.clone();
        self.view
            .sync_open_filter_popover(ctx.ui.window, &theme, &self.config);
        self.toolbar_dirty = true;
        self.model_dirty = true;
        self.inspector_dirty = true;
    }

    fn copy_event_summary(&self, event_id: &str, ctx: &WidgetContext<'_>) {
        let Some(ev) = self
            .engine
            .active_dataset()
            .and_then(|ds| ds.get_by_id(event_id))
        else {
            return;
        };
        let text = format_clipboard_summary(
            &ev.raw,
            self.last_time_zone,
            ev.surprise_display.as_deref(),
            ctx.host.language.translate(),
        );
        ctx.host.set_clipboard(text.as_str());
    }

    fn step_selection(&mut self, delta: i32, ctx: &mut WidgetContext<'_>) {
        if self.engine.rows.is_empty() {
            return;
        }
        let event_rows: Vec<usize> = self
            .engine
            .rows
            .iter()
            .enumerate()
            .filter_map(|(idx, r)| matches!(r, crate::engine::DisplayRow::Event(_)).then_some(idx))
            .collect();
        if event_rows.is_empty() {
            return;
        }

        let current_pos = self
            .selected_event_id
            .as_deref()
            .and_then(|eid| self.engine.row_index_for_event_id(eid))
            .and_then(|ridx| event_rows.iter().position(|&idx| idx == ridx));

        let next_pos = match current_pos {
            Some(pos) if delta < 0 => pos.saturating_sub((-delta) as usize),
            Some(pos) => (pos + delta as usize).min(event_rows.len() - 1),
            None if delta < 0 => event_rows.len() - 1,
            None => 0,
        };
        let next_row_idx = event_rows[next_pos];
        let Some(ev) = self.engine.row_event(next_row_idx) else {
            return;
        };
        let next_eid = ev.raw.event_id.clone();
        if self.selected_event_id.as_ref() != Some(&next_eid) {
            self.selected_event_id = Some(next_eid);
            let (_, vp_h, _) = self.view.measure_list_viewport(ctx.ui.window);
            let row_y = self
                .engine
                .row_offsets
                .get(next_row_idx)
                .copied()
                .unwrap_or(0.0);
            let row_h = self
                .engine
                .row_heights
                .get(next_row_idx)
                .copied()
                .unwrap_or(28.0);
            if row_y < self.scroll_y {
                self.scroll_y = row_y;
                self.user_scrolled = true;
            } else if row_y + row_h > self.scroll_y + vp_h {
                let max_y = (self.engine.total_height - vp_h).max(0.0);
                self.scroll_y = clamp_f32(row_y + row_h - vp_h, 0.0, max_y);
                self.user_scrolled = true;
            }
            self.scroll_dirty = true;
            if self.docked_inspector_open || self.modal_inspector.is_some() {
                let now_ms = self.clock.now_ms();
                self.request_open_detail(false, now_ms);
                self.inspector_dirty = true;
            }
        }
    }

    fn show_row_hover_for(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        row_idx: usize,
        pos: LogicalPoint,
    ) {
        if self.view.active_popup_root().is_some() || self.modal_inspector.is_some() {
            self.view.hide_row_hover(ctx.ui.window, &ctx.ui.theme);
            return;
        }
        let Some(ev) = self.engine.row_event(row_idx) else {
            self.view.hide_row_hover(ctx.ui.window, &ctx.ui.theme);
            return;
        };
        let now_ms = self.clock.now_ms();
        self.view.show_row_hover(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            ev,
            row_idx,
            self.last_time_zone,
            now_ms,
            pos,
        );
    }

    fn sync_row_hover(&mut self, ctx: &mut WidgetContext<'_>, pos: LogicalPoint) {
        if self.view.active_popup_root().is_some() || self.modal_inspector.is_some() {
            self.view.hide_row_hover(ctx.ui.window, &ctx.ui.theme);
            return;
        }
        let Some(row_idx) = self
            .view
            .hit_test_row(ctx.ui.window, &self.engine, self.scroll_y, pos)
        else {
            self.view.hide_row_hover(ctx.ui.window, &ctx.ui.theme);
            return;
        };
        self.show_row_hover_for(ctx, row_idx, pos);
    }

    fn flush_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        let theme = ctx.ui.theme.clone();

        let (vp_w, mut vp_h, _) = self.view.measure_list_viewport(ctx.ui.window);
        if (vp_w - self.last_list_width).abs() > 0.5 || (vp_h - self.last_list_height).abs() > 0.5 {
            self.last_list_width = vp_w;
            self.last_list_height = vp_h;
            self.model_dirty = true;
            if self.docked_inspector_open {
                self.inspector_dirty = true;
            }
        }

        let panel_w = self.view.measure_panel_width(ctx.ui.window);
        if self.docked_inspector_open && panel_w < INSPECTOR_DOCK_BREAKPOINT_PX {
            self.docked_inspector_open = false;
            if let Some(service) = self.service.as_mut() {
                service.cancel_detail();
            }
            self.detail_loading = false;
            self.detail_error = None;
            self.model_dirty = true;
        } else if !self.docked_inspector_open
            && self.modal_inspector.is_some()
            && panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX
        {
            if let Some(mut modal) = self.modal_inspector.take() {
                modal.unmount(ctx.ui.window);
            }
            self.modal_event_id = None;
            self.docked_inspector_open = true;
            self.inspector_dirty = true;
        }
        if let Some(modal) = self.modal_inspector.as_mut() {
            modal.sync_viewport(ctx.ui.window);
        }

        let (tier_changed, toolbar_tier_changed) = self.view.sync_responsive(
            ctx.ui.window,
            &theme,
            self.docked_inspector_open,
            self.splitter_ratio,
            self.custom_range.is_some(),
            self.config.active_filter_count(),
        );
        if tier_changed {
            vp_h = self.view.measure_list_viewport(ctx.ui.window).1;
            self.last_list_height = vp_h;
            self.model_dirty = true;
            self.styles_dirty = true;
        }

        if self.toolbar_dirty || toolbar_tier_changed {
            self.toolbar_dirty = false;
            self.view.sync_toolbar(
                ctx.ui.window,
                &theme,
                &ctx.host.language,
                &self.config,
                self.custom_range,
            );
        }

        let was_model_dirty = self.model_dirty || self.values_dirty;
        let need_model_sync = self.model_dirty || self.styles_dirty || tier_changed;
        let need_list_sync = need_model_sync || self.scroll_dirty;
        if need_list_sync {
            if self.model_dirty || tier_changed {
                let heights = self.view.list_tier().row_heights();
                self.engine.rebuild_view(
                    &self.config,
                    self.search_query.as_str(),
                    self.active_from,
                    self.active_to,
                    self.last_time_zone,
                    now_ms,
                    heights,
                );
                self.last_rebuild_minute = now_ms.as_i64().div_euclid(60_000);
                if !self.auto_now_applied
                    && !self.user_scrolled
                    && self.scroll_y == 0.0
                    && self.engine.active_is_live
                    && self.engine.live_initialized
                {
                    if let Some(target_y) = self.engine.initial_now_scroll_y(vp_h) {
                        self.scroll_y = target_y;
                    }
                    self.auto_now_applied = true;
                }
            }
            let max_y = (self.engine.total_height - vp_h).max(0.0);
            self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_y);

            if need_model_sync {
                let next_up = self.engine.next_up_event(&self.config, now_ms);
                self.view
                    .sync_next_up(ctx.ui.window, &theme, &ctx.host.language, next_up, now_ms);
            }

            let (show_jump_now, now_above) = self.compute_show_jump_now(vp_h);
            self.view.sync_list(
                &mut ctx.ui,
                &ctx.host.language,
                &self.engine,
                &self.config,
                &mut self.flash_tracker,
                self.scroll_y,
                self.selected_event_id.as_deref(),
                self.last_time_zone,
                now_ms,
                show_jump_now,
                now_above,
                self.styles_dirty || tier_changed,
            );
            self.scroll_y = self.view.list_scroll_y();

            if need_model_sync {
                let total_in_range = self
                    .engine
                    .active_dataset()
                    .map(|ds| {
                        ds.events
                            .iter()
                            .filter(|ev| {
                                ev.local_date >= self.active_from && ev.local_date <= self.active_to
                            })
                            .count()
                    })
                    .unwrap_or(0);
                let synced_at = self
                    .engine
                    .active_dataset()
                    .map_or(now_ms, |ds| ds.updated_at_ms);
                self.view.sync_footer(
                    ctx.ui.window,
                    &ctx.host.language,
                    self.engine.matched_events,
                    total_in_range,
                    self.engine.active_is_live,
                    synced_at,
                    self.last_time_zone,
                );

                let empty_msg = self.compute_empty_notice(&ctx.host.language);
                self.view.sync_empty_notice(ctx.ui.window, empty_msg);
            }

            self.model_dirty = false;
            self.values_dirty = false;
            self.scroll_dirty = false;
            self.styles_dirty = false;
            self.wake_schedule_dirty = true;
        } else if self.values_dirty {
            self.values_dirty = false;
            self.view.rebind_visible_list(
                &mut ctx.ui,
                &ctx.host.language,
                &self.engine,
                &self.config,
                &mut self.flash_tracker,
                self.selected_event_id.as_deref(),
                self.last_time_zone,
                now_ms,
            );
            let total_in_range = self
                .engine
                .active_dataset()
                .map(|ds| {
                    ds.events
                        .iter()
                        .filter(|ev| {
                            ev.local_date >= self.active_from && ev.local_date <= self.active_to
                        })
                        .count()
                })
                .unwrap_or(0);
            let synced_at = self
                .engine
                .active_dataset()
                .map_or(now_ms, |ds| ds.updated_at_ms);
            self.view.sync_footer(
                ctx.ui.window,
                &ctx.host.language,
                self.engine.matched_events,
                total_in_range,
                self.engine.active_is_live,
                synced_at,
                self.last_time_zone,
            );
            self.wake_schedule_dirty = true;
        }

        if was_model_dirty
            && self.view.row_hover_card_root().is_some()
            && let Some(pos) = self.last_hover_pos
        {
            self.sync_row_hover(ctx, pos);
        }

        let dock_plot_changed = self.docked_inspector_open
            && self.view.dock_inspector().plot_size_changed(ctx.ui.window);
        let modal_plot_changed = self
            .modal_inspector
            .as_ref()
            .is_some_and(|m| m.body.plot_size_changed(ctx.ui.window));
        if self.inspector_dirty || dock_plot_changed || modal_plot_changed {
            self.inspector_dirty = false;
            if self.docked_inspector_open {
                if let Some(eid) = self.selected_event_id.clone()
                    && let Some(ev) = self
                        .engine
                        .active_dataset()
                        .and_then(|ds| ds.get_by_id(eid.as_str()))
                        .cloned()
                {
                    let detail = self.active_detail_for(&ev, now_ms);
                    let pinned = self
                        .config
                        .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref());
                    self.view.dock_inspector_mut().sync_event(
                        ctx.ui.window,
                        &theme,
                        &ctx.host.language,
                        &ev,
                        detail.as_ref(),
                        self.detail_loading,
                        self.detail_error.is_some(),
                        pinned,
                        self.inspector_period,
                        self.last_time_zone,
                        now_ms,
                    );
                } else {
                    self.docked_inspector_open = false;
                    let (tier_changed, toolbar_tier_changed) = self.view.sync_responsive(
                        ctx.ui.window,
                        &theme,
                        false,
                        self.splitter_ratio,
                        self.custom_range.is_some(),
                        self.config.active_filter_count(),
                    );
                    if toolbar_tier_changed {
                        self.view.sync_toolbar(
                            ctx.ui.window,
                            &theme,
                            &ctx.host.language,
                            &self.config,
                            self.custom_range,
                        );
                    }
                    if tier_changed {
                        self.styles_dirty = true;
                    }
                    self.model_dirty = true;
                }
            }
            if self.modal_inspector.is_some() {
                self.open_or_sync_modal_inspector(ctx);
            }
        }

        if self.status_dirty {
            self.status_dirty = false;
            let (state, has_content) = self.current_status(&ctx.host.language);
            ctx.set_status(state, has_content);
        }

        self.sync_countdown_wake_schedule(now_ms, ctx.is_visible());
    }

    fn compute_show_jump_now(&self, vp_h: f32) -> (bool, bool) {
        let Some(now_idx) = self.engine.now_row_index else {
            return (false, false);
        };
        let Some(&now_y) = self.engine.row_offsets.get(now_idx) else {
            return (false, false);
        };
        let now_above = now_y < self.scroll_y;
        let show = now_above || now_y > self.scroll_y + vp_h - 16.0;
        (show, now_above)
    }

    fn compute_empty_notice(&self, lang: &LanguageState) -> Option<SmolStr> {
        if self.account_id.is_none() || self.live_error.is_some() {
            return None;
        }
        if self.range_loading && self.engine.rows.is_empty() {
            return Some(lang.text("widget.economic_calendar.loading_range"));
        }
        if let Some(err) = &self.range_error
            && self.engine.rows.is_empty()
        {
            return Some(err.localized_message(lang));
        }
        if !self.engine.rows.is_empty() {
            return None;
        }
        let has_dataset = self
            .engine
            .active_dataset()
            .is_some_and(|d| !d.events.is_empty());
        if has_dataset {
            Some(lang.text("widget.economic_calendar.empty_no_matches"))
        } else if self.engine.live_initialized || !self.engine.active_is_live {
            Some(lang.text("widget.economic_calendar.empty_snapshot"))
        } else {
            None
        }
    }
}

fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.economic_calendar.logged_out");
    let text = raw
        .replace("<p align=\"center\">", "")
        .replace("<p>", "")
        .replace("</p>", "");
    NoticeSpec::new(LocalizedText::literal(SmolStr::new(text.trim())))
        .with_icon(Some(IconName::Calendar))
}

impl Widget for EconomicCalendarWidget {
    type Config = EconomicCalendarConfig;
    type Warm = CalendarWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.economic_calendar"),
        "widget.names.economic_calendar",
        WidgetCategory::Macro,
        IconName::Calendar,
        EconomicCalendarConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.economic_calendar")
    .with_min_size(320.0, 200.0)
    .with_sound_cues(ECONOMIC_CALENDAR_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let clock: Arc<dyn CalendarClock> = ctx
            .host
            .service::<dyn CalendarClock>()
            .unwrap_or_else(|| Arc::new(SystemCalendarClock));
        let audio = ctx.host.audio();

        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let last_market_scheme = ctx.ui.theme.config.market_scheme;

        let now_ms = clock.now_ms();
        let mut config = init.config;
        config.normalize_at(now_ms.as_i64());

        let matching_warm = init
            .warm
            .filter(|w| account_id.as_ref() == Some(&w.account_id));
        let (
            search_query,
            custom_range,
            selected_event_id,
            scroll_y,
            user_scrolled,
            inspector_period,
            splitter_ratio,
        ) = if let Some(warm) = matching_warm {
            (
                warm.search_query,
                warm.custom_range,
                warm.selected_event_id,
                warm.scroll_y.max(0.0),
                warm.scroll_y > 0.0,
                warm.inspector_period,
                clamp_splitter_ratio(warm.splitter_ratio),
            )
        } else {
            let def = CalendarWarm::default();
            (
                def.search_query,
                def.custom_range,
                def.selected_event_id,
                0.0,
                false,
                def.inspector_period,
                def.splitter_ratio,
            )
        };

        let today = local_today(now_ms, last_time_zone);
        let (active_from, active_to) =
            custom_range.unwrap_or_else(|| resolve_preset_range(config.date_preset, today));

        let dispatcher = ctx.host.dispatcher.clone();
        let view = EconomicCalendarView::mount(
            init.body_slot,
            init.header_slot,
            &mut ctx.ui,
            &ctx.host.language,
            &config,
            custom_range,
            inspector_period,
            search_query.as_str(),
            dispatcher.clone(),
        );
        let panel_w = view.measure_panel_width(ctx.ui.window);
        let docked_inspector_open =
            selected_event_id.is_some() && panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX;

        let mut widget = Self {
            body_slot: init.body_slot,
            view,
            view_actions: Vec::with_capacity(8),
            inspector_actions: Vec::with_capacity(8),
            config,
            search_query,
            custom_range,
            active_from,
            active_to,
            selected_event_id,
            docked_inspector_open,
            modal_inspector: None,
            modal_event_id: None,
            inspector_period,
            splitter_ratio,
            scroll_y,
            user_scrolled,
            auto_now_applied: user_scrolled,
            last_list_width: 0.0,
            last_list_height: 0.0,
            engine: CalendarEngine::new(),
            alert_engine: AlertEngine::new(),
            flash_tracker: CalendarFlashTracker::new(),
            clock,
            dispatcher,
            audio,
            data_source: None,
            service: None,
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_market_scheme,
            live_connecting: false,
            live_error: None,
            range_loading: false,
            range_error: None,
            detail_loading: false,
            detail_error: None,
            model_dirty: true,
            values_dirty: false,
            last_rebuild_minute: i64::MIN,
            scroll_dirty: false,
            styles_dirty: true,
            toolbar_dirty: false,
            inspector_dirty: true,
            status_dirty: true,
            last_hover_pos: None,
            last_1hz_sec: now_ms.as_i64().div_euclid(1_000),
            last_visible: ctx.is_visible(),
            wake_schedule_dirty: true,
        };

        widget.engine.sync_pin_cache(&widget.config);
        widget.start_for_current_account(ctx);
        widget.flush_ui(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let next_account = ctx.host.account.current();
            if next_account != self.account_id {
                self.account_id = next_account;
                self.clear_data_for_account_switch(ctx);
                self.start_for_current_account(ctx);
            }
        }

        if self.data_source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_account(ctx);
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        let current_scheme = ctx.ui.theme.config.market_scheme;

        if current_lang != self.last_language || current_scheme != self.last_market_scheme {
            self.last_language = current_lang;
            self.last_market_scheme = current_scheme;
            self.view.apply_theme_and_locale(
                &mut ctx.ui,
                &ctx.host.language,
                &self.config,
                self.custom_range,
            );
            if let Some(modal) = self.modal_inspector.as_mut() {
                let theme = ctx.ui.theme.clone();
                modal
                    .body
                    .apply_theme_and_locale(ctx.ui.window, &theme, &ctx.host.language);
            }
            self.styles_dirty = true;
            self.toolbar_dirty = true;
            self.inspector_dirty = true;
            self.status_dirty = true;
            self.model_dirty = true;
        }

        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            self.engine.regroup_timezone(current_tz);
            if self.custom_range.is_none() {
                let now_ms = self.clock.now_ms();
                let today = local_today(now_ms, current_tz);
                let (from, to) = resolve_preset_range(self.config.date_preset, today);
                self.active_from = from;
                self.active_to = to;
                self.activate_current_range(now_ms, false);
            }
            self.styles_dirty = true;
            self.toolbar_dirty = true;
            self.inspector_dirty = true;
            self.model_dirty = true;
            self.view.invalidate_row_hover_cache();
        }

        self.view.sync_popup_dismissed(ctx.ui.window);
        self.drain_service_events(ctx);
        self.apply_actions(ctx);
        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.start_for_current_account(ctx);
        self.flush_ui(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        if current_tz != self.last_time_zone {
            self.last_time_zone = current_tz;
            self.engine.regroup_timezone(current_tz);
            if self.custom_range.is_none() {
                let today = local_today(self.clock.now_ms(), current_tz);
                let (from, to) = resolve_preset_range(self.config.date_preset, today);
                self.active_from = from;
                self.active_to = to;
            }
        }
        self.last_language = ctx.host.language.current();
        self.last_market_scheme = ctx.ui.theme.config.market_scheme;

        self.view.apply_theme_and_locale(
            &mut ctx.ui,
            &ctx.host.language,
            &self.config,
            self.custom_range,
        );
        if let Some(modal) = self.modal_inspector.as_mut() {
            let theme = ctx.ui.theme.clone();
            modal
                .body
                .apply_theme_and_locale(ctx.ui.window, &theme, &ctx.host.language);
        }
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.styles_dirty = true;
        self.toolbar_dirty = true;
        self.inspector_dirty = true;
        self.status_dirty = true;
        self.model_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        Some(CalendarWarm {
            account_id,
            search_query: self.search_query.clone(),
            custom_range: self.custom_range,
            selected_event_id: self.selected_event_id.clone(),
            scroll_y: self.scroll_y,
            inspector_period: self.inspector_period,
            splitter_ratio: self.splitter_ratio,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        if let Some(mut modal) = self.modal_inspector.take() {
            modal.unmount(ctx.ui.window);
        }
        self.modal_event_id = None;
        self.view.unmount(ctx.ui.window);
        ctx.ui.clear_children(self.body_slot);
    }
}
