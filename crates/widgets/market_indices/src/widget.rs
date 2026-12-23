use std::{cell::Cell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use i18n::{locale::Locale, t};
use kytrix_model::{
    calendar::{CompiledMarketCalendar, MarketCalendarState},
    domains::MarketIndexIntradaySeries,
    ports::{KytrixDataSource, MarketCalendarSource},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::feedback::{ToastItem, ToastTone},
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::icon::IconName,
    math::LogicalSize,
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    status::WidgetStatusState,
};

use crate::{
    clock::{MarketIndicesClock, SystemIndicesClock},
    config::{
        MAX_COMPARE_SERIES, MarketIndicesConfig, MarketIndicesSort, MarketIndicesView,
        SortDirection,
    },
    engine::{MarketIndicesEngine, MarketIndicesFilter},
    flash::IndexFlashTracker,
    format::format_clipboard_summary,
    model::{
        ACTION_ADD_FEATURED, ACTION_OPEN_SELECTOR, MAX_SELECTED_INDICES, MarketIndexQuote,
        MarketIndexTopic, MarketIndicesCatalog, MarketIndicesError, MarketIndicesWarm,
        empty_selection_notice, logged_out_notice, reconcile_selection,
    },
    scene::SceneScratch,
    service::{CatalogStreamEvent, MarketIndicesService, QuoteStreamEvent},
    view::{
        common::{MarketIndicesRenderCounters, ViewAction, render_counters, reset_render_counters},
        shell::MarketIndicesViewDom,
    },
};

pub struct MarketIndicesWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    view: MarketIndicesViewDom,
    actions_scratch: Vec<ViewAction>,
    config: MarketIndicesConfig,
    filter: MarketIndicesFilter,
    engine: MarketIndicesEngine,
    flash: IndexFlashTracker,
    scratch: SceneScratch,
    clock: Arc<dyn MarketIndicesClock>,
    data_source: Option<Arc<dyn KytrixDataSource>>,
    calendar_source: Option<Arc<dyn MarketCalendarSource>>,
    service: Option<MarketIndicesService>,
    catalog: Option<MarketIndicesCatalog>,
    catalog_loading: bool,
    catalog_error: Option<MarketIndicesError>,
    quotes_loading: bool,
    quotes_error: Option<MarketIndicesError>,
    session_limit: Option<u32>,
    calendar_state: Option<Arc<MarketCalendarState>>,
    compiled_calendar: Option<Arc<CompiledMarketCalendar>>,
    selected_topic: Option<MarketIndexTopic>,
    inspector_open_flag: Rc<Cell<bool>>,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_market_scheme: MarketColorScheme,
    last_viewport: LogicalSize,
    last_body_size: LogicalSize,
    last_1hz_sec: i64,
    view_dirty: bool,
    selector_dirty: bool,
    styles_dirty: bool,
    countdown_dirty: bool,
    status_dirty: bool,
}

impl MarketIndicesWidget {
    pub fn engine(&self) -> &MarketIndicesEngine {
        &self.engine
    }

    pub fn config_ref(&self) -> &MarketIndicesConfig {
        &self.config
    }

    pub fn filter_ref(&self) -> &MarketIndicesFilter {
        &self.filter
    }

    pub fn view(&self) -> &MarketIndicesViewDom {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut MarketIndicesViewDom {
        &mut self.view
    }

    pub fn catalog_ref(&self) -> Option<&MarketIndicesCatalog> {
        self.catalog.as_ref()
    }

    pub fn selected_topic(&self) -> Option<&MarketIndexTopic> {
        self.selected_topic.as_ref()
    }

    pub fn session_limit(&self) -> Option<u32> {
        self.session_limit
    }

    pub fn compiled_calendar(&self) -> Option<&CompiledMarketCalendar> {
        self.compiled_calendar.as_deref()
    }

    pub fn is_countdown_wake_active(&mut self) -> bool {
        self.service
            .as_mut()
            .is_some_and(MarketIndicesService::is_countdown_wake_active)
    }

    pub fn has_active_flash(&self, now_s: f64, reduce_motion: bool) -> bool {
        self.flash.has_active(now_s, reduce_motion)
    }

    pub fn render_counters() -> MarketIndicesRenderCounters {
        render_counters()
    }

    pub fn reset_render_counters() {
        reset_render_counters();
    }

    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.data_source.is_none() {
            self.data_source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.calendar_source.is_none() {
            self.calendar_source = ctx.host.service::<dyn MarketCalendarSource>();
        }
        if self.service.is_none()
            && let Some(ref ds) = self.data_source
        {
            self.service = Some(MarketIndicesService::new(
                Arc::clone(ds),
                self.calendar_source.clone(),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.account_id.is_none() {
            self.status_dirty = true;
            self.view_dirty = true;
            return;
        }
        if !self.ensure_service(ctx) {
            self.status_dirty = true;
            self.view_dirty = true;
            return;
        }
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        if self.session_limit.is_none() {
            self.session_limit = svc.current_session_limit();
        }
        if self.compiled_calendar.is_none()
            && let Some(cal_state) = svc.current_calendar()
        {
            let compiled = Arc::clone(&cal_state.calendar);
            self.calendar_state = Some(cal_state);
            self.compiled_calendar = Some(compiled);
        }
        svc.start_session_watch();
        svc.start_calendar_watch();
        if self.catalog.is_none() {
            self.catalog_loading = true;
            self.catalog_error = None;
            svc.start_catalog();
        }
        let now_ms = self.clock.now_ms();
        self.engine.sync_universe(
            &self.config,
            self.catalog.as_ref(),
            self.session_limit,
            self.compiled_calendar.as_deref(),
            now_ms,
            None,
            None,
        );
        self.restart_quotes_if_needed();
        self.view_dirty = true;
        self.status_dirty = true;
    }

    fn clear_data_for_account_switch(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(svc) = self.service.as_mut() {
            svc.stop_all();
        }
        self.catalog = None;
        self.catalog_loading = false;
        self.catalog_error = None;
        self.quotes_loading = false;
        self.quotes_error = None;
        self.session_limit = None;
        self.selected_topic = None;
        self.flash.clear();
        let now_ms = self.clock.now_ms();
        self.engine.sync_universe(
            &self.config,
            None,
            None,
            self.compiled_calendar.as_deref(),
            now_ms,
            None,
            None,
        );
        self.view.close_selector(ctx.ui.window);
        self.view.close_context_menu(ctx.ui.window);
        self.view_dirty = true;
        self.status_dirty = true;
    }

    fn restart_quotes_if_needed(&mut self) {
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        let active = self.engine.active_topics().clone();
        if active.is_empty() {
            svc.stop_quotes();
            self.quotes_loading = false;
            self.quotes_error = None;
        } else {
            self.quotes_loading = true;
            self.quotes_error = None;
            svc.start_quotes(active);
        }
    }

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(svc) = self.service.as_mut() else {
            return;
        };
        let limits = svc.drain_session_limits();
        let calendars = svc.drain_calendar_updates();
        let catalog_evs = svc.drain_catalog_events();
        let quote_evs = svc.drain_quote_events();
        let latest_quotes = svc.take_latest_quotes();
        let intraday_batch = svc.drain_intraday_series();
        let countdown_ticks = svc.drain_countdown_ticks();

        let now_ms = self.clock.now_ms();
        let mut universe_changed = false;
        let mut catalog_arrived = false;

        if let Some(last_limit) = limits.into_iter().last()
            && last_limit != self.session_limit
        {
            self.session_limit = last_limit;
            self.engine.recompute_quota_partition(self.session_limit);
            universe_changed = true;
            self.view_dirty = true;
            self.selector_dirty = true;
            self.status_dirty = true;
        }

        if let Some(last_cal) = calendars.into_iter().last() {
            let changed = self.calendar_state.as_ref().is_none_or(|prev| {
                prev.generation != last_cal.generation
                    || !Arc::ptr_eq(&prev.calendar, &last_cal.calendar)
            });
            if changed {
                let compiled = Arc::clone(&last_cal.calendar);
                self.calendar_state = Some(last_cal);
                self.compiled_calendar = Some(compiled);
                let _ = self
                    .engine
                    .refresh_sessions(self.compiled_calendar.as_deref(), now_ms);
                self.view_dirty = true;
            }
        }

        for ev in catalog_evs {
            match ev {
                CatalogStreamEvent::Connecting => {
                    self.catalog_loading = true;
                    self.selector_dirty = true;
                    self.status_dirty = true;
                }
                CatalogStreamEvent::Active => {
                    self.catalog_loading = false;
                    self.selector_dirty = true;
                    self.status_dirty = true;
                }
                CatalogStreamEvent::Catalog { catalog, limit } => {
                    self.catalog_loading = false;
                    self.catalog_error = None;
                    if limit.is_some() {
                        self.session_limit = limit;
                    }
                    let (reconciled, sel_changed) =
                        reconcile_selection(self.config.selection(), &catalog);
                    if sel_changed {
                        self.config.set_selection(reconciled);
                        ctx.mark_config_dirty();
                        universe_changed = true;
                    }
                    self.catalog = Some(catalog);
                    catalog_arrived = true;
                    self.view_dirty = true;
                    self.selector_dirty = true;
                    self.status_dirty = true;
                }
                CatalogStreamEvent::Failed(err) => {
                    self.catalog_loading = false;
                    self.catalog_error = Some(err);
                    self.selector_dirty = true;
                    self.status_dirty = true;
                    self.view_dirty = true;
                }
            }
        }

        if catalog_arrived || universe_changed {
            self.engine.sync_universe(
                &self.config,
                self.catalog.as_ref(),
                self.session_limit,
                self.compiled_calendar.as_deref(),
                now_ms,
                None,
                None,
            );
            self.restart_quotes_if_needed();
        }

        for ev in quote_evs {
            match ev {
                QuoteStreamEvent::Connecting => {
                    self.quotes_loading = true;
                    self.status_dirty = true;
                }
                QuoteStreamEvent::Active => {
                    self.quotes_loading = false;
                    self.quotes_error = None;
                    self.status_dirty = true;
                }
                QuoteStreamEvent::Failed(err) => {
                    self.quotes_loading = false;
                    self.quotes_error = Some(err);
                    self.status_dirty = true;
                }
            }
        }

        if !intraday_batch.is_empty() {
            let applied = self.engine.ingest_intraday_batch(&intraday_batch);
            if applied > 0 {
                self.view_dirty = true;
            }
        }

        if !latest_quotes.is_empty() {
            let res = self.engine.ingest_quotes(
                &latest_quotes,
                self.compiled_calendar.as_deref(),
                now_ms,
            );
            if res.updated_count > 0 {
                let now_s = ctx.ui.window.clock_s();
                let reduce_motion =
                    ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
                for (topic, dir) in &res.flashes {
                    self.flash.trigger(topic, *dir, now_s, reduce_motion);
                }
                self.quotes_loading = false;
                self.quotes_error = None;
                self.view_dirty = true;
                self.status_dirty = true;
            }
        }

        if countdown_ticks > 0 {
            let sec = now_ms.as_i64().div_euclid(1_000);
            if sec != self.last_1hz_sec {
                self.last_1hz_sec = sec;
                let outcome = self
                    .engine
                    .refresh_sessions(self.compiled_calendar.as_deref(), now_ms);
                if outcome.status_changed {
                    self.view_dirty = true;
                } else if outcome.countdown_changed {
                    self.countdown_dirty = true;
                }
            }
        }

        if self.engine.is_sort_pending_throttle() {
            let proj_changed = self.engine.project_if_needed(
                &self.config,
                &self.filter,
                self.last_language,
                now_ms,
                false,
            );
            if proj_changed {
                self.view_dirty = true;
            }
        }
    }

    fn apply_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        self.actions_scratch.clear();
        self.view.drain_actions(&mut self.actions_scratch);
        if self.actions_scratch.is_empty() {
            return;
        }
        let mut drained = std::mem::take(&mut self.actions_scratch);
        let now_ms = self.clock.now_ms();
        let mut sync_universe_needed = false;
        let mut restart_quotes_needed = false;
        let mut project_force_sort = false;

        for action in drained.drain(..) {
            match action {
                ViewAction::SwitchView(v) => {
                    if self.config.view != v {
                        self.config.view = v;
                        ctx.mark_config_dirty();
                        self.view_dirty = true;
                    }
                }
                ViewAction::OpenSelector => {
                    let theme = ctx.ui.theme.clone();
                    let tr = ctx.host.language.translate();
                    self.view.open_selector(
                        ctx.ui.window,
                        &theme,
                        tr,
                        &self.config,
                        self.catalog.as_ref(),
                        self.session_limit,
                    );
                    self.selector_dirty = true;
                }
                ViewAction::AddFeatured => {
                    if let Some(ref cat) = self.catalog {
                        let limit = self.session_limit.map_or(MAX_SELECTED_INDICES, |l| {
                            (l as usize).min(MAX_SELECTED_INDICES)
                        });
                        let featured = cat.featured_indices(limit);
                        self.config.set_selection(featured);
                        ctx.mark_config_dirty();
                        sync_universe_needed = true;
                        restart_quotes_needed = true;
                        self.view_dirty = true;
                        self.status_dirty = true;
                    }
                }
                ViewAction::TrimToQuota => {
                    if let Some(limit) = self.session_limit {
                        let trimmed = self
                            .engine
                            .trim_selection_to_quota(self.config.selection(), limit);
                        self.config.set_selection(trimmed);
                        ctx.mark_config_dirty();
                        sync_universe_needed = true;
                        restart_quotes_needed = true;
                        self.view_dirty = true;
                        self.status_dirty = true;
                    }
                }
                ViewAction::InspectTopic(topic) => {
                    let theme = ctx.ui.theme.clone();
                    self.view
                        .update_hover_target(ctx.ui.window, &theme, None, Default::default());
                    self.selected_topic = Some(topic);
                    self.view_dirty = true;
                }
                ViewAction::ToggleInspectorPane => {
                    if self.selected_topic.is_some() {
                        self.selected_topic = None;
                    } else {
                        self.selected_topic = self
                            .engine
                            .ordered_item_ids()
                            .first()
                            .map(|&id| self.engine.topic(id).clone());
                    }
                    self.view_dirty = true;
                }
                ViewAction::CloseInspector => {
                    self.selected_topic = None;
                    self.view_dirty = true;
                }
                ViewAction::StepInspector(delta) => {
                    if self.selected_topic.is_none() {
                        continue;
                    }
                    let ordered = self.engine.ordered_item_ids();
                    if !ordered.is_empty() {
                        let cur_pos = self
                            .selected_topic
                            .as_ref()
                            .and_then(|t| self.engine.id_of(t))
                            .and_then(|id| ordered.iter().position(|&x| x == id))
                            .unwrap_or(0);
                        let len = ordered.len() as isize;
                        let next_pos = (cur_pos as isize + delta as isize).rem_euclid(len) as usize;
                        self.selected_topic = Some(self.engine.topic(ordered[next_pos]).clone());
                        self.view_dirty = true;
                    }
                }
                ViewAction::TogglePin(topic) => {
                    self.config.toggle_pinned(&topic);
                    ctx.mark_config_dirty();
                    sync_universe_needed = true;
                    restart_quotes_needed = true;
                    project_force_sort = true;
                    self.view_dirty = true;
                }
                ViewAction::ToggleCompare(topic) => {
                    let was_present = self.config.compare_topics.contains(&topic);
                    if !was_present && self.config.compare_topics.len() >= MAX_COMPARE_SERIES {
                        let tr = ctx.host.language.translate();
                        let msg = t!(
                            tr,
                            "widget.market_indices.compare_limit_reached",
                            max = MAX_COMPARE_SERIES
                        );
                        ctx.push_toast(ToastItem::new(ToastTone::Warning, msg));
                    } else {
                        let _ = self.config.toggle_compare(&topic);
                        ctx.mark_config_dirty();
                        self.view_dirty = true;
                    }
                }
                ViewAction::RemoveTopic(topic) => {
                    let mut next = self.config.selection().to_vec();
                    next.retain(|i| i.topic != topic);
                    self.config.set_selection(next);
                    if self.selected_topic.as_ref() == Some(&topic) {
                        self.selected_topic = None;
                    }
                    ctx.mark_config_dirty();
                    sync_universe_needed = true;
                    restart_quotes_needed = true;
                    self.view_dirty = true;
                    self.status_dirty = true;
                }
                ViewAction::CopyCode(topic) => {
                    ctx.host.set_clipboard(topic.code());
                    let tr = ctx.host.language.translate();
                    let msg = t!(
                        tr,
                        "widget.market_indices.inspector.copied_toast",
                        code = topic.code()
                    );
                    ctx.push_toast(ToastItem::new(ToastTone::Success, msg));
                }
                ViewAction::CopySummary(topic) => {
                    if let Some(id) = self.engine.id_of(&topic) {
                        let tr = ctx.host.language.translate();
                        let text = format_clipboard_summary(
                            self.engine.name(id).get(self.last_language),
                            topic.code(),
                            self.engine.asset_class(id),
                            self.engine.price_decimals(id),
                            self.engine.currency(id),
                            self.engine.quote(id),
                            self.engine.session(id),
                            self.last_time_zone,
                            tr,
                        );
                        ctx.host.set_clipboard(text.as_str());
                        let msg = t!(
                            tr,
                            "widget.market_indices.inspector.copied_toast",
                            code = topic.code()
                        );
                        ctx.push_toast(ToastItem::new(ToastTone::Success, msg));
                    }
                }
                ViewAction::ToggleGroupByCategory => {
                    self.config.group_by_category = !self.config.group_by_category;
                    ctx.mark_config_dirty();
                    project_force_sort = true;
                    self.view_dirty = true;
                }
                ViewAction::ToggleCategoryCollapse(code) => {
                    self.config.toggle_category_collapsed(&code);
                    ctx.mark_config_dirty();
                    project_force_sort = true;
                    self.view_dirty = true;
                }
                ViewAction::SetAllCollapsed(collapse) => {
                    if collapse && self.config.collapsed_categories.is_empty() {
                        if let Some(ref cat) = self.catalog {
                            let codes: Vec<SmolStr> =
                                cat.categories.iter().map(|c| c.code.clone()).collect();
                            self.config.collapse_all(&codes);
                        }
                    } else {
                        self.config.expand_all();
                    }
                    ctx.mark_config_dirty();
                    project_force_sort = true;
                    self.view_dirty = true;
                }
                ViewAction::SetSearch(q) => {
                    if self.filter.search != q {
                        self.filter.search = q;
                        project_force_sort = true;
                        self.view_dirty = true;
                    }
                }
                ViewAction::SetCategoryFilter(code_opt) => {
                    let resolved = match code_opt {
                        Some(ref tag) if tag.starts_with("__idx_") => {
                            MarketIndicesViewDom::category_code_at_select_index(
                                self.catalog.as_ref(),
                                tag.as_str(),
                            )
                        }
                        other => other,
                    };
                    if self.filter.category != resolved {
                        self.filter.category = resolved;
                        project_force_sort = true;
                        self.view_dirty = true;
                    }
                }
                ViewAction::SetStatusFilter(st) => {
                    if self.filter.status != st {
                        self.filter.status = st;
                        project_force_sort = true;
                        self.view_dirty = true;
                    }
                }
                ViewAction::SetDirectionFilter(df) => {
                    if self.filter.direction != df {
                        self.filter.direction = df;
                        project_force_sort = true;
                        self.view_dirty = true;
                    }
                }
                ViewAction::ResetFilters => {
                    self.filter.reset();
                    project_force_sort = true;
                    self.view_dirty = true;
                }
                ViewAction::CycleSortColumn(col) => {
                    let next = match self.config.sort {
                        Some(s) if s.column == col && s.direction == SortDirection::Desc => {
                            Some(MarketIndicesSort {
                                column: col,
                                direction: SortDirection::Asc,
                            })
                        }
                        Some(s) if s.column == col && s.direction == SortDirection::Asc => None,
                        _ => Some(MarketIndicesSort {
                            column: col,
                            direction: SortDirection::Desc,
                        }),
                    };
                    self.config.sort = next;
                    ctx.mark_config_dirty();
                    project_force_sort = true;
                    self.view_dirty = true;
                }
                ViewAction::ResetManualSort => {
                    if self.config.sort.is_some() {
                        self.config.sort = None;
                        ctx.mark_config_dirty();
                        project_force_sort = true;
                        self.view_dirty = true;
                    }
                }
                ViewAction::SetHeatmapSizing(sz) => {
                    if self.config.heatmap_sizing != sz {
                        self.config.heatmap_sizing = sz;
                        ctx.mark_config_dirty();
                        self.view_dirty = true;
                    }
                }
                ViewAction::SetCompareAxis(ax) => {
                    if self.config.compare_axis != ax {
                        self.config.compare_axis = ax;
                        ctx.mark_config_dirty();
                        self.view_dirty = true;
                    }
                }
                ViewAction::ReorderSelection {
                    from_topic,
                    to_topic,
                } => {
                    if self.config.reorder_selection(&from_topic, &to_topic) {
                        self.config.sort = None;
                        ctx.mark_config_dirty();
                        sync_universe_needed = true;
                        project_force_sort = true;
                        self.view_dirty = true;
                    }
                }
                ViewAction::ApplySelectorConfirm {
                    selection,
                    compare_topics,
                    pinned,
                } => {
                    self.config.set_selection(selection);
                    self.config.pinned = pinned;
                    self.config.compare_topics = compare_topics;
                    self.config.reconcile_auxiliary_lists();
                    ctx.mark_config_dirty();
                    sync_universe_needed = true;
                    restart_quotes_needed = true;
                    self.view.close_selector(ctx.ui.window);
                    self.view_dirty = true;
                    self.status_dirty = true;
                }
                ViewAction::SelectorQuotaReached => {
                    let tr = ctx.host.language.translate();
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Warning,
                        tr.text("widget.market_indices.selector.quota_full"),
                    ));
                }
                ViewAction::CloseSelector => {
                    self.view.close_selector(ctx.ui.window);
                    self.view_dirty = true;
                }
                ViewAction::HoverTargetChanged { topic, pos } => {
                    let theme = ctx.ui.theme.clone();
                    self.view
                        .update_hover_target(ctx.ui.window, &theme, topic, pos);
                }
                ViewAction::OpenContextMenu { topic, pos } => {
                    let theme = ctx.ui.theme.clone();
                    let tr = ctx.host.language.translate();
                    self.view.open_context_menu(
                        ctx.ui.window,
                        &theme,
                        tr,
                        &self.engine,
                        &self.config,
                        &topic,
                        pos,
                    );
                }
                ViewAction::PopupDismissed(pid) => {
                    if self.view.inspector().modal_id() == Some(pid) {
                        self.selected_topic = None;
                    }
                    if self.view.handle_popup_dismissed(pid, ctx.ui.window) {
                        self.view_dirty = true;
                    }
                }
            }
        }

        if sync_universe_needed {
            self.engine.sync_universe(
                &self.config,
                self.catalog.as_ref(),
                self.session_limit,
                self.compiled_calendar.as_deref(),
                now_ms,
                None,
                None,
            );
        }
        if project_force_sort {
            self.engine.mark_projection_dirty(true);
            self.engine.project_if_needed(
                &self.config,
                &self.filter,
                self.last_language,
                now_ms,
                true,
            );
        }
        if restart_quotes_needed {
            self.restart_quotes_if_needed();
        }
        self.inspector_open_flag.set(self.selected_topic.is_some());
    }

    fn flush_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        let now_ms = self.clock.now_ms();
        let now_s = ctx.ui.window.clock_s();

        if self.status_dirty {
            self.status_dirty = false;
            self.sync_surface_status(ctx);
        }

        let styles_dirty = self.styles_dirty;
        if self.view_dirty || styles_dirty {
            self.engine.project_if_needed(
                &self.config,
                &self.filter,
                self.last_language,
                now_ms,
                false,
            );
            if self.config.view == MarketIndicesView::Compare {
                self.engine.ensure_movers_sorted();
                self.engine.resolve_compare_if_needed(&self.config);
            }

            let theme = ctx.ui.theme.clone();
            let logged_out = self.account_id.is_none();
            self.view.sync(
                ctx.ui.window,
                &theme,
                &ctx.host.language,
                &self.engine,
                &self.config,
                &self.filter,
                self.catalog.as_ref(),
                &mut self.flash,
                &mut self.scratch,
                self.selected_topic.as_ref(),
                self.session_limit,
                logged_out,
                self.last_time_zone,
                styles_dirty,
            );
            self.engine.clear_dirty_bits();
            self.view_dirty = false;
            self.styles_dirty = false;
            self.countdown_dirty = false;
        } else if self.countdown_dirty {
            self.countdown_dirty = false;
            let tr = ctx.host.language.translate();
            self.view
                .sync_countdowns_paint_only(ctx.ui.window, tr, &self.engine, self.config.view);
        }

        if self.view.selector().is_open() && (self.selector_dirty || styles_dirty) {
            let theme = ctx.ui.theme.clone();
            self.view.sync_selector(
                ctx.ui.window,
                &theme,
                &ctx.host.language,
                self.catalog.as_ref(),
                (
                    self.catalog_loading,
                    self.catalog_error.is_some(),
                    self.session_limit,
                ),
                styles_dirty,
            );
            self.selector_dirty = false;
        } else if !self.view.selector().is_open() {
            self.selector_dirty = false;
        }

        if self.view.needs_hover_card_flush(now_s, &self.engine) {
            let theme = ctx.ui.theme.clone();
            self.view.flush_hover_card(
                ctx.ui.window,
                &theme,
                &ctx.host.language,
                &self.engine,
                self.last_time_zone,
            );
        }

        let need_countdown_wake = self.should_countdown_wake_run();
        if let Some(svc) = self.service.as_mut() {
            svc.set_countdown_wake_active(need_countdown_wake);
        }
    }

    fn should_countdown_wake_run(&self) -> bool {
        if self.account_id.is_none() || self.engine.is_empty() {
            return false;
        }
        let countdown_surface_visible =
            self.config.view == MarketIndicesView::Grid || self.selected_topic.is_some();
        if !countdown_surface_visible {
            return false;
        }
        if let Some(ref topic) = self.selected_topic
            && let Some(id) = self.engine.id_of(topic)
            && self.engine.session(id).seconds_until_next.is_some()
        {
            return true;
        }
        self.engine.projected().iter().any(|row| {
            matches!(
                row,
                crate::engine::ProjectedRow::Item(id)
                    if self.engine.session(*id).seconds_until_next.is_some()
            )
        })
    }

    fn sync_surface_status(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.account_id.is_none() {
            let notice = logged_out_notice(&ctx.host.language);
            ctx.set_status(WidgetStatusState::Waiting(notice), false);
            return;
        }
        if self.config.selection().is_empty() {
            let has_cat = self.catalog.as_ref().is_some_and(|c| !c.indices.is_empty());
            let notice = empty_selection_notice(&ctx.host.language, has_cat);
            ctx.set_status(WidgetStatusState::Waiting(notice), false);
            return;
        }
        let has_any_quote = (0..self.engine.len()).any(|i| {
            self.engine
                .quote(crate::engine::UniverseId(i as u16))
                .is_some()
        });
        if !has_any_quote {
            if let Some(ref err) = self.quotes_error {
                ctx.set_status(
                    WidgetStatusState::Failed(err.to_failure_spec(&ctx.host.language)),
                    false,
                );
                return;
            }
            if let Some(ref err) = self.catalog_error {
                ctx.set_status(
                    WidgetStatusState::Failed(err.to_failure_spec(&ctx.host.language)),
                    false,
                );
                return;
            }
            if self.quotes_loading || self.catalog_loading {
                ctx.set_status(WidgetStatusState::Connecting, false);
                return;
            }
        }
        ctx.set_status(WidgetStatusState::Ready, true);
    }
}

impl Widget for MarketIndicesWidget {
    type Config = MarketIndicesConfig;
    type Warm = MarketIndicesWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.market_indices"),
        "widget.names.market_indices",
        WidgetCategory::Macro,
        IconName::Globe,
        MarketIndicesConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.market_indices")
    .with_min_size(320.0, 200.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let clock: Arc<dyn MarketIndicesClock> = ctx
            .host
            .service::<dyn MarketIndicesClock>()
            .unwrap_or_else(|| Arc::new(SystemIndicesClock));
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let last_market_scheme = ctx.ui.theme.config.market_scheme;
        let last_viewport = ctx.ui.window.viewport();
        let last_body_size = ctx
            .ui
            .window
            .node_geometry(init.body_slot)
            .map_or(LogicalSize::ZERO, |g| g.world_rect.size);

        let mut config = init.config;
        config.reconcile_auxiliary_lists();

        let view = MarketIndicesViewDom::mount(
            &mut ctx.ui,
            init.header_slot,
            init.body_slot,
            &config,
            &ctx.host.language,
        );

        let inspector_open_flag = Rc::new(Cell::new(false));
        for slot_node in [init.body_slot, init.header_slot] {
            let q_kbd = view.actions_queue();
            let kbd_open = Rc::clone(&inspector_open_flag);
            ctx.ui
                .window
                .on_event(slot_node, EventPhase::Bubble, move |ev, _| {
                    if !kbd_open.get() {
                        return Propagation::Continue;
                    }
                    if let RoutedEvent::KeyDown {
                        key, repeat: false, ..
                    } = ev.event
                    {
                        match key {
                            KeyCode::ArrowUp => {
                                q_kbd.borrow_mut().push(ViewAction::StepInspector(-1));
                                return Propagation::Stop;
                            }
                            KeyCode::ArrowDown => {
                                q_kbd.borrow_mut().push(ViewAction::StepInspector(1));
                                return Propagation::Stop;
                            }
                            KeyCode::Escape => {
                                q_kbd.borrow_mut().push(ViewAction::CloseInspector);
                                return Propagation::Stop;
                            }
                            _ => {}
                        }
                    }
                    Propagation::Continue
                });
        }

        let matching_warm = init
            .warm
            .filter(|w| account_id.as_ref() == Some(&w.account_id));
        let (catalog, session_limit, seed_quotes, seed_intraday) = if let Some(w) = matching_warm {
            (w.catalog, w.limit, Some(w.quotes), Some(w.intraday))
        } else {
            (None, None, None, None)
        };

        let mut engine = MarketIndicesEngine::new();
        let now_ms = clock.now_ms();
        engine.sync_universe(
            &config,
            catalog.as_ref(),
            session_limit,
            None,
            now_ms,
            seed_quotes.as_ref(),
            seed_intraday.as_ref(),
        );
        let filter = MarketIndicesFilter::default();
        engine.project_if_needed(&config, &filter, last_language, now_ms, true);
        if config.view == MarketIndicesView::Compare {
            engine.ensure_movers_sorted();
            engine.resolve_compare_if_needed(&config);
        }

        let mut widget = Self {
            header_slot: init.header_slot,
            body_slot: init.body_slot,
            view,
            actions_scratch: Vec::with_capacity(8),
            config,
            filter,
            engine,
            flash: IndexFlashTracker::new(),
            scratch: SceneScratch::new(),
            clock,
            data_source: None,
            calendar_source: None,
            service: None,
            catalog,
            catalog_loading: false,
            catalog_error: None,
            quotes_loading: false,
            quotes_error: None,
            session_limit,
            calendar_state: None,
            compiled_calendar: None,
            selected_topic: None,
            inspector_open_flag,
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_market_scheme,
            last_viewport,
            last_body_size,
            last_1hz_sec: now_ms.as_i64().div_euclid(1_000),
            view_dirty: true,
            selector_dirty: false,
            styles_dirty: true,
            countdown_dirty: false,
            status_dirty: true,
        };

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

        if current_lang != self.last_language
            || current_tz != self.last_time_zone
            || current_scheme != self.last_market_scheme
        {
            self.last_language = current_lang;
            self.last_time_zone = current_tz;
            self.last_market_scheme = current_scheme;
            self.styles_dirty = true;
            self.view_dirty = true;
            self.status_dirty = true;
        }

        let vp = ctx.ui.window.viewport();
        let body_sz = ctx
            .ui
            .window
            .node_geometry(self.body_slot)
            .map_or(LogicalSize::ZERO, |g| g.world_rect.size);
        if vp != self.last_viewport || body_sz != self.last_body_size {
            self.last_viewport = vp;
            self.last_body_size = body_sz;
            self.view_dirty = true;
            if self.view.selector().is_open() {
                self.selector_dirty = true;
            }
        }

        self.drain_service_events(ctx);
        self.apply_actions(ctx);
        self.inspector_open_flag.set(self.selected_topic.is_some());
        if self.view.has_pending_dirty(ctx.ui.window) {
            self.view_dirty = true;
        }
        if self.view.has_selector_dirty() {
            self.selector_dirty = true;
        }
        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.catalog_error = None;
        self.quotes_error = None;
        self.start_for_current_account(ctx);
        self.flush_ui(ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        match action_id {
            ACTION_ADD_FEATURED => {
                self.view
                    .actions_queue()
                    .borrow_mut()
                    .push(ViewAction::AddFeatured);
                self.apply_actions(ctx);
                self.flush_ui(ctx);
            }
            ACTION_OPEN_SELECTOR => {
                self.view
                    .actions_queue()
                    .borrow_mut()
                    .push(ViewAction::OpenSelector);
                self.apply_actions(ctx);
                self.flush_ui(ctx);
            }
            _ => {}
        }
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        self.last_market_scheme = ctx.ui.theme.config.market_scheme;
        self.styles_dirty = true;
        self.view_dirty = true;
        self.status_dirty = true;
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        let mut quotes: AHashMap<MarketIndexTopic, MarketIndexQuote> =
            AHashMap::with_capacity(self.engine.len());
        let mut intraday: AHashMap<MarketIndexTopic, MarketIndexIntradaySeries> =
            AHashMap::with_capacity(self.engine.len());
        for i in 0..self.engine.len() {
            let id = crate::engine::UniverseId(i as u16);
            let topic = self.engine.topic(id);
            if let Some(q) = self.engine.quote(id) {
                quotes.insert(topic.clone(), q);
            }
            let buf = self.engine.intraday(id);
            if !buf.is_empty() || buf.prev_close_price != 0.0 {
                intraday.insert(topic.clone(), buf.to_wire_series(topic.code()));
            }
        }
        let selection_topics = self
            .config
            .selection()
            .iter()
            .map(|s| s.topic.clone())
            .collect();
        Some(MarketIndicesWarm {
            account_id,
            catalog: self.catalog.clone(),
            limit: self.session_limit,
            quotes,
            intraday,
            selection_topics,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(svc) = self.service.as_mut() {
            svc.shutdown();
        }
        self.view.close_selector(ctx.ui.window);
        self.view.close_context_menu(ctx.ui.window);
        self.view.inspector_mut().close(ctx.ui.window);
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}
