use std::sync::Arc;

use i18n::locale::Locale;
use kytrix_model::{
    calendar::{DayOverrideKind, MarketCalendarState, MarketSessionKind},
    ports::{KytrixDataSource, MarketCalendarSource},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    controls::{
        feedback::{ToastItem, ToastTone},
        icon::IconName,
    },
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentRole, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::{LocalizedText, NoticeSpec, WidgetStatusState},
};

use crate::{
    clock::{MarketIndicesClock, SystemMarketIndicesClock, now_sec},
    config::{MAX_COMPARE_TOPICS, MarketIndicesConfig, MarketIndicesView},
    engine::{CompareToggleResult, MarketIndicesEngine, SelectorDraft},
    flash::TickFlashTracker,
    format::format_quote_summary,
    model::{MarketIndicesWarm, TopicIdx},
    service::{MarketIndicesService, ServiceError, ServiceEvent},
    view::{
        actions::{DragSurfaceKind, ViewAction},
        inspector::{DOCK_BREAKPOINT_PX, InspectorPresentation},
        root::{DragState, MarketIndicesRootView},
    },
};

pub const ACTION_ADD_FEATURED: u16 = 101;
pub const ACTION_OPEN_SELECTOR: u16 = 102;
const DEFAULT_SESSION_LIMIT: u32 = 8;
const MAX_DRAIN_EVENTS: usize = 128;

type SessionVisSig = (
    MarketSessionKind,
    Option<MarketSessionKind>,
    Option<i64>,
    Option<DayOverrideKind>,
    bool,
    bool,
);

pub struct MarketIndicesWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    clock: Arc<dyn MarketIndicesClock>,
    data_source: Option<Arc<dyn KytrixDataSource>>,
    calendar_source: Option<Arc<dyn MarketCalendarSource>>,
    service: MarketIndicesService,
    engine: MarketIndicesEngine,
    flash: TickFlashTracker,
    root: MarketIndicesRootView,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_time_zone: UtcOffset,
    last_market_scheme: ui::theme::MarketColorScheme,
    calendar_state: Option<Arc<MarketCalendarState>>,
    catalog_error: Option<ServiceError>,
    quotes_error: Option<ServiceError>,
    has_received_quote: bool,
    inspected_code: Option<SmolStr>,
    docked_inspector_open: bool,
    modal_inspector_open: bool,
    selector_draft: Option<SelectorDraft>,
    last_scale_dpr: f32,
    last_grid_vp_geom: (f32, f32, f32),
    last_table_slot_geom: (f32, f32, f32),
    last_heatmap_stage_geom: (f32, f32, f32),
    last_compare_vp_geom: (f32, f32, f32),
    service_events_scratch: Vec<ServiceEvent>,
    actions_scratch: Vec<ViewAction>,
    session_sigs_scratch: Vec<SessionVisSig>,
}

impl MarketIndicesWidget {
    pub const fn engine(&self) -> &MarketIndicesEngine {
        &self.engine
    }

    pub const fn root_view(&self) -> &MarketIndicesRootView {
        &self.root
    }

    pub const fn service(&self) -> &MarketIndicesService {
        &self.service
    }

    pub const fn flash(&self) -> &TickFlashTracker {
        &self.flash
    }

    pub fn inspected_topic(&self) -> Option<TopicIdx> {
        self.inspected_code
            .as_deref()
            .and_then(|c| self.engine.topic_idx_by_code(c))
    }

    pub fn is_inspector_open(&self) -> bool {
        self.inspected_topic().is_some()
            && (self.docked_inspector_open || self.modal_inspector_open)
    }

    pub const fn docked_inspector_open(&self) -> bool {
        self.docked_inspector_open
    }

    pub const fn is_modal_inspector_open(&self) -> bool {
        self.modal_inspector_open
    }

    fn inspector_presentation(&self) -> InspectorPresentation {
        if let Some(topic) = self.inspected_topic() {
            if self.docked_inspector_open {
                InspectorPresentation::Docked(topic)
            } else if self.modal_inspector_open {
                InspectorPresentation::Modal(topic)
            } else {
                InspectorPresentation::Closed
            }
        } else {
            InspectorPresentation::Closed
        }
    }

    fn reconcile_inspector_presentation(&mut self, body_w: f32) -> bool {
        if body_w.is_finite() && body_w > 1.0 && body_w < DOCK_BREAKPOINT_PX {
            if self.docked_inspector_open {
                self.docked_inspector_open = false;
                self.inspected_code = None;
                return true;
            }
        } else if body_w >= DOCK_BREAKPOINT_PX && self.modal_inspector_open {
            self.modal_inspector_open = false;
            self.docked_inspector_open = true;
            return true;
        }
        false
    }

    pub const fn is_selector_open(&self) -> bool {
        self.selector_draft.is_some()
    }

    pub const fn is_countdown_active(&self) -> bool {
        self.service.is_countdown_active()
    }

    fn ensure_sources(&mut self, ctx: &WidgetContext<'_>) -> bool {
        let mut newly_wired = false;
        if self.data_source.is_none()
            && let Some(ds) = ctx.host.service::<dyn KytrixDataSource>()
        {
            self.data_source = Some(ds);
            newly_wired = true;
        }
        if self.calendar_source.is_none()
            && let Some(cs) = ctx.host.service::<dyn MarketCalendarSource>()
        {
            self.calendar_state = Some(cs.current());
            self.calendar_source = Some(cs);
            newly_wired = true;
        }
        newly_wired
    }

    fn start_streams_for_account(&mut self, ctx: &WidgetContext<'_>) {
        if self.account_id.is_none() {
            return;
        }
        let _ = self.ensure_sources(ctx);
        if let Some(cs) = &self.calendar_source {
            let cur = cs.current();
            let now_s = now_sec(self.clock.as_ref());
            let _ = self.engine.refresh_sessions(&cur, now_s);
            self.calendar_state = Some(cur);
            if !self.service.is_calendar_running() {
                self.service.start_calendar(Arc::clone(cs));
            }
        }
        if let Some(ds) = &self.data_source {
            if !self.service.is_entitlements_running() {
                self.service.start_entitlements(Arc::clone(ds));
            }
            if !self.service.is_catalog_running() {
                self.service.start_catalog(Arc::clone(ds));
            }
            self.sync_quote_subscription(false);
        }
    }

    fn sync_quote_subscription(&mut self, force_restart: bool) {
        if self.account_id.is_none() {
            self.service.stop_quotes();
            return;
        }
        let Some(ds) = &self.data_source else {
            return;
        };
        let codes = self.engine.active_codes().to_vec();
        if codes.is_empty() {
            self.service.stop_quotes();
            self.has_received_quote = false;
            self.quotes_error = None;
        } else {
            self.service
                .start_quotes(Arc::clone(ds), codes, force_restart);
        }
    }

    fn clear_for_account_switch(&mut self, ctx: &mut WidgetContext<'_>) {
        self.service.stop_all();
        self.flash.clear();
        self.catalog_error = None;
        self.quotes_error = None;
        self.has_received_quote = false;
        self.inspected_code = None;
        self.docked_inspector_open = false;
        self.modal_inspector_open = false;
        self.selector_draft = None;
        self.root.close_selector(ctx.ui.window, false);
        self.root.inspector_mut().close(ctx.ui.window);
        self.root.close_context_menu(ctx.ui.window);
        self.root
            .preview_card_mut()
            .hide(ctx.ui.window, &ctx.ui.theme);
        self.root
            .chrome_mut()
            .dismiss_overflow_popover(ctx.ui.window, &ctx.ui.theme);
        self.root.set_drag_state(None);
        self.root.set_hovered_topic(None);
        let cfg = self.engine.config.clone();
        self.engine = MarketIndicesEngine::new(cfg, DEFAULT_SESSION_LIMIT);
        if let Some(cal) = &self.calendar_state {
            let now_s = now_sec(self.clock.as_ref());
            let _ = self.engine.refresh_sessions(cal, now_s);
        }
    }

    fn resolve_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (
                WidgetStatusState::Waiting(
                    NoticeSpec::new(LocalizedText::key("widget.market_indices.logged_out"))
                        .with_icon(Some(IconName::Globe)),
                ),
                false,
            );
        }
        if let Some(err) = &self.catalog_error
            && self.engine.catalog().is_none()
        {
            return (WidgetStatusState::Failed(err.to_failure_spec(lang)), false);
        }
        if self.engine.catalog().is_none() {
            return (WidgetStatusState::Loading, false);
        }
        if self.engine.config.selection.is_empty() {
            return (
                WidgetStatusState::Waiting(
                    NoticeSpec::new(LocalizedText::key(
                        "widget.market_indices.select_at_least_one",
                    ))
                    .with_icon(Some(IconName::Globe))
                    .with_primary_action(
                        ACTION_ADD_FEATURED,
                        LocalizedText::key("widget.market_indices.add_featured_cta"),
                    )
                    .with_secondary_action(
                        ACTION_OPEN_SELECTOR,
                        LocalizedText::key("widget.market_indices.choose"),
                    ),
                ),
                false,
            );
        }
        if let Some(err) = &self.quotes_error {
            return (
                WidgetStatusState::Failed(err.to_failure_spec(lang)),
                self.has_received_quote,
            );
        }
        (WidgetStatusState::Ready, true)
    }

    fn sync_status(&self, ctx: &mut WidgetContext<'_>) {
        let (state, has_content) = self.resolve_status(&ctx.host.language);
        ctx.set_status(state, has_content);
    }

    fn open_selector_modal(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.engine.catalog().is_none() {
            return;
        }
        let draft = SelectorDraft::open(&self.engine);
        self.root
            .open_selector(&mut ctx.ui, &ctx.host.language, &self.engine, &draft, true);
        self.selector_draft = Some(draft);
    }

    fn copy_code(&self, topic: TopicIdx, ctx: &WidgetContext<'_>) {
        let Some(rec) = self.engine.topic(topic) else {
            return;
        };
        ctx.host.set_clipboard(rec.code.as_str());
        let msg = ctx.host.language.translate().format(
            "widget.market_indices.inspector.copied_toast",
            &[("code", &rec.code)],
        );
        ctx.push_toast(ToastItem::new(ToastTone::Success, msg));
    }

    fn copy_summary(&self, topic: TopicIdx, ctx: &WidgetContext<'_>) {
        let Some(rec) = self.engine.topic(topic) else {
            return;
        };
        let is_zh = ctx.host.language.current() == Locale::ZhCn;
        let summary = format_quote_summary(
            rec.localized_name(is_zh),
            rec.code.as_str(),
            rec.quote.map(|q| q.last_price),
            rec.quote.map(|q| q.delta),
            rec.quote.map(|q| q.change_pct),
            rec.clamped_decimals(),
            rec.asset_class,
            rec.quote.map(|q| q.timestamp_ms),
            self.last_time_zone,
        );
        ctx.host.set_clipboard(summary.as_str());
        let msg = ctx.host.language.translate().format(
            "widget.market_indices.inspector.copied_toast",
            &[("code", &rec.code)],
        );
        ctx.push_toast(ToastItem::new(ToastTone::Success, msg));
    }

    fn is_preview_suppressed(&self, ctx: &WidgetContext<'_>) -> bool {
        self.root.drag_state().is_some()
            || self.is_inspector_open()
            || self.selector_draft.is_some()
            || self.root.is_context_menu_open(ctx.ui.window)
    }

    fn sync_countdown_flag(&mut self, ctx: &WidgetContext<'_>) {
        let active = ctx.is_visible()
            && (self.is_inspector_open()
                || self.root.preview_card().has_visible_countdown(&self.engine));
        self.service.set_countdown_active(active);
    }

    fn check_viewport_and_dpi_changes(
        &mut self,
        window: &ui::app::Window,
        dpr: f32,
        need_full_sync: &mut bool,
        need_live_sync: &mut bool,
    ) {
        let body_rect = window.node_screen_rect(self.root.chrome().body_root());
        let bw = body_rect.size.width.0;
        if bw.is_finite() && bw > 1.0 && (bw - self.root.body_w()).abs() > 0.5 {
            self.root.set_body_w(bw);
            let _ = self.reconcile_inspector_presentation(bw);
            *need_full_sync = true;
        }

        match self.engine.config.view {
            MarketIndicesView::Grid => {
                let r = window.node_screen_rect(self.root.grid().viewport());
                let w = r.size.width.0;
                let h = r.size.height.0;
                if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                    let (lw, lh, ldpr) = self.last_grid_vp_geom;
                    if (w - lw).abs() > 0.25 || (h - lh).abs() > 0.25 || (dpr - ldpr).abs() > 1e-4 {
                        self.last_grid_vp_geom = (w, h, dpr);
                        *need_live_sync = true;
                    }
                }
            }
            MarketIndicesView::Table => {
                let r = window.node_screen_rect(self.root.table().table_slot());
                let w = r.size.width.0;
                let h = r.size.height.0;
                if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                    let (lw, lh, ldpr) = self.last_table_slot_geom;
                    if (w - lw).abs() > 0.25 || (h - lh).abs() > 0.25 || (dpr - ldpr).abs() > 1e-4 {
                        self.last_table_slot_geom = (w, h, dpr);
                        *need_live_sync = true;
                    }
                }
            }
            MarketIndicesView::Compare => {
                let r = window.node_screen_rect(self.root.compare().movers_viewport_node());
                let w = r.size.width.0;
                let h = r.size.height.0;
                if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                    let (lw, lh, ldpr) = self.last_compare_vp_geom;
                    if (w - lw).abs() > 0.25 || (h - lh).abs() > 0.25 || (dpr - ldpr).abs() > 1e-4 {
                        self.last_compare_vp_geom = (w, h, dpr);
                        *need_live_sync = true;
                    }
                }
            }
            MarketIndicesView::Heatmap => {
                let r = window.node_screen_rect(self.root.heatmap().stage_inner());
                let w = r.size.width.0;
                let h = r.size.height.0;
                if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                    let (lw, lh, ldpr) = self.last_heatmap_stage_geom;
                    if (w - lw).abs() > 0.25 || (h - lh).abs() > 0.25 || (dpr - ldpr).abs() > 1e-4 {
                        self.last_heatmap_stage_geom = (w, h, dpr);
                        *need_live_sync = true;
                    }
                }
            }
        }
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
    .with_instrument_role(InstrumentRole::None)
    .with_min_size(320.0, 200.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let clock: Arc<dyn MarketIndicesClock> = ctx
            .host
            .service::<dyn MarketIndicesClock>()
            .unwrap_or_else(|| Arc::new(SystemMarketIndicesClock));
        let data_source = ctx.host.service::<dyn KytrixDataSource>();
        let calendar_source = ctx.host.service::<dyn MarketCalendarSource>();
        let service =
            MarketIndicesService::new(ctx.host.runtime.clone(), ctx.host.dispatcher.clone());

        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let last_market_scheme = ctx.ui.theme.config.market_scheme;

        let matching_warm = init
            .warm
            .filter(|w| w.account_id == account_id && account_id.is_some());
        let initial_session_limit = if matching_warm.is_none() {
            data_source
                .as_ref()
                .and_then(|ds| {
                    ds.subscribe_entitlements()
                        .borrow()
                        .as_ref()
                        .map(|e| e.features.market_indices)
                })
                .unwrap_or(DEFAULT_SESSION_LIMIT)
        } else {
            DEFAULT_SESSION_LIMIT
        };
        let mut engine = MarketIndicesEngine::new(init.config, initial_session_limit);
        let mut has_received_quote = false;
        if let Some(warm) = matching_warm {
            has_received_quote = !warm.quotes.is_empty();
            engine.apply_warm(warm);
        }

        let now_ms = clock.now_ms().as_i64();
        let now_s_int = now_ms.div_euclid(1_000);
        let calendar_state = calendar_source.as_ref().map(|cs| {
            let cur = cs.current();
            let _ = engine.refresh_sessions(&cur, now_s_int);
            cur
        });

        let is_zh = last_language == Locale::ZhCn;
        engine.project(is_zh, now_ms, true);

        let mut root = MarketIndicesRootView::mount(
            init.header_slot,
            init.body_slot,
            &mut ctx.ui,
            &ctx.host.language,
            &engine,
            ctx.host.dispatcher.clone(),
        );
        let mut flash = TickFlashTracker::new();
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();

        root.sync_all(
            &mut ctx.ui,
            &ctx.host.language,
            &mut engine,
            &mut flash,
            InspectorPresentation::Closed,
            None,
            last_time_zone,
            now_s_int,
            now_s,
            reduce_motion,
        );

        let raw_dpr = ctx.ui.window.scale().value();
        let last_scale_dpr = if raw_dpr.is_finite() {
            raw_dpr.max(1.0)
        } else {
            1.0
        };

        let mut widget = Self {
            header_slot: init.header_slot,
            body_slot: init.body_slot,
            clock,
            data_source,
            calendar_source,
            service,
            engine,
            flash,
            root,
            account_id,
            last_account_gen,
            last_language,
            last_time_zone,
            last_market_scheme,
            calendar_state,
            catalog_error: None,
            quotes_error: None,
            has_received_quote,
            inspected_code: None,
            docked_inspector_open: false,
            modal_inspector_open: false,
            selector_draft: None,
            last_scale_dpr,
            last_grid_vp_geom: (0.0, 0.0, 0.0),
            last_table_slot_geom: (0.0, 0.0, 0.0),
            last_heatmap_stage_geom: (0.0, 0.0, 0.0),
            last_compare_vp_geom: (0.0, 0.0, 0.0),
            service_events_scratch: Vec::with_capacity(64),
            actions_scratch: Vec::with_capacity(16),
            session_sigs_scratch: Vec::with_capacity(64),
        };

        widget.start_streams_for_account(ctx);
        widget.sync_status(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let mut need_full_sync = false;
        let mut need_live_sync = false;
        let mut need_inspector_sync = false;
        let mut need_countdown_sync = false;
        let mut need_selector_sync = false;
        let mut need_project = false;
        let mut need_breadth = false;
        let mut force_resort = false;
        let mut need_status_sync = false;
        let mut need_quote_sub_sync = false;

        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let next_account = ctx.host.account.current();
            if next_account != self.account_id {
                self.account_id = next_account;
                self.clear_for_account_switch(ctx);
                self.start_streams_for_account(ctx);
                need_project = true;
                need_full_sync = true;
                need_status_sync = true;
            }
        }

        if self.account_id.is_some() && self.ensure_sources(ctx) {
            self.start_streams_for_account(ctx);
            need_status_sync = true;
        }

        let current_lang = ctx.host.language.current();
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        let current_scheme = ctx.ui.theme.config.market_scheme;
        let now_ms = self.clock.now_ms().as_i64();
        let now_s_int = now_ms.div_euclid(1_000);
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();

        if current_lang != self.last_language
            || current_scheme != self.last_market_scheme
            || current_tz != self.last_time_zone
        {
            self.last_language = current_lang;
            self.last_market_scheme = current_scheme;
            self.last_time_zone = current_tz;
            let inspected = self.inspector_presentation();
            self.root.on_theme_or_locale(
                &mut ctx.ui,
                &ctx.host.language,
                &mut self.engine,
                &mut self.flash,
                inspected,
                self.selector_draft.as_ref(),
                current_tz,
                now_s_int,
                now_s,
                reduce_motion,
            );
            self.sync_status(ctx);
        }

        if self.root.reconcile_closed_popups(ctx.ui.window) {
            let frozen = self.root.is_hover_frozen(ctx.ui.window);
            self.engine.set_hover_frozen(frozen);
        }

        let mut events = std::mem::take(&mut self.service_events_scratch);
        self.service.drain_events(MAX_DRAIN_EVENTS, &mut events);
        for ev in events.drain(..) {
            match ev {
                ServiceEvent::EntitlementsUpdated(ent) => {
                    if let Some(e) = ent {
                        let changed = self.engine.set_session_limit(e.features.market_indices);
                        if changed {
                            need_quote_sub_sync = true;
                        }
                        need_project = true;
                        need_full_sync = true;
                        if self.selector_draft.is_some() {
                            need_selector_sync = true;
                        }
                    }
                }
                ServiceEvent::CatalogConnecting | ServiceEvent::CatalogLive => {}
                ServiceEvent::CatalogSnapshot(catalog) => {
                    self.catalog_error = None;
                    let codes_changed = self.engine.set_catalog(catalog);
                    if let Some(cal) = &self.calendar_state {
                        let _ = self.engine.refresh_sessions(cal, now_s_int);
                    }
                    if codes_changed
                        || (!self.service.is_quotes_running()
                            && !self.engine.active_codes().is_empty())
                    {
                        need_quote_sub_sync = true;
                    }
                    if let Some(draft) = &mut self.selector_draft {
                        draft.recompute(&self.engine);
                        need_selector_sync = true;
                    }
                    if self.inspected_topic().is_none()
                        && (self.inspected_code.is_some()
                            || self.docked_inspector_open
                            || self.modal_inspector_open)
                    {
                        self.inspected_code = None;
                        self.docked_inspector_open = false;
                        self.modal_inspector_open = false;
                        need_inspector_sync = true;
                    }
                    force_resort = true;
                    need_project = true;
                    need_full_sync = true;
                    need_status_sync = true;
                }
                ServiceEvent::CatalogGapDetected => {
                    if let Some(ds) = &self.data_source {
                        self.service.start_catalog(Arc::clone(ds));
                    }
                }
                ServiceEvent::CatalogFailed(err) => {
                    self.catalog_error = Some(err);
                    need_status_sync = true;
                }
                ServiceEvent::QuotesConnecting | ServiceEvent::QuotesLive => {}
                ServiceEvent::QuoteUpdate(q) => {
                    let had_err = self.quotes_error.take().is_some();
                    self.has_received_quote = true;
                    if let Some(topic) =
                        self.engine
                            .ingest_quote(q, now_s, reduce_motion, &mut self.flash)
                    {
                        if self.engine.config.view == MarketIndicesView::Compare
                            || self.engine.can_skip_project_on_quote()
                        {
                            self.engine.mark_projection_dirty();
                            need_breadth = true;
                        } else {
                            need_project = true;
                        }
                        need_live_sync = true;
                        if self.inspected_topic() == Some(topic) {
                            need_inspector_sync = true;
                        }
                    }
                    if had_err {
                        need_status_sync = true;
                    }
                }
                ServiceEvent::IntradayUpdate(series) => {
                    let had_err = self.quotes_error.take().is_some();
                    self.has_received_quote = true;
                    if let Some(topic) = self.engine.ingest_intraday(series) {
                        if self.engine.config.view == MarketIndicesView::Compare {
                            need_breadth = true;
                        }
                        need_live_sync = true;
                        if self.inspected_topic() == Some(topic) {
                            need_inspector_sync = true;
                        }
                    }
                    if had_err {
                        need_status_sync = true;
                    }
                }
                ServiceEvent::QuotesGapDetected => {
                    if let Some(ds) = &self.data_source {
                        self.service.restart_quotes(Arc::clone(ds));
                    }
                }
                ServiceEvent::QuotesFailed(err) => {
                    self.quotes_error = Some(err);
                    need_status_sync = true;
                }
                ServiceEvent::CalendarUpdated(cal) => {
                    let changed = self.engine.refresh_sessions(&cal, now_s_int);
                    self.calendar_state = Some(cal);
                    if changed {
                        need_project = true;
                        need_live_sync = true;
                        need_inspector_sync = true;
                    }
                }
                ServiceEvent::CountdownTick => {
                    if let Some(cal) = &self.calendar_state {
                        let mut prev_sigs = std::mem::take(&mut self.session_sigs_scratch);
                        prev_sigs.clear();
                        prev_sigs.extend(self.engine.topics().iter().map(|r| {
                            (
                                r.session.status,
                                r.session.next_status,
                                r.session.next_transition_ts,
                                r.session.override_kind,
                                r.session.has_calendar,
                                r.session.is_estimated,
                            )
                        }));
                        let raw_changed = self.engine.refresh_sessions(cal, now_s_int);
                        let vis_changed = raw_changed
                            && (prev_sigs.len() != self.engine.topics().len()
                                || prev_sigs.iter().zip(self.engine.topics().iter()).any(
                                    |(prev, rec)| {
                                        *prev
                                            != (
                                                rec.session.status,
                                                rec.session.next_status,
                                                rec.session.next_transition_ts,
                                                rec.session.override_kind,
                                                rec.session.has_calendar,
                                                rec.session.is_estimated,
                                            )
                                    },
                                ));
                        self.session_sigs_scratch = prev_sigs;
                        if vis_changed {
                            need_project = true;
                            need_live_sync = true;
                            need_inspector_sync = true;
                        }
                    }
                    need_countdown_sync = true;
                }
            }
        }
        self.service_events_scratch = events;

        let mut actions = std::mem::take(&mut self.actions_scratch);
        self.root.drain_actions(&mut actions);
        let is_zh = current_lang == Locale::ZhCn;

        for action in actions.drain(..) {
            match action {
                ViewAction::SwitchView(v) => {
                    if self.engine.config.view != v {
                        self.engine.config.view = v;
                        ctx.mark_config_dirty();
                        self.root.set_hovered_topic(None);
                        self.root
                            .preview_card_mut()
                            .hide(ctx.ui.window, &ctx.ui.theme);
                        self.root.close_context_menu(ctx.ui.window);
                        if v == MarketIndicesView::Compare {
                            force_resort = true;
                            need_breadth = true;
                        } else if self.engine.take_projection_dirty() {
                            force_resort = true;
                            need_project = true;
                        }
                        match v {
                            MarketIndicesView::Grid => self.last_grid_vp_geom = (0.0, 0.0, 0.0),
                            MarketIndicesView::Table => self.last_table_slot_geom = (0.0, 0.0, 0.0),
                            MarketIndicesView::Heatmap => {
                                self.last_heatmap_stage_geom = (0.0, 0.0, 0.0);
                            }
                            MarketIndicesView::Compare => {
                                self.last_compare_vp_geom = (0.0, 0.0, 0.0);
                            }
                        }
                        need_full_sync = true;
                    }
                }
                ViewAction::OpenSelector => {
                    self.open_selector_modal(ctx);
                }
                ViewAction::SearchChanged(q) => {
                    if self.engine.set_search_query(q) {
                        need_project = true;
                        need_full_sync = true;
                    }
                }
                ViewAction::SetCategoryFilter(code) => {
                    let cat = code
                        .as_deref()
                        .and_then(|c| self.engine.category_idx_by_code(c));
                    if self.engine.set_category_filter(cat) {
                        need_project = true;
                        need_full_sync = true;
                    }
                }
                ViewAction::SetStatusFilter(f) => {
                    if self.engine.set_status_filter(f) {
                        need_project = true;
                        need_full_sync = true;
                    }
                }
                ViewAction::SetDirectionFilter(f) => {
                    if self.engine.set_direction_filter(f) {
                        need_project = true;
                        need_full_sync = true;
                    }
                }
                ViewAction::ResetFilters => {
                    if self.engine.reset_filters() {
                        need_project = true;
                        need_full_sync = true;
                    }
                }
                ViewAction::SetGroupByCategory(grouped) => {
                    if self.engine.set_group_by_category(grouped) {
                        ctx.mark_config_dirty();
                        need_project = true;
                        need_full_sync = true;
                    }
                }
                ViewAction::ToggleCollapseAll => {
                    self.engine.toggle_collapse_all();
                    ctx.mark_config_dirty();
                    need_project = true;
                    need_full_sync = true;
                }
                ViewAction::SetHeatmapSizing(s) => {
                    if self.engine.config.heatmap_sizing != s {
                        self.engine.config.heatmap_sizing = s;
                        ctx.mark_config_dirty();
                        need_full_sync = true;
                    }
                }
                ViewAction::SetCompareAxis(axis) => {
                    if self.engine.config.compare_axis != axis {
                        self.engine.config.compare_axis = axis;
                        ctx.mark_config_dirty();
                        need_full_sync = true;
                    }
                }
                ViewAction::ToggleOverflowPopover => {
                    self.root.toggle_overflow_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &self.engine,
                    );
                }
                ViewAction::OverflowPopoverDismissed => {
                    self.root.chrome_mut().handle_overflow_dismissed(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        &self.engine,
                    );
                }
                ViewAction::TrimToLimit => {
                    if self.engine.trim_to_limit() {
                        ctx.mark_config_dirty();
                        if let Some(code) = self.inspected_code.as_deref()
                            && self.engine.topic_by_code(code).is_none_or(|r| !r.selected)
                        {
                            self.inspected_code = None;
                            self.docked_inspector_open = false;
                            self.modal_inspector_open = false;
                            need_inspector_sync = true;
                        }
                        need_quote_sub_sync = true;
                        need_project = true;
                        need_full_sync = true;
                        need_status_sync = true;
                    }
                }
                ViewAction::BodyResized(w) => {
                    let prev_w = self.root.body_w();
                    if w.is_finite() && w > 1.0 && (prev_w - w).abs() > 0.5 {
                        self.root.set_body_w(w);
                        let inspector_changed = self.reconcile_inspector_presentation(w);
                        if inspector_changed {
                            need_inspector_sync = true;
                        }
                        if inspector_changed || self.root.chrome().needs_width_sync(prev_w, w) {
                            need_full_sync = true;
                        }
                    }
                }
                ViewAction::ToggleCategoryCollapse(cat) => {
                    self.engine.toggle_category_collapse(cat);
                    ctx.mark_config_dirty();
                    need_project = true;
                    need_full_sync = true;
                }
                ViewAction::InspectTopic(topic) => {
                    if let Some(rec) = self.engine.topic(topic) {
                        self.inspected_code = Some(rec.code.clone());
                        if self.root.body_w() <= 1.0 || self.root.body_w() >= DOCK_BREAKPOINT_PX {
                            self.docked_inspector_open = true;
                            self.modal_inspector_open = false;
                        } else {
                            self.docked_inspector_open = false;
                            self.modal_inspector_open = true;
                        }
                        self.root
                            .preview_card_mut()
                            .hide(ctx.ui.window, &ctx.ui.theme);
                        need_inspector_sync = true;
                    }
                }
                ViewAction::TogglePin(topic) => {
                    if self.engine.toggle_pin(topic) {
                        ctx.mark_config_dirty();
                        need_quote_sub_sync = true;
                        need_project = true;
                        need_full_sync = true;
                    }
                }
                ViewAction::ToggleCompare(topic) => match self.engine.toggle_compare(topic) {
                    CompareToggleResult::Added | CompareToggleResult::Removed => {
                        ctx.mark_config_dirty();
                        need_full_sync = true;
                    }
                    CompareToggleResult::LimitReached => {
                        let max_s = format_smolstr!("{MAX_COMPARE_TOPICS}");
                        let msg = ctx.host.language.translate().format(
                            "widget.market_indices.compare_limit_reached",
                            &[("max", &max_s)],
                        );
                        ctx.push_toast(ToastItem::new(ToastTone::Warning, msg));
                    }
                    CompareToggleResult::NotSelected => {}
                },
                ViewAction::RemoveTopic(topic) => {
                    let removed_code = self.engine.topic(topic).map(|r| r.code.clone());
                    if self.engine.remove_topic(topic) {
                        ctx.mark_config_dirty();
                        if removed_code.is_some() && self.inspected_code == removed_code {
                            self.inspected_code = None;
                            self.docked_inspector_open = false;
                            self.modal_inspector_open = false;
                            need_inspector_sync = true;
                        }
                        need_quote_sub_sync = true;
                        need_project = true;
                        need_full_sync = true;
                        need_status_sync = true;
                    }
                }
                ViewAction::CopyCode(topic) => {
                    self.copy_code(topic, ctx);
                }
                ViewAction::CopySummary(topic) => {
                    self.copy_summary(topic, ctx);
                }
                ViewAction::ClickSort(col) => {
                    let _ = self.engine.cycle_sort(col);
                    ctx.mark_config_dirty();
                    force_resort = true;
                    need_project = true;
                    need_full_sync = true;
                }
                ViewAction::ClickCompareSort(col) => {
                    let _ = self.engine.cycle_compare_sort(col);
                    force_resort = true;
                    need_project = true;
                    need_full_sync = true;
                }
                ViewAction::GridViewportResized
                | ViewAction::TableViewportResized
                | ViewAction::HeatmapViewportResized => {
                    need_live_sync = true;
                }
                ViewAction::ScrollGridPx(px) => {
                    self.root.set_grid_scroll_px(px);
                    need_live_sync = true;
                }
                ViewAction::ScrollTablePx(px) => {
                    self.root.set_table_scroll_px(px);
                    need_live_sync = true;
                }
                ViewAction::ScrollMoversPx(px) => {
                    self.root.set_movers_scroll_px(px);
                    need_live_sync = true;
                }
                ViewAction::HoverTopic {
                    topic,
                    point,
                    enable_preview,
                } => {
                    let prev_hover = self.root.hovered_topic();
                    self.root.set_hovered_topic(topic);
                    let frozen = self.root.is_hover_frozen(ctx.ui.window);
                    self.engine.set_hover_frozen(frozen);

                    if self.engine.config.view == MarketIndicesView::Heatmap && prev_hover != topic
                    {
                        self.root
                            .heatmap_mut()
                            .set_hovered(ctx.ui.window, &ctx.ui.theme, topic);
                    } else if self.engine.config.view == MarketIndicesView::Table
                        && prev_hover != topic
                    {
                        need_live_sync = true;
                    }

                    let suppressed = self.is_preview_suppressed(ctx);
                    let theme = ctx.ui.theme.clone();
                    let rt = ctx.host.runtime.clone();
                    let disp = ctx.host.dispatcher.clone();
                    self.root.preview_card_mut().set_hover(
                        ctx.ui.window,
                        &theme,
                        &ctx.host.language,
                        &self.engine,
                        current_tz,
                        now_s_int,
                        topic,
                        point,
                        enable_preview,
                        suppressed,
                        &rt,
                        &disp,
                    );
                }
                ViewAction::HoverMove { topic, point } => {
                    let suppressed = self.is_preview_suppressed(ctx);
                    if suppressed {
                        self.root
                            .preview_card_mut()
                            .hide(ctx.ui.window, &ctx.ui.theme);
                    } else {
                        let pc = self.root.preview_card_mut();
                        if (pc.is_visible() && pc.active_topic() == Some(topic))
                            || pc.pending_topic() == Some(topic)
                        {
                            pc.move_to(ctx.ui.window, point, &ctx.ui.theme);
                        } else {
                            let theme = ctx.ui.theme.clone();
                            let rt = ctx.host.runtime.clone();
                            let disp = ctx.host.dispatcher.clone();
                            pc.set_hover(
                                ctx.ui.window,
                                &theme,
                                &ctx.host.language,
                                &self.engine,
                                current_tz,
                                now_s_int,
                                Some(topic),
                                Some(point),
                                true,
                                false,
                                &rt,
                                &disp,
                            );
                        }
                    }
                }
                ViewAction::OpenContextMenu { topic, pos } => {
                    self.root.open_context_menu(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &self.engine,
                        topic,
                        pos,
                    );
                    self.engine.set_hover_frozen(true);
                }
                ViewAction::BeginDrag {
                    source,
                    target_kind,
                    pointer_pos,
                } => {
                    self.root
                        .preview_card_mut()
                        .hide(ctx.ui.window, &ctx.ui.theme);
                    self.root.close_context_menu(ctx.ui.window);
                    let vis_pos = self
                        .engine
                        .projection()
                        .visible_items
                        .iter()
                        .position(|&t| t == source);
                    if let Some(source_vis_pos) = vis_pos {
                        let band_idx = self.engine.projection().item_bands[source_vis_pos];
                        if self.engine.can_drag_reorder(band_idx) {
                            let target_vis_pos = match target_kind {
                                DragSurfaceKind::Grid => {
                                    self.root.grid().target_vis_pos_from_point(
                                        ctx.ui.window,
                                        &self.engine,
                                        band_idx,
                                        self.root.grid_scroll_px(),
                                        pointer_pos,
                                    )
                                }
                                DragSurfaceKind::Table => {
                                    self.root.table().target_vis_pos_from_point(
                                        ctx.ui.window,
                                        &self.engine,
                                        band_idx,
                                        self.root.table_scroll_px(),
                                        pointer_pos,
                                    )
                                }
                            }
                            .unwrap_or(source_vis_pos);

                            self.root.set_drag_state(Some(DragState {
                                source,
                                kind: target_kind,
                                band_idx,
                                source_vis_pos,
                                target_vis_pos,
                            }));
                            self.engine.set_hover_frozen(true);
                            match target_kind {
                                DragSurfaceKind::Grid => {
                                    let sp = self.root.grid_scroll_px();
                                    self.root.grid_mut().sync_drag_indicator(
                                        ctx.ui.window,
                                        Some(&self.engine),
                                        Some((
                                            source,
                                            band_idx,
                                            source_vis_pos,
                                            target_vis_pos,
                                            sp,
                                        )),
                                    );
                                }
                                DragSurfaceKind::Table => {
                                    let sp = self.root.table_scroll_px();
                                    self.root.table_mut().sync_drag_indicator(
                                        ctx.ui.window,
                                        Some(&self.engine),
                                        Some((
                                            source,
                                            band_idx,
                                            source_vis_pos,
                                            target_vis_pos,
                                            sp,
                                        )),
                                    );
                                }
                            }
                        }
                    }
                }
                ViewAction::MoveDrag(pos) => {
                    if let Some(mut drag) = self.root.drag_state() {
                        match drag.kind {
                            DragSurfaceKind::Grid => {
                                let sp = self.root.grid_scroll_px();
                                if let Some(tgt) = self.root.grid().target_vis_pos_from_point(
                                    ctx.ui.window,
                                    &self.engine,
                                    drag.band_idx,
                                    sp,
                                    pos,
                                ) {
                                    drag.target_vis_pos = tgt;
                                    self.root.set_drag_state(Some(drag));
                                }
                                self.root.grid_mut().sync_drag_indicator(
                                    ctx.ui.window,
                                    Some(&self.engine),
                                    Some((
                                        drag.source,
                                        drag.band_idx,
                                        drag.source_vis_pos,
                                        drag.target_vis_pos,
                                        sp,
                                    )),
                                );
                            }
                            DragSurfaceKind::Table => {
                                let sp = self.root.table_scroll_px();
                                let next_tgt = self.root.table_mut().move_drag_indicator(
                                    ctx.ui.window,
                                    &self.engine,
                                    drag.source,
                                    drag.band_idx,
                                    drag.source_vis_pos,
                                    drag.target_vis_pos,
                                    sp,
                                    pos,
                                );
                                if next_tgt != drag.target_vis_pos {
                                    drag.target_vis_pos = next_tgt;
                                    self.root.set_drag_state(Some(drag));
                                }
                            }
                        }
                    }
                }
                ViewAction::EndDrag(pos) => {
                    if let Some(drag) = self.root.drag_state() {
                        self.root.set_drag_state(None);
                        let final_target = match drag.kind {
                            DragSurfaceKind::Grid => self.root.grid().target_vis_pos_from_point(
                                ctx.ui.window,
                                &self.engine,
                                drag.band_idx,
                                self.root.grid_scroll_px(),
                                pos,
                            ),
                            DragSurfaceKind::Table => self.root.table().target_vis_pos_from_point(
                                ctx.ui.window,
                                &self.engine,
                                drag.band_idx,
                                self.root.table_scroll_px(),
                                pos,
                            ),
                        }
                        .unwrap_or(drag.target_vis_pos);

                        self.root
                            .grid_mut()
                            .sync_drag_indicator(ctx.ui.window, None, None);
                        self.root
                            .table_mut()
                            .sync_drag_indicator(ctx.ui.window, None, None);

                        if self.engine.reorder_within_band(
                            drag.band_idx,
                            drag.source_vis_pos,
                            final_target,
                        ) {
                            ctx.mark_config_dirty();
                            need_project = true;
                            need_live_sync = true;
                        }
                    }
                    self.engine
                        .set_hover_frozen(self.root.is_hover_frozen(ctx.ui.window));
                }
                ViewAction::CancelDrag => {
                    self.root.set_drag_state(None);
                    self.root
                        .grid_mut()
                        .sync_drag_indicator(ctx.ui.window, None, None);
                    self.root
                        .table_mut()
                        .sync_drag_indicator(ctx.ui.window, None, None);
                    self.engine
                        .set_hover_frozen(self.root.is_hover_frozen(ctx.ui.window));
                }
                ViewAction::CloseInspector => {
                    self.inspected_code = None;
                    self.docked_inspector_open = false;
                    self.modal_inspector_open = false;
                    self.root.inspector_mut().close(ctx.ui.window);
                }
                ViewAction::InspectorHover(pos) => {
                    let theme = ctx.ui.theme.clone();
                    if let Some(body) = self.root.inspector_mut().active_body_mut() {
                        body.handle_hover(ctx.ui.window, &theme, &self.engine, current_tz, pos);
                    }
                }
                ViewAction::InspectorHoverLeave => {
                    if let Some(body) = self.root.inspector_mut().active_body_mut() {
                        body.clear_hover(ctx.ui.window);
                    }
                }
                ViewAction::InspectorModalDismissed(pid) => {
                    if self.root.inspector_mut().handle_modal_dismissed(pid) {
                        self.inspected_code = None;
                        self.docked_inspector_open = false;
                        self.modal_inspector_open = false;
                    }
                }
                ViewAction::InspectorPlotResized => {
                    need_inspector_sync = true;
                }
                ViewAction::CompareHover(pos) => {
                    let theme = ctx.ui.theme.clone();
                    self.root
                        .compare_mut()
                        .handle_hover(ctx.ui.window, &theme, current_tz, pos);
                }
                ViewAction::CompareHoverLeave => {
                    self.root.compare_mut().clear_hover(ctx.ui.window);
                }
                ViewAction::ComparePlotResized => {
                    if self.engine.config.view == MarketIndicesView::Compare {
                        need_live_sync = true;
                    }
                }
                ViewAction::SelectorRail(rail) => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.set_rail(&self.engine, rail);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorQuery(q) => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.set_query(&self.engine, q);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorToggle(topic) => {
                    if let Some(draft) = &mut self.selector_draft {
                        let _ = draft.toggle(&self.engine, topic);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorMoveHighlight(delta) => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.move_highlight(delta);
                        if let Some(sel) = self.root.selector() {
                            sel.ensure_highlighted_visible(draft);
                        }
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorToggleHighlighted => {
                    if let Some(draft) = &mut self.selector_draft {
                        let _ = draft.toggle_highlighted(&self.engine);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorSelectCategory => {
                    if let Some(draft) = &mut self.selector_draft {
                        let _ = draft.select_category(&self.engine);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorClearCategory => {
                    if let Some(draft) = &mut self.selector_draft {
                        let _ = draft.clear_category(&self.engine);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorResetDefaults => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.reset_defaults(&self.engine);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorClearAll => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.clear_all(&self.engine);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorSearchAllCategories => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.search_all_categories(&self.engine);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorScrollRailsPx(px) => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.set_rail_scroll_px(px);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorScrollRowsPx(px) => {
                    if let Some(draft) = &mut self.selector_draft {
                        draft.set_rows_scroll_px(px);
                        need_selector_sync = true;
                    }
                }
                ViewAction::SelectorConfirm => {
                    if let Some(draft) = self.selector_draft.take() {
                        let changed = draft.commit(&mut self.engine);
                        self.root.close_selector(ctx.ui.window, true);
                        if changed {
                            ctx.mark_config_dirty();
                            if let Some(code) = self.inspected_code.as_deref()
                                && self.engine.topic_by_code(code).is_none_or(|r| !r.selected)
                            {
                                self.inspected_code = None;
                                self.docked_inspector_open = false;
                                self.modal_inspector_open = false;
                            }
                            if self.engine.config.selection.is_empty() {
                                self.has_received_quote = false;
                                self.quotes_error = None;
                            }
                            need_quote_sub_sync = true;
                            need_project = true;
                            need_full_sync = true;
                            need_status_sync = true;
                        }
                    }
                }
                ViewAction::SelectorCancel => {
                    if self.selector_draft.take().is_some() {
                        self.root.close_selector(ctx.ui.window, true);
                    }
                }
            }
        }
        self.actions_scratch = actions;

        let suppressed = self.is_preview_suppressed(ctx);
        self.root.preview_card_mut().poll_debounce(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            &self.engine,
            current_tz,
            now_s_int,
            suppressed,
        );

        if need_quote_sub_sync {
            self.sync_quote_subscription(false);
        }

        let frozen = self.root.is_hover_frozen(ctx.ui.window);
        self.engine.set_hover_frozen(frozen);

        let raw_dpr = ctx.ui.window.scale().value();
        let dpr = if raw_dpr.is_finite() {
            raw_dpr.max(1.0)
        } else {
            1.0
        };
        let dpr_changed = (dpr - self.last_scale_dpr).abs() > 1e-4;
        if dpr_changed {
            self.last_scale_dpr = dpr;
            need_live_sync = true;
        }
        if dpr_changed
            || need_full_sync
            || (self.engine.config.view == MarketIndicesView::Compare && need_live_sync)
        {
            self.check_viewport_and_dpi_changes(
                ctx.ui.window,
                dpr,
                &mut need_full_sync,
                &mut need_live_sync,
            );
        }

        if need_project {
            self.engine.project(is_zh, now_ms, force_resort);
        } else if need_breadth {
            self.engine
                .recompute_breadth_and_movers(is_zh, now_ms, force_resort);
        }

        let inspected = self.inspector_presentation();
        if need_full_sync {
            self.root.sync_all(
                &mut ctx.ui,
                &ctx.host.language,
                &mut self.engine,
                &mut self.flash,
                inspected,
                self.selector_draft.as_ref(),
                current_tz,
                now_s_int,
                now_s,
                reduce_motion,
            );
        } else {
            if need_live_sync {
                self.root.sync_visible_view_only(
                    &mut ctx.ui,
                    &ctx.host.language,
                    &mut self.engine,
                    &mut self.flash,
                    current_tz,
                    now_s,
                    reduce_motion,
                );
                let body_w = self.root.body_w();
                self.root.chrome_mut().sync_footer_only(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    &self.engine,
                    body_w,
                );
                self.root.preview_card_mut().refresh_if_visible(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    &self.engine,
                    current_tz,
                    now_s_int,
                );
            }
            if need_inspector_sync {
                self.root.inspector_mut().sync(
                    &mut ctx.ui,
                    &ctx.host.language,
                    &self.engine,
                    inspected,
                    current_tz,
                    now_s_int,
                );
            } else if need_countdown_sync {
                if let InspectorPresentation::Docked(topic) | InspectorPresentation::Modal(topic) =
                    inspected
                {
                    self.root.inspector_mut().sync_countdown_only(
                        ctx.ui.window,
                        &ctx.host.language,
                        &self.engine,
                        topic,
                        now_s_int,
                    );
                }
                self.root.preview_card_mut().sync_countdown_only(
                    ctx.ui.window,
                    &ctx.host.language,
                    &self.engine,
                    now_s_int,
                );
            }
            if need_selector_sync
                && let (Some(sel), Some(draft)) =
                    (self.root.selector_mut(), self.selector_draft.as_ref())
            {
                sel.sync(&mut ctx.ui, &ctx.host.language, &self.engine, draft);
            }
        }

        if need_status_sync {
            self.sync_status(ctx);
        }
        self.sync_countdown_flag(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.account_id.is_none() {
            return;
        }
        let _ = self.ensure_sources(ctx);
        let catalog_failed = self.catalog_error.take().is_some();
        self.quotes_error = None;

        if let Some(cs) = &self.calendar_source {
            cs.refresh_now();
        }
        if let Some(ds) = &self.data_source {
            if self.engine.catalog().is_none() || catalog_failed {
                self.service.start_catalog(Arc::clone(ds));
            }
            if !self.engine.active_codes().is_empty() {
                self.sync_quote_subscription(true);
            }
        }
        self.sync_status(ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        match action_id {
            ACTION_ADD_FEATURED => {
                if self.engine.add_featured_defaults() {
                    ctx.mark_config_dirty();
                    let is_zh = ctx.host.language.current() == Locale::ZhCn;
                    let now_ms = self.clock.now_ms().as_i64();
                    let now_s_int = now_ms.div_euclid(1_000);
                    let now_s = ctx.ui.window.clock_s();
                    let reduce_motion =
                        ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
                    self.engine.project(is_zh, now_ms, true);
                    self.sync_quote_subscription(false);
                    let inspected = self.inspector_presentation();
                    self.root.sync_all(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &mut self.engine,
                        &mut self.flash,
                        inspected,
                        self.selector_draft.as_ref(),
                        self.last_time_zone,
                        now_s_int,
                        now_s,
                        reduce_motion,
                    );
                    self.sync_status(ctx);
                }
            }
            ACTION_OPEN_SELECTOR => {
                self.open_selector_modal(ctx);
            }
            _ => {}
        }
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let current_tz = ctx.host.current_time_zone(ctx.reactive);
        self.last_language = ctx.host.language.current();
        self.last_time_zone = current_tz;
        self.last_market_scheme = ctx.ui.theme.config.market_scheme;

        let now_ms = self.clock.now_ms().as_i64();
        let now_s_int = now_ms.div_euclid(1_000);
        let now_s = ctx.ui.window.clock_s();
        let reduce_motion = ctx.ui.theme.config.reduce_motion || ctx.ui.window.reduce_motion();
        let inspected = self.inspector_presentation();

        self.root.on_theme_or_locale(
            &mut ctx.ui,
            &ctx.host.language,
            &mut self.engine,
            &mut self.flash,
            inspected,
            self.selector_draft.as_ref(),
            current_tz,
            now_s_int,
            now_s,
            reduce_motion,
        );
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        self.sync_status(ctx);
    }

    fn config(&self) -> Self::Config {
        self.engine.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        Some(self.engine.snapshot_warm(self.account_id.clone()))
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.service.stop_all();
        self.root.unmount(ctx.ui.window);
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}
