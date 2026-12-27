use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::Rc,
};

use ahash::AHashSet;
use audio::{
    catalog::DEFAULT_PRESET,
    hub::AudioHub,
    types::{AudioPriority, SoundCueId},
};
use data_core::{time::UnixMillis, translation::LocalTranslator};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentKind, InstrumentSelection},
    ports::MarketDataSource,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionLegRef, PredictionMarketStatus,
    },
    venue::{CapabilityId, VenueMask},
};
use smol_str::SmolStr;
use ui::{kit::icon::IconName, math::LogicalPoint, tree::NodeId};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{
        InstrumentCapabilitySpec, InstrumentKindFilter, InstrumentRole, SoundCueDescriptor,
        WidgetCategory, WidgetDescriptor,
    },
    follow::FollowOutcome,
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabSlot, InstrumentTabs, InstrumentTabsConfig,
        InstrumentTabsOptions, InstrumentTabsWarm,
    },
    persistence::WidgetConfigSchemaVersion,
    services::WidgetHost,
    status::{
        ACTION_SELECT_INSTRUMENT, FailureSpec, LocalizedText, NoticeSpec, WidgetStatusState,
        venue_waiting_notice,
    },
};

use crate::{
    config::{
        BinaryChartMode, EventViewMode, MAX_CHART_CURVES, OutcomeSortField,
        PredictionMarketTabConfig, SubPanelDock, SubPanelTab,
    },
    scene::{
        BaseChartParams, CachedBaseChart, DepthBaseMeta, HoverOverlayParams, SceneScratch,
        build_base_chart_scene_with_cache, build_depth_base_scene, build_depth_hover_scene,
        build_hover_overlay_scene, compute_plot_rect,
    },
    service::{PredictionService, RpcOutput, StreamDelta},
    store::{
        DepthFlashTracker, OutcomeRow, OutcomesIndex, PredictionBookEngine, PredictionWarm,
        SeriesStore, TradeTapeStore, TranslationCache,
    },
    view::{
        actions::ViewAction,
        book_view::BookSyncParams,
        info_bar::{InfoBarSyncParams, RulesPopoverParams},
        legend::LegendSyncParams,
        outcomes_view::OutcomesSyncParams,
        shell::{PredictionShell, ShellSyncParams},
        toolbar::ToolbarSyncParams,
        trades_view::TradesSyncParams,
    },
    viewport::ChartViewport,
};

pub const CUE_WHALE_TRADE: SoundCueId = SoundCueId::new("widget.prediction_market.cue.whale_trade");

pub const WIDGET_SOUND_CUES: &[SoundCueDescriptor] = &[SoundCueDescriptor {
    cue_id: CUE_WHALE_TRADE,
    label_key: "widget.prediction_market.cue.whale_trade",
    default_preset: DEFAULT_PRESET,
    priority: AudioPriority::Normal,
}];

const WHALE_CUE_COOLDOWN_S: f64 = 0.250;

#[derive(Clone, Copy)]
struct StreamUpdateFlags {
    any_series: bool,
    any_book: bool,
    bbo_changed: bool,
    any_trades: bool,
    any_whale: bool,
    now_s: f64,
    allow_flash: bool,
}

#[derive(Clone, Copy, Debug)]
struct BaseChartMeta {
    plot: crate::viewport::PlotRect,
    y_range: crate::math::YRange,
}

fn bbo_bits(book: &PredictionBookEngine) -> (Option<u64>, Option<u64>) {
    (
        book.best_bid.map(f64::to_bits),
        book.best_ask.map(f64::to_bits),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PredictionTelemetrySnapshot {
    pub toolbar_rebuilds: u64,
    pub base_chart_builds: u64,
    pub hover_overlay_builds: u64,
    pub depth_base_builds: u64,
    pub depth_hover_builds: u64,
    pub book_reconciles: u64,
    pub whale_audio_cues: u64,
}

thread_local! {
    static TELEMETRY: Cell<PredictionTelemetrySnapshot> = const {
        Cell::new(PredictionTelemetrySnapshot {
            toolbar_rebuilds: 0,
            base_chart_builds: 0,
            hover_overlay_builds: 0,
            depth_base_builds: 0,
            depth_hover_builds: 0,
            book_reconciles: 0,
            whale_audio_cues: 0,
        })
    };
}

pub fn telemetry_snapshot() -> PredictionTelemetrySnapshot {
    TELEMETRY.with(Cell::get)
}

pub fn reset_telemetry() {
    TELEMETRY.with(|c| c.set(PredictionTelemetrySnapshot::default()));
}

fn bump_telemetry(f: impl FnOnce(&mut PredictionTelemetrySnapshot)) {
    TELEMETRY.with(|c| {
        let mut s = c.get();
        f(&mut s);
        c.set(s);
    });
}

pub struct PredictionMarketBody {
    shell: PredictionShell,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    injected_deltas: Rc<RefCell<Vec<StreamDelta>>>,
    service: PredictionService,
    event: Option<PredictionEventDetail>,
    series: SeriesStore,
    book: PredictionBookEngine,
    flash: DepthFlashTracker,
    trades: TradeTapeStore,
    outcomes: OutcomesIndex,
    translation: TranslationCache,
    viewport: ChartViewport,
    scratch: SceneScratch,
    legend_curve_indices: Vec<usize>,
    visible_curve_indices: Vec<usize>,
    hidden_legend_legs: AHashSet<SmolStr>,
    hovered_curve_idx: Option<usize>,
    solo_backup_pins: Option<Vec<SmolStr>>,
    ruler_mode: bool,
    last_locale_code: SmolStr,
    last_base_meta: Option<BaseChartMeta>,
    cached_base_chart: CachedBaseChart,
    has_cached_base_chart: bool,
    last_depth_meta: Option<DepthBaseMeta>,
    active_selection: Option<InstrumentSelection>,
    last_error: Option<MarketError>,
    book_error: Option<SmolStr>,
    dirty_shell: bool,
    dirty_toolbar: bool,
    dirty_status: bool,
    dirty_base_chart: bool,
    dirty_legend: bool,
    dirty_legend_highlight: bool,
    dirty_hover_overlay: bool,
    dirty_depth_base: bool,
    dirty_depth_hover: bool,
    dirty_book: bool,
    dirty_trades: bool,
    dirty_outcomes: bool,
    dirty_info_bar: bool,
    show_max_curves_notice: bool,
    dragging_pan_last_x: Option<f32>,
    dragging_x_axis_last_x: Option<f32>,
    last_workspace_size: (f32, f32),
    last_chart_size: (f32, f32),
    last_depth_size: (f32, f32),
    last_translator_supported: Option<bool>,
    last_venue_state: Option<(VenueLoadState, bool)>,
    last_whale_cue_s: f64,
    tabs_dirty: bool,
}

impl PredictionMarketBody {
    fn mount_view(body_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        let actions = Rc::new(RefCell::new(Vec::new()));
        let shell = PredictionShell::mount(
            &mut ctx.ui,
            body_slot,
            &ctx.host.language,
            Rc::clone(&actions),
        );
        bump_telemetry(|t| t.toolbar_rebuilds += 1);
        let source = ctx.host.service::<dyn MarketDataSource>();
        let translator = ctx.host.service::<dyn LocalTranslator>();
        let service = PredictionService::new(
            ctx.host.runtime.clone(),
            ctx.host.dispatcher.clone(),
            source,
            translator,
        );

        Self {
            shell,
            actions,
            injected_deltas: Rc::new(RefCell::new(Vec::new())),
            service,
            event: None,
            series: SeriesStore::default(),
            book: PredictionBookEngine::default(),
            flash: DepthFlashTracker::default(),
            trades: TradeTapeStore::default(),
            outcomes: OutcomesIndex::default(),
            translation: TranslationCache::default(),
            viewport: ChartViewport::default(),
            scratch: SceneScratch::default(),
            legend_curve_indices: Vec::with_capacity(MAX_CHART_CURVES),
            visible_curve_indices: Vec::with_capacity(MAX_CHART_CURVES),
            hidden_legend_legs: AHashSet::new(),
            hovered_curve_idx: None,
            solo_backup_pins: None,
            ruler_mode: false,
            last_locale_code: SmolStr::new(ctx.host.language.current().as_str()),
            last_base_meta: None,
            cached_base_chart: CachedBaseChart::default(),
            has_cached_base_chart: false,
            last_depth_meta: None,
            active_selection: None,
            last_error: None,
            book_error: None,
            dirty_shell: true,
            dirty_toolbar: true,
            dirty_status: true,
            dirty_base_chart: true,
            dirty_legend: true,
            dirty_legend_highlight: false,
            dirty_hover_overlay: true,
            dirty_depth_base: true,
            dirty_depth_hover: true,
            dirty_book: true,
            dirty_trades: true,
            dirty_outcomes: true,
            dirty_info_bar: true,
            show_max_curves_notice: false,
            dragging_pan_last_x: None,
            dragging_x_axis_last_x: None,
            last_workspace_size: (0.0, 0.0),
            last_chart_size: (0.0, 0.0),
            last_depth_size: (0.0, 0.0),
            last_translator_supported: None,
            last_venue_state: None,
            last_whale_cue_s: -1.0,
            tabs_dirty: false,
        }
    }

    fn event_ref_from_selection(sel: &InstrumentSelection) -> PredictionEventRef {
        PredictionEventRef {
            route: sel.listing.route.clone(),
            event_id: sel.listing.symbol.clone(),
        }
    }

    fn is_binary_event(&self) -> bool {
        self.event.as_ref().is_some_and(|ev| ev.markets.len() <= 1)
    }

    fn is_outcomes_tab_hidden(&self, cfg: &PredictionMarketTabConfig) -> bool {
        self.is_binary_event() || cfg.event_view == EventViewMode::SingleMarket
    }

    fn focused_outcome_row(&self, cfg: &PredictionMarketTabConfig) -> Option<&OutcomeRow> {
        cfg.focused_market_id
            .as_deref()
            .and_then(|id| self.outcomes.get(id))
            .or_else(|| self.outcomes.rows.first())
    }

    fn focused_is_yes(&self, cfg: &PredictionMarketTabConfig) -> bool {
        let Some(row) = self.focused_outcome_row(cfg) else {
            return true;
        };
        !(cfg.focused_leg_id.is_some() && cfg.focused_leg_id.as_deref() == row.no_leg_id.as_deref())
    }

    fn all_event_legs(&self) -> Vec<PredictionLegRef> {
        let Some(ev) = &self.event else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for m in &ev.markets {
            for leg in &m.legs {
                out.push(leg.leg.clone());
            }
        }
        out
    }

    fn focused_book_leg(&self, cfg: &PredictionMarketTabConfig) -> Option<PredictionLegRef> {
        let row = self.focused_outcome_row(cfg)?;
        if !self.focused_is_yes(cfg) {
            return row.no_leg.clone().or_else(|| Some(row.yes_leg.clone()));
        }
        Some(row.yes_leg.clone())
    }

    fn is_single_leg_chart(&self, cfg: &PredictionMarketTabConfig) -> bool {
        if !self.visible_curve_indices.is_empty() {
            self.visible_curve_indices.len() == 1
        } else {
            self.desired_chart_legs(cfg).len() == 1
        }
    }

    fn sub_panel_stream_needs(&self, cfg: &PredictionMarketTabConfig) -> (bool, bool) {
        if !cfg.sub_panel_open {
            return (false, false);
        }
        let single_leg = self.is_single_leg_chart(cfg);
        let need_book = matches!(cfg.sub_panel_tab, SubPanelTab::Book | SubPanelTab::Depth)
            || (cfg.show_spread_guides && single_leg);
        let need_trades = cfg.sub_panel_tab == SubPanelTab::Trades || cfg.whale_sound_enabled;
        (need_book, need_trades)
    }

    fn sync_streams_for_sub_panel(
        &mut self,
        cfg: &PredictionMarketTabConfig,
        event: Option<&PredictionEventRef>,
    ) {
        let Some(ev) = event else {
            if !cfg.sub_panel_open {
                self.service.stop_sub_panel_streams();
            }
            return;
        };
        let (need_book, need_trades) = self.sub_panel_stream_needs(cfg);
        if !need_book && !need_trades {
            self.service.stop_sub_panel_streams();
            return;
        }
        let all_legs = self.all_event_legs();
        let focused = self.focused_book_leg(cfg);
        self.service.sync_sub_panel_streams(
            ev,
            &all_legs,
            focused.as_ref(),
            need_book,
            need_trades,
        );
    }

    fn top_open_pins(&self, group: Option<&str>, limit: usize) -> Vec<SmolStr> {
        let mut candidates: Vec<&OutcomeRow> = self
            .outcomes
            .rows
            .iter()
            .filter(|r| {
                r.open
                    && r.status == PredictionMarketStatus::Open
                    && group.is_none_or(|g| r.group_key == g)
            })
            .collect();
        if candidates.is_empty() {
            candidates = self
                .outcomes
                .rows
                .iter()
                .filter(|r| group.is_none_or(|g| r.group_key == g))
                .collect();
        }
        if candidates.is_empty() {
            candidates = self.outcomes.rows.iter().collect();
        }
        candidates.sort_by(|a, b| b.prob.unwrap_or(-1.0).total_cmp(&a.prob.unwrap_or(-1.0)));
        candidates
            .into_iter()
            .take(limit)
            .map(|r| r.market_id.clone())
            .collect()
    }

    fn desired_chart_legs(&self, cfg: &PredictionMarketTabConfig) -> Vec<PredictionLegRef> {
        if self.outcomes.rows.is_empty() {
            return Vec::new();
        }
        let mut legs = Vec::with_capacity(MAX_CHART_CURVES);
        if cfg.event_view == EventViewMode::SingleMarket || self.is_binary_event() {
            if let Some(row) = self.focused_outcome_row(cfg) {
                match cfg.binary_mode {
                    BinaryChartMode::YesOnly => legs.push(row.yes_leg.clone()),
                    BinaryChartMode::NoOnly => {
                        if let Some(no) = &row.no_leg {
                            legs.push(no.clone());
                        } else {
                            legs.push(row.yes_leg.clone());
                        }
                    }
                    BinaryChartMode::YesAndNo => {
                        legs.push(row.yes_leg.clone());
                        if let Some(no) = &row.no_leg {
                            legs.push(no.clone());
                        }
                    }
                }
            }
            return legs;
        }

        for id in &cfg.pinned_market_ids {
            if let Some(row) = self.outcomes.get(id.as_str()) {
                legs.push(row.yes_leg.clone());
                if legs.len() >= MAX_CHART_CURVES {
                    break;
                }
            }
        }
        if legs.is_empty() {
            for id in self.top_open_pins(cfg.active_group.as_deref(), 6) {
                if let Some(row) = self.outcomes.get(id.as_str()) {
                    legs.push(row.yes_leg.clone());
                }
            }
        }
        legs
    }

    fn recompute_visible_curve_indices(&mut self, cfg: &PredictionMarketTabConfig) {
        self.legend_curve_indices.clear();
        self.visible_curve_indices.clear();
        let desired = self.desired_chart_legs(cfg);
        for leg in desired {
            if let Some(idx) = self.series.curves.iter().position(|c| c.leg == leg) {
                self.legend_curve_indices.push(idx);
                if !self.hidden_legend_legs.contains(&leg.leg_id) {
                    self.visible_curve_indices.push(idx);
                }
                if self.legend_curve_indices.len() >= MAX_CHART_CURVES {
                    break;
                }
            }
        }
        if self.visible_curve_indices.is_empty() && !self.legend_curve_indices.is_empty() {
            self.hidden_legend_legs.clear();
            self.visible_curve_indices
                .extend_from_slice(&self.legend_curve_indices);
        }
    }

    fn ensure_default_pins(&mut self, cfg: &mut PredictionMarketTabConfig) -> bool {
        let mut changed = false;
        if let Some(g) = cfg.active_group.as_deref()
            && !self.outcomes.rows.iter().any(|r| r.group_key == g)
        {
            cfg.active_group = None;
            changed = true;
        }
        if cfg.pinned_market_ids.is_empty() && !self.outcomes.rows.is_empty() {
            cfg.pinned_market_ids = self.top_open_pins(cfg.active_group.as_deref(), 6);
            changed = true;
        }
        if cfg.focused_market_id.is_none()
            && let Some(first_id) = cfg.pinned_market_ids.first()
            && let Some(first) = self.outcomes.get(first_id.as_str())
        {
            cfg.focused_market_id = Some(first.market_id.clone());
            cfg.focused_leg_id = Some(first.yes_leg_id.clone());
            changed = true;
        } else if cfg.focused_market_id.is_none()
            && let Some(first) = self.outcomes.rows.first()
        {
            cfg.focused_market_id = Some(first.market_id.clone());
            cfg.focused_leg_id = Some(first.yes_leg_id.clone());
            changed = true;
        }
        if self.is_outcomes_tab_hidden(cfg) && cfg.sub_panel_tab == SubPanelTab::Outcomes {
            cfg.sub_panel_tab = SubPanelTab::Book;
            changed = true;
        }
        changed
    }

    fn maybe_request_translation(&mut self, lang_code: &str) {
        let Some(ev) = &self.event else {
            return;
        };
        if self
            .translation
            .has_content_for(ev.event.event_id.as_str(), lang_code)
            || (self.translation.in_flight && self.translation.target_lang.as_str() == lang_code)
        {
            return;
        }
        let mut items = vec![(SmolStr::new_static("__title__"), ev.title.to_string())];
        if let Some(desc) = &ev.description {
            items.push((SmolStr::new_static("__desc__"), desc.to_string()));
        }
        if let Some(src) = &ev.resolution_source {
            items.push((SmolStr::new_static("__source__"), src.to_string()));
        }
        for m in &ev.markets {
            items.push((m.market.market_id.clone(), m.label.to_string()));
        }
        self.translation.event_id = Some(ev.event.event_id.clone());
        self.translation.target_lang = SmolStr::new(lang_code);
        if self.service.request_translation(
            ev.event.event_id.clone(),
            SmolStr::new(lang_code),
            items,
        ) {
            self.translation.in_flight = true;
            self.translation.error = None;
        }
    }

    fn clear_book_hover(&mut self, window: &mut ui::app::Window, theme: &ui::theme::Theme) {
        self.shell.book.hide_hover_card(window, theme);
        if self.viewport.book_hover_price.take().is_some() {
            self.dirty_hover_overlay = true;
        }
    }

    fn ingest_series_batch(
        &mut self,
        batch: &[market_model::prediction::PredictionSeries],
    ) -> bool {
        let outcomes = &self.outcomes;
        self.series
            .ingest_series_with_lookup(batch, |market_id, leg_id| {
                let row = outcomes.get(market_id)?;
                if row.yes_leg_id.as_str() == leg_id {
                    Some(row.label.clone())
                } else if row.no_leg_id.as_deref() == Some(leg_id) {
                    Some(SmolStr::from(format!("{} (No)", row.label)))
                } else {
                    None
                }
            })
    }

    fn sync_surface_status(
        &self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        let Some(sel) = tab.selection.as_ref() else {
            let notice =
                NoticeSpec::new(LocalizedText::key("widget.prediction_market.select_event"))
                    .with_description(LocalizedText::key(
                        "widget.prediction_market.select_event_prompt",
                    ))
                    .with_icon(Some(IconName::Activity))
                    .with_primary_action(
                        ACTION_SELECT_INSTRUMENT,
                        LocalizedText::key("widget.prediction_market.select_event"),
                    );
            tab.status = WidgetStatusState::Waiting(notice);
            tab.has_content = false;
            return;
        };

        let venue = sel.listing.route.venue;
        if let Some(err) = &self.last_error {
            let has_content = self.event.is_some();
            if !has_content {
                if matches!(err, MarketError::CredentialsRequired(_)) {
                    let notice = venue_waiting_notice(
                        venue,
                        &ctx.host.venue_states.venue_state(venue),
                        true,
                        &ctx.host.language,
                        None,
                    );
                    tab.status = WidgetStatusState::Waiting(notice);
                    tab.has_content = false;
                } else {
                    let spec = FailureSpec::new(
                        "prediction_market.load_failed",
                        LocalizedText::literal(SmolStr::from(err.to_string())),
                    );
                    tab.status = WidgetStatusState::Failed(spec);
                    tab.has_content = false;
                }
                return;
            }
        }

        if self.event.is_none() {
            if self.service.is_event_loading() {
                tab.status = WidgetStatusState::Loading;
                tab.has_content = false;
            } else {
                let state = ctx.host.venue_states.venue_state(venue);
                let needs_creds = ctx.host.venue_states.needs_credentials(venue);
                if needs_creds {
                    let notice =
                        venue_waiting_notice(venue, &state, true, &ctx.host.language, None);
                    tab.status = WidgetStatusState::Waiting(notice);
                    tab.has_content = false;
                } else {
                    tab.status = WidgetStatusState::Loading;
                    tab.has_content = false;
                }
            }
            return;
        }

        tab.status = WidgetStatusState::Ready;
        tab.has_content = true;
    }

    fn handle_actions(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let drained: Vec<ViewAction> = std::mem::take(&mut *self.actions.borrow_mut());
        if drained.is_empty() {
            return;
        }

        let mut cfg_dirty = false;
        let event_ref = tab.selection.as_ref().map(Self::event_ref_from_selection);

        for action in drained {
            match action {
                ViewAction::SelectRange(range) => {
                    if tab.config.range != range {
                        tab.config.range = range;
                        self.viewport.reset();
                        cfg_dirty = true;
                        if let Some(ev) = event_ref.as_ref() {
                            let legs = self.desired_chart_legs(&tab.config);
                            self.service.request_series(ev.clone(), legs, range);
                        }
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                        self.dirty_hover_overlay = true;
                    }
                }
                ViewAction::SelectGroup(group) => {
                    if tab.config.active_group != group {
                        tab.config.active_group = group;
                        self.hidden_legend_legs.clear();
                        self.solo_backup_pins = None;
                        tab.config.pinned_market_ids =
                            self.top_open_pins(tab.config.active_group.as_deref(), 6);
                        if let Some(first_id) = tab.config.pinned_market_ids.first()
                            && let Some(row) = self.outcomes.get(first_id.as_str())
                        {
                            tab.config.focused_market_id = Some(row.market_id.clone());
                            tab.config.focused_leg_id = Some(row.yes_leg_id.clone());
                        }
                        cfg_dirty = true;
                        let legs = self.desired_chart_legs(&tab.config);
                        self.series.prune_unreferenced(&legs);
                        if let Some(ev) = event_ref.as_ref() {
                            self.service.sync_visible_legs(ev, &legs, tab.config.range);
                        }
                        self.recompute_visible_curve_indices(&tab.config);
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                        self.dirty_outcomes = true;
                        self.dirty_book = true;
                        self.dirty_trades = true;
                    }
                }
                ViewAction::SelectBinaryMode(mode) => {
                    if tab.config.binary_mode != mode {
                        tab.config.binary_mode = mode;
                        if let Some(row) = self.focused_outcome_row(&tab.config) {
                            match mode {
                                BinaryChartMode::YesOnly => {
                                    tab.config.focused_leg_id = Some(row.yes_leg_id.clone());
                                }
                                BinaryChartMode::NoOnly => {
                                    tab.config.focused_leg_id = row
                                        .no_leg_id
                                        .clone()
                                        .or_else(|| Some(row.yes_leg_id.clone()));
                                }
                                BinaryChartMode::YesAndNo => {}
                            }
                        }
                        cfg_dirty = true;
                        if let Some(ev) = event_ref.as_ref() {
                            let legs = self.desired_chart_legs(&tab.config);
                            self.service.sync_visible_legs(ev, &legs, tab.config.range);
                        }
                        self.recompute_visible_curve_indices(&tab.config);
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                        self.dirty_book = true;
                        self.dirty_trades = true;
                    }
                }
                ViewAction::SelectScaleMode(mode) => {
                    if tab.config.scale_mode != mode {
                        tab.config.scale_mode = mode;
                        self.viewport.user_y_range = None;
                        cfg_dirty = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                        self.dirty_hover_overlay = true;
                    }
                }
                ViewAction::SelectOddsUnit(unit) => {
                    if tab.config.odds_unit != unit {
                        tab.config.odds_unit = unit;
                        cfg_dirty = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                        self.dirty_depth_base = true;
                        self.dirty_depth_hover = true;
                        self.dirty_book = true;
                        self.dirty_trades = true;
                        self.dirty_outcomes = true;
                        self.dirty_info_bar = true;
                    }
                }
                ViewAction::SelectCurveStyle(style) => {
                    if tab.config.curve_style != style {
                        tab.config.curve_style = style;
                        cfg_dirty = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                    }
                }
                ViewAction::ToggleAreaFill(show) => {
                    if tab.config.show_area_fill != show {
                        tab.config.show_area_fill = show;
                        cfg_dirty = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                    }
                }
                ViewAction::ToggleSpreadGuides(show) => {
                    if tab.config.show_spread_guides != show {
                        tab.config.show_spread_guides = show;
                        cfg_dirty = true;
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                    }
                }
                ViewAction::ToggleMidline50(show) => {
                    if tab.config.show_midline_50 != show {
                        tab.config.show_midline_50 = show;
                        cfg_dirty = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                    }
                }
                ViewAction::ToggleRulerMode => {
                    self.ruler_mode = !self.ruler_mode;
                    self.dirty_toolbar = true;
                    if !self.ruler_mode && self.viewport.ruler_anchor.take().is_some() {
                        self.dirty_hover_overlay = true;
                    }
                }
                ViewAction::ResetZoom | ViewAction::XAxisDoubleClick => {
                    self.viewport.reset();
                    self.dirty_base_chart = true;
                    self.dirty_legend = true;
                    self.dirty_hover_overlay = true;
                }
                ViewAction::BackToLatest => {
                    self.viewport.back_to_latest();
                    self.dirty_base_chart = true;
                    self.dirty_legend = true;
                    self.dirty_hover_overlay = true;
                }
                ViewAction::ToggleTranslate => {
                    let next = !tab.config.ai_translated;
                    tab.config.ai_translated = next;
                    cfg_dirty = true;
                    if next {
                        let lang_code = SmolStr::new(ctx.host.language.current().as_str());
                        self.maybe_request_translation(lang_code.as_str());
                    }
                    self.dirty_shell = true;
                    self.dirty_toolbar = true;
                    self.dirty_info_bar = true;
                    self.dirty_outcomes = true;
                }
                ViewAction::ToggleDock => {
                    tab.config.sub_panel_dock = match tab.config.sub_panel_dock {
                        SubPanelDock::Bottom => SubPanelDock::Right,
                        SubPanelDock::Right => SubPanelDock::Bottom,
                    };
                    cfg_dirty = true;
                    self.dirty_shell = true;
                    self.dirty_toolbar = true;
                    self.dirty_base_chart = true;
                    self.dirty_depth_base = true;
                }
                ViewAction::ToggleSubPanel => {
                    tab.config.sub_panel_open = !tab.config.sub_panel_open;
                    cfg_dirty = true;
                    if !tab.config.sub_panel_open {
                        self.clear_book_hover(ctx.ui.window, &ctx.ui.theme);
                        self.book.best_bid = None;
                        self.book.best_ask = None;
                        self.book.spread = None;
                    }
                    self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                    self.dirty_shell = true;
                    self.dirty_toolbar = true;
                    self.dirty_base_chart = true;
                    self.dirty_depth_base = true;
                }
                ViewAction::SelectSubPanelTab(sub_tab) => {
                    let target = if self.is_outcomes_tab_hidden(&tab.config)
                        && sub_tab == SubPanelTab::Outcomes
                    {
                        SubPanelTab::Book
                    } else {
                        sub_tab
                    };
                    if target != SubPanelTab::Book {
                        self.clear_book_hover(ctx.ui.window, &ctx.ui.theme);
                    }
                    if tab.config.sub_panel_tab != target {
                        tab.config.sub_panel_tab = target;
                        cfg_dirty = true;
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        match target {
                            SubPanelTab::Book => self.dirty_book = true,
                            SubPanelTab::Depth => self.dirty_depth_base = true,
                            SubPanelTab::Trades => self.dirty_trades = true,
                            SubPanelTab::Outcomes => self.dirty_outcomes = true,
                        }
                    }
                }
                ViewAction::SelectSubPanelLeg(is_yes) => {
                    if let Some(row) = self.focused_outcome_row(&tab.config) {
                        let target_leg = if is_yes {
                            row.yes_leg_id.clone()
                        } else {
                            row.no_leg_id
                                .clone()
                                .unwrap_or_else(|| row.yes_leg_id.clone())
                        };
                        if tab.config.focused_leg_id.as_deref() != Some(target_leg.as_str()) {
                            tab.config.focused_leg_id = Some(target_leg);
                            cfg_dirty = true;
                            self.clear_book_hover(ctx.ui.window, &ctx.ui.theme);
                            self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                            self.dirty_shell = true;
                            self.dirty_book = true;
                            self.dirty_depth_base = true;
                            self.dirty_trades = true;
                        }
                    }
                }
                ViewAction::BackToCompare => {
                    if tab.config.event_view != EventViewMode::Compare {
                        tab.config.event_view = EventViewMode::Compare;
                        if let Some(saved) = self.solo_backup_pins.take() {
                            tab.config.pinned_market_ids = saved;
                        }
                        cfg_dirty = true;
                        if let Some(ev) = event_ref.as_ref() {
                            let legs = self.desired_chart_legs(&tab.config);
                            self.service.sync_visible_legs(ev, &legs, tab.config.range);
                        }
                        self.recompute_visible_curve_indices(&tab.config);
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                        self.dirty_outcomes = true;
                    }
                }
                ViewAction::ToggleRulesPopover => {
                    let cond_id = self
                        .focused_outcome_row(&tab.config)
                        .and_then(|r| r.condition_id.clone());
                    self.shell.info_bar.toggle_rules_popover(
                        &mut ctx.ui,
                        RulesPopoverParams {
                            lang: &ctx.host.language,
                            event: self.event.as_ref(),
                            condition_id: cond_id.as_deref(),
                            translation: &self.translation,
                            ai_translated: tab.config.ai_translated,
                        },
                    );
                }
                ViewAction::CloseRulesPopover => {
                    self.shell
                        .info_bar
                        .close_rules_popover(ctx.ui.window, false);
                }
                ViewAction::ToggleChartOptionsPopover => {
                    self.shell.toolbar.toggle_options_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &tab.config,
                    );
                }
                ViewAction::CloseChartOptionsPopover => {
                    self.shell
                        .toolbar
                        .close_options_popover(ctx.ui.window, false);
                }
                ViewAction::ToggleOutcomeLegend(slot_idx) => {
                    if let Some(&curve_idx) = self.legend_curve_indices.get(slot_idx)
                        && let Some(curve) = self.series.curves.get(curve_idx)
                    {
                        let leg_id = curve.leg.leg_id.clone();
                        let m_id = curve.leg.market.market_id.clone();
                        tab.config.focused_market_id = Some(m_id);
                        tab.config.focused_leg_id = Some(leg_id.clone());
                        if self.hidden_legend_legs.contains(&leg_id) {
                            self.hidden_legend_legs.remove(&leg_id);
                        } else if self.visible_curve_indices.len() > 1 {
                            self.hidden_legend_legs.insert(leg_id);
                        }
                        self.recompute_visible_curve_indices(&tab.config);
                        cfg_dirty = true;
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                        self.dirty_outcomes = true;
                        self.dirty_book = true;
                        self.dirty_trades = true;
                    }
                }
                ViewAction::SoloOutcomeLegend(slot_idx) => {
                    if let Some(&curve_idx) = self.legend_curve_indices.get(slot_idx)
                        && let Some(curve) = self.series.curves.get(curve_idx)
                    {
                        let m_id = curve.leg.market.market_id.clone();
                        let leg_id = curve.leg.leg_id.clone();
                        self.hidden_legend_legs.clear();
                        if tab.config.pinned_market_ids.len() == 1
                            && tab.config.pinned_market_ids[0] == m_id
                            && let Some(restored) = self.solo_backup_pins.take()
                        {
                            tab.config.pinned_market_ids = restored;
                        } else {
                            if tab.config.pinned_market_ids.len() > 1 {
                                self.solo_backup_pins = Some(tab.config.pinned_market_ids.clone());
                            }
                            tab.config.pinned_market_ids = vec![m_id.clone()];
                        }
                        tab.config.focused_market_id = Some(m_id);
                        tab.config.focused_leg_id = Some(leg_id);
                        cfg_dirty = true;
                        if let Some(ev) = event_ref.as_ref() {
                            let legs = self.desired_chart_legs(&tab.config);
                            self.service.sync_visible_legs(ev, &legs, tab.config.range);
                        }
                        self.recompute_visible_curve_indices(&tab.config);
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                        self.dirty_outcomes = true;
                        self.dirty_book = true;
                        self.dirty_trades = true;
                    }
                }
                ViewAction::HoverOutcomeLegend(slot_opt) => {
                    let next = slot_opt.and_then(|s| self.legend_curve_indices.get(s).copied());
                    if self.hovered_curve_idx != next {
                        self.hovered_curve_idx = next;
                        if self.has_cached_base_chart {
                            self.dirty_legend_highlight = true;
                        } else {
                            self.dirty_base_chart = true;
                        }
                    }
                }
                ViewAction::ChartPointerMove(pos) => {
                    if let Some(last_x) = self.dragging_pan_last_x {
                        let dx = pos.x.0 - last_x;
                        self.dragging_pan_last_x = Some(pos.x.0);
                        let (w, h) = self.shell.chart.chart_bounds(ctx.ui.window);
                        let plot = compute_plot_rect(w, h);
                        self.viewport.pan_x_by_px(dx, plot.w);
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.viewport.hover_pos = Some(pos);
                        self.dirty_hover_overlay = true;
                    } else {
                        let moved = self.viewport.hover_pos.is_none_or(|prev| {
                            (prev.x.0 - pos.x.0).abs() >= 0.5 || (prev.y.0 - pos.y.0).abs() >= 0.5
                        });
                        if moved {
                            self.viewport.hover_pos = Some(pos);
                            self.dirty_hover_overlay = true;
                        }
                    }
                }
                ViewAction::ChartPointerLeave => {
                    self.viewport.hover_pos = None;
                    self.dirty_hover_overlay = true;
                }
                ViewAction::ChartPointerDown {
                    position,
                    shift,
                    click_count,
                } => {
                    if click_count >= 2 {
                        self.viewport.reset();
                        self.viewport.ruler_anchor = None;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                    } else if shift || self.ruler_mode {
                        let (w, h) = self.shell.chart.chart_bounds(ctx.ui.window);
                        let plot = compute_plot_rect(w, h);
                        let ts = self.viewport.x_to_ts(position.x.0, plot);
                        let y_range = self
                            .last_base_meta
                            .map_or(crate::math::YRange::sanitized(0.0, 1.0), |b| b.y_range);
                        let p = crate::math::y_to_prob(
                            position.y.0,
                            tab.config.scale_mode,
                            y_range,
                            plot.top(),
                            plot.bottom(),
                        );
                        self.viewport.ruler_anchor = Some((ts, p));
                        self.viewport.hover_pos = Some(position);
                        self.dirty_hover_overlay = true;
                    } else {
                        self.viewport.ruler_anchor = None;
                        self.dragging_pan_last_x = Some(position.x.0);
                    }
                }
                ViewAction::ChartPointerUp => {
                    self.dragging_pan_last_x = None;
                }
                ViewAction::ChartWheel { position, delta_y } => {
                    let (w, h) = self.shell.chart.chart_bounds(ctx.ui.window);
                    let plot = compute_plot_rect(w, h);
                    let norm_x = f64::from((position.x.0 - plot.left()) / plot.w.max(1.0));
                    let factor = if delta_y > 0.0 { 1.15 } else { 0.87 };
                    self.viewport.zoom_x_at(factor, norm_x);
                    self.dirty_base_chart = true;
                    self.dirty_legend = true;
                    self.dirty_hover_overlay = true;
                }
                ViewAction::XAxisDragStart(pos) => {
                    self.dragging_x_axis_last_x = Some(pos.x.0);
                    self.shell.chart.set_x_dragging(true);
                }
                ViewAction::XAxisDragMove(pos) => {
                    if let Some(last_x) = self.dragging_x_axis_last_x {
                        let dx = pos.x.0 - last_x;
                        self.dragging_x_axis_last_x = Some(pos.x.0);
                        let (w, h) = self.shell.chart.chart_bounds(ctx.ui.window);
                        let plot = compute_plot_rect(w, h);
                        self.viewport.stretch_x_axis(dx, plot.w);
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                    }
                }
                ViewAction::XAxisDragEnd => {
                    self.dragging_x_axis_last_x = None;
                    self.shell.chart.set_x_dragging(false);
                }
                ViewAction::SelectBookMode(mode) => {
                    if tab.config.book_mode != mode {
                        tab.config.book_mode = mode;
                        cfg_dirty = true;
                        self.dirty_book = true;
                    }
                }
                ViewAction::SelectBookGrouping(grouping) => {
                    let snapped = crate::config::snap_book_grouping(grouping);
                    if tab.config.book_grouping != snapped {
                        tab.config.book_grouping = snapped;
                        cfg_dirty = true;
                        let compute_depth = tab.config.sub_panel_open
                            && tab.config.sub_panel_tab == SubPanelTab::Depth;
                        self.book.reconcile_with_depth(
                            snapped,
                            tab.config.depth_y_unit,
                            compute_depth,
                        );
                        bump_telemetry(|t| t.book_reconciles += 1);
                        self.dirty_book = true;
                        self.dirty_depth_base = true;
                    }
                }
                ViewAction::BookScrollBids(off) => {
                    self.shell.book.set_scroll(true, off);
                    self.dirty_book = true;
                }
                ViewAction::BookScrollAsks(off) => {
                    self.shell.book.set_scroll(false, off);
                    self.dirty_book = true;
                }
                ViewAction::BookRowHover(hovered) => {
                    let projected = self.shell.book.update_hover_card(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        &ctx.host.language,
                        &self.book,
                        hovered,
                        tab.config.odds_unit,
                    );
                    if self.viewport.book_hover_price != projected {
                        self.viewport.book_hover_price = projected;
                        self.dirty_hover_overlay = true;
                    }
                }
                ViewAction::BookRowClick(price) => {
                    self.viewport.book_hover_price = Some(price);
                    self.dirty_hover_overlay = true;
                }
                ViewAction::BookRetry => {
                    self.book_error = None;
                    if let Some(ev) = event_ref.as_ref()
                        && let Some(leg) = self.focused_book_leg(&tab.config)
                    {
                        self.service
                            .request_book(ev.clone(), self.all_event_legs(), leg);
                    }
                    self.dirty_book = true;
                }
                ViewAction::SelectDepthYUnit(unit) => {
                    if tab.config.depth_y_unit != unit {
                        tab.config.depth_y_unit = unit;
                        cfg_dirty = true;
                        self.book.reconcile(tab.config.book_grouping, unit);
                        bump_telemetry(|t| t.book_reconciles += 1);
                        self.dirty_depth_base = true;
                        self.dirty_depth_hover = true;
                    }
                }
                ViewAction::DepthPointerMove(pos) => {
                    let moved = self.viewport.depth_hover_pos.is_none_or(|prev| {
                        (prev.x.0 - pos.x.0).abs() >= 0.5 || (prev.y.0 - pos.y.0).abs() >= 0.5
                    });
                    if moved {
                        self.viewport.depth_hover_pos = Some(pos);
                        self.dirty_depth_hover = true;
                    }
                }
                ViewAction::DepthPointerLeave => {
                    self.viewport.depth_hover_pos = None;
                    self.dirty_depth_hover = true;
                }
                ViewAction::SelectTradeMinNotional(min_n) => {
                    if (tab.config.trade_min_notional - min_n).abs() > 1e-6 {
                        tab.config.trade_min_notional = min_n.max(0.0);
                        cfg_dirty = true;
                        self.dirty_trades = true;
                    }
                }
                ViewAction::ToggleWhaleSound => {
                    tab.config.whale_sound_enabled = !tab.config.whale_sound_enabled;
                    cfg_dirty = true;
                    self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                    self.dirty_trades = true;
                }
                ViewAction::TradesScroll(off) => {
                    self.shell.trades.scroll_offset = off;
                    self.dirty_trades = true;
                }
                ViewAction::SortOutcomes(field) => {
                    if tab.config.outcomes_sort.field == field {
                        tab.config.outcomes_sort.descending = !tab.config.outcomes_sort.descending;
                    } else {
                        tab.config.outcomes_sort.field = field;
                        tab.config.outcomes_sort.descending = field != OutcomeSortField::Name;
                    }
                    cfg_dirty = true;
                    self.dirty_outcomes = true;
                }
                ViewAction::TogglePinOutcome(market_id) => {
                    if let Some(pos) = tab
                        .config
                        .pinned_market_ids
                        .iter()
                        .position(|id| id == &market_id)
                    {
                        tab.config.pinned_market_ids.remove(pos);
                        self.show_max_curves_notice = false;
                        cfg_dirty = true;
                    } else if tab.config.pinned_market_ids.len() >= MAX_CHART_CURVES {
                        self.show_max_curves_notice = true;
                    } else {
                        tab.config.pinned_market_ids.push(market_id);
                        self.show_max_curves_notice = false;
                        cfg_dirty = true;
                    }
                    let legs = self.desired_chart_legs(&tab.config);
                    self.series.prune_unreferenced(&legs);
                    if let Some(ev) = event_ref.as_ref() {
                        self.service.sync_visible_legs(ev, &legs, tab.config.range);
                    }
                    self.recompute_visible_curve_indices(&tab.config);
                    self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                    self.dirty_base_chart = true;
                    self.dirty_legend = true;
                    self.dirty_hover_overlay = true;
                    self.dirty_outcomes = true;
                }
                ViewAction::FocusOutcome(market_id) => {
                    if tab.config.focused_market_id.as_deref() != Some(market_id.as_str()) {
                        let yes_leg = self
                            .outcomes
                            .get(market_id.as_str())
                            .map(|r| r.yes_leg_id.clone());
                        tab.config.focused_market_id = Some(market_id);
                        tab.config.focused_leg_id = yes_leg;
                        cfg_dirty = true;
                        self.clear_book_hover(ctx.ui.window, &ctx.ui.theme);
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        self.dirty_outcomes = true;
                        self.dirty_book = true;
                        self.dirty_trades = true;
                    }
                }
                ViewAction::DrillDownOutcome(market_id) => {
                    let yes_leg = self
                        .outcomes
                        .get(market_id.as_str())
                        .map(|r| r.yes_leg_id.clone());
                    tab.config.focused_market_id = Some(market_id);
                    tab.config.focused_leg_id = yes_leg;
                    tab.config.event_view = EventViewMode::SingleMarket;
                    if tab.config.sub_panel_tab == SubPanelTab::Outcomes {
                        tab.config.sub_panel_tab = SubPanelTab::Book;
                    }
                    cfg_dirty = true;
                    self.clear_book_hover(ctx.ui.window, &ctx.ui.theme);
                    if let Some(ev) = event_ref.as_ref() {
                        let legs = self.desired_chart_legs(&tab.config);
                        self.service.sync_visible_legs(ev, &legs, tab.config.range);
                    }
                    self.recompute_visible_curve_indices(&tab.config);
                    self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                    self.dirty_shell = true;
                    self.dirty_toolbar = true;
                    self.dirty_base_chart = true;
                    self.dirty_legend = true;
                    self.dirty_hover_overlay = true;
                    self.dirty_outcomes = true;
                    self.dirty_book = true;
                }
                ViewAction::SetEventViewMode(mode) => {
                    if tab.config.event_view != mode {
                        tab.config.event_view = mode;
                        if mode == EventViewMode::SingleMarket
                            && tab.config.sub_panel_tab == SubPanelTab::Outcomes
                        {
                            tab.config.sub_panel_tab = SubPanelTab::Book;
                            self.dirty_book = true;
                        }
                        cfg_dirty = true;
                        self.recompute_visible_curve_indices(&tab.config);
                        self.sync_streams_for_sub_panel(&tab.config, event_ref.as_ref());
                        self.dirty_shell = true;
                        self.dirty_toolbar = true;
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                    }
                }
                ViewAction::OutcomesScroll(off) => {
                    self.shell.outcomes.scroll_offset = off;
                    self.dirty_outcomes = true;
                }
                ViewAction::SplitterDown(pos) | ViewAction::SplitterMove(pos) => {
                    let (ws_w, _) = self.shell.workspace_size(ctx.ui.window);
                    let eff = PredictionShell::effective_dock(tab.config.sub_panel_dock, ws_w);
                    let next_ratio = self.shell.ratio_from_splitter_pos(ctx.ui.window, eff, pos);
                    if (tab.config.sub_panel_ratio - next_ratio).abs() > 1e-3 {
                        tab.config.sub_panel_ratio = next_ratio;
                        cfg_dirty = true;
                        self.dirty_shell = true;
                        self.dirty_base_chart = true;
                        self.dirty_depth_base = true;
                    }
                }
                ViewAction::SplitterUp => {}
            }
        }

        if cfg_dirty {
            tab.config.normalize();
            ctx.mark_config_dirty();
            self.tabs_dirty = true;
        }
    }

    fn drain_async(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let now_s = ctx.ui.window.clock_s();
        let allow_flash = !ctx.ui.theme.config.reduce_motion && !ctx.ui.window.reduce_motion();

        for completion in self.service.drain_rpcs() {
            match completion.result {
                RpcOutput::Event(ev_ref, Ok(detail)) => {
                    if self.service.active_event.as_ref() != Some(&ev_ref) {
                        continue;
                    }
                    self.last_error = None;
                    self.outcomes.rebuild_from_event(&detail);
                    self.event = Some(detail);
                    if self.ensure_default_pins(&mut tab.config) {
                        tab.config.normalize();
                        ctx.mark_config_dirty();
                        self.tabs_dirty = true;
                    }
                    if tab.config.ai_translated {
                        let lang_code = SmolStr::new(ctx.host.language.current().as_str());
                        self.maybe_request_translation(lang_code.as_str());
                    }
                    let legs = self.desired_chart_legs(&tab.config);
                    self.service
                        .request_series(ev_ref.clone(), legs, tab.config.range);
                    self.sync_streams_for_sub_panel(&tab.config, Some(&ev_ref));
                    self.dirty_shell = true;
                    self.dirty_toolbar = true;
                    self.dirty_status = true;
                    self.dirty_info_bar = true;
                    self.dirty_outcomes = true;
                    self.dirty_base_chart = true;
                    self.dirty_legend = true;
                }
                RpcOutput::Event(ev_ref, Err(err)) => {
                    if self.service.active_event.as_ref() == Some(&ev_ref) {
                        self.last_error = Some(err);
                        self.dirty_status = true;
                    }
                }
                RpcOutput::Series(ev_ref, range, Ok(batch))
                | RpcOutput::ExtraLegs(ev_ref, range, Ok(batch)) => {
                    if self.service.active_event.as_ref() != Some(&ev_ref)
                        || self.service.active_range != Some(range)
                    {
                        continue;
                    }
                    if self.ingest_series_batch(&batch) {
                        self.outcomes.sync_from_series(&self.series);
                        self.recompute_visible_curve_indices(&tab.config);
                        if let Some((x_min, x_max)) =
                            self.series.x_bounds(&self.visible_curve_indices)
                        {
                            self.viewport.set_data_bounds(x_min, x_max);
                        }
                        self.dirty_base_chart = true;
                        self.dirty_legend = true;
                        self.dirty_hover_overlay = true;
                        self.dirty_outcomes = true;
                        self.dirty_info_bar = true;
                    }
                }
                RpcOutput::Series(_, _, Err(err)) | RpcOutput::ExtraLegs(_, _, Err(err)) => {
                    self.last_error = Some(err);
                    self.dirty_status = true;
                }
                RpcOutput::Book(leg_ref, Ok(snapshot)) => {
                    if self.service.subscribed_book_leg.as_ref() == Some(&leg_ref) {
                        self.book_error = None;
                        let prev_bbo = bbo_bits(&self.book);
                        let compute_depth = tab.config.sub_panel_open
                            && tab.config.sub_panel_tab == SubPanelTab::Depth;
                        self.book.apply_snapshot_with_depth(
                            &snapshot,
                            tab.config.book_grouping,
                            tab.config.depth_y_unit,
                            compute_depth,
                        );
                        bump_telemetry(|t| t.book_reconciles += 1);
                        self.flash
                            .reconcile(&self.book.bids, &self.book.asks, now_s, false);
                        self.dirty_book = true;
                        self.dirty_depth_base = true;
                        let bbo_changed = bbo_bits(&self.book) != prev_bbo;
                        if tab.config.sub_panel_open
                            && tab.config.show_spread_guides
                            && self.visible_curve_indices.len() == 1
                            && bbo_changed
                        {
                            self.dirty_base_chart = true;
                        }
                    }
                }
                RpcOutput::Book(leg_ref, Err(err)) => {
                    if self.service.subscribed_book_leg.as_ref() == Some(&leg_ref) {
                        self.book_error = Some(SmolStr::from(err.to_string()));
                        self.dirty_book = true;
                    }
                }
                RpcOutput::Trades(leg_ref, Ok(trades)) => {
                    if self.service.subscribed_trades_leg.as_ref() == Some(&leg_ref) {
                        let _ = self
                            .trades
                            .ingest_trades(&trades, tab.config.whale_threshold);
                        self.dirty_trades = true;
                    }
                }
                RpcOutput::Trades(_, Err(_)) => {}
                RpcOutput::Translate(done) => {
                    if self.translation.event_id.as_ref() == Some(&done.event_id)
                        && self.translation.target_lang == done.target_lang
                    {
                        self.translation.in_flight = false;
                        match done.result {
                            Ok(pairs) => {
                                self.translation.error = None;
                                for (k, v) in pairs {
                                    match k.as_str() {
                                        "__title__" => self.translation.title = Some(v),
                                        "__desc__" => self.translation.description = Some(v),
                                        "__source__" => {
                                            self.translation.resolution_source = Some(v)
                                        }
                                        _ => {
                                            self.translation.outcomes.insert(k, v);
                                        }
                                    }
                                }
                                self.dirty_shell = true;
                                self.dirty_toolbar = true;
                                self.dirty_info_bar = true;
                                self.dirty_outcomes = true;
                            }
                            Err(err) => {
                                self.translation.error = Some(err);
                                self.dirty_toolbar = true;
                            }
                        }
                    }
                }
            }
        }

        let mut any_series = false;
        let mut any_book = false;
        let mut any_trades = false;
        let mut any_whale = false;
        let prev_bbo = bbo_bits(&self.book);
        let compute_depth =
            tab.config.sub_panel_open && tab.config.sub_panel_tab == SubPanelTab::Depth;

        let injected: Vec<StreamDelta> = std::mem::take(&mut *self.injected_deltas.borrow_mut());
        for delta in self.service.drain_streams().into_iter().chain(injected) {
            match delta {
                StreamDelta::Series(batch) => {
                    if self.ingest_series_batch(&batch) {
                        any_series = true;
                    }
                }
                StreamDelta::Book(updates) => {
                    if self.book.apply_updates_with_depth(
                        &updates,
                        tab.config.book_grouping,
                        tab.config.depth_y_unit,
                        compute_depth,
                    ) {
                        bump_telemetry(|t| t.book_reconciles += 1);
                        any_book = true;
                    }
                }
                StreamDelta::Trades(batch) => {
                    let rep = self
                        .trades
                        .ingest_trades(&batch, tab.config.whale_threshold);
                    if rep.inserted > 0 {
                        any_trades = true;
                    }
                    if rep.has_whale {
                        any_whale = true;
                    }
                }
            }
        }
        let bbo_changed = any_book && bbo_bits(&self.book) != prev_bbo;

        self.apply_stream_flags(
            &tab.config,
            StreamUpdateFlags {
                any_series,
                any_book,
                bbo_changed,
                any_trades,
                any_whale,
                now_s,
                allow_flash,
            },
            ctx.host.audio().as_deref(),
        );
    }

    fn apply_stream_flags(
        &mut self,
        cfg: &PredictionMarketTabConfig,
        flags: StreamUpdateFlags,
        audio: Option<&AudioHub>,
    ) {
        if flags.any_series {
            self.outcomes.sync_from_series(&self.series);
            self.recompute_visible_curve_indices(cfg);
            if let Some((x_min, x_max)) = self.series.x_bounds(&self.visible_curve_indices) {
                self.viewport.set_data_bounds(x_min, x_max);
            }
            self.dirty_base_chart = true;
            self.dirty_legend = true;
            self.dirty_hover_overlay = true;
            self.dirty_outcomes = true;
            self.dirty_info_bar = true;
        }
        if flags.any_book {
            self.flash.reconcile(
                &self.book.bids,
                &self.book.asks,
                flags.now_s,
                flags.allow_flash,
            );
            self.dirty_book = true;
            self.dirty_depth_base = true;
            let single_leg = self.visible_curve_indices.len() == 1;
            if cfg.sub_panel_open && cfg.show_spread_guides && single_leg && flags.bbo_changed {
                self.dirty_base_chart = true;
            }
        }
        if flags.any_trades {
            self.dirty_trades = true;
            if flags.any_whale
                && cfg.whale_sound_enabled
                && (self.last_whale_cue_s < 0.0
                    || flags.now_s - self.last_whale_cue_s >= WHALE_CUE_COOLDOWN_S)
            {
                self.last_whale_cue_s = flags.now_s;
                bump_telemetry(|t| t.whale_audio_cues += 1);
                if let Some(hub) = audio {
                    let _ = hub.play_cue(CUE_WHALE_TRADE.as_str());
                }
            }
        }
    }

    fn render_frame(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let now_s = ctx.ui.window.clock_s();
        let (ws_w, ws_h) = self.shell.workspace_size(ctx.ui.window);
        if (ws_w - self.last_workspace_size.0).abs() > 0.5
            || (ws_h - self.last_workspace_size.1).abs() > 0.5
        {
            self.last_workspace_size = (ws_w, ws_h);
            self.dirty_shell = true;
            self.dirty_toolbar = true;
            self.dirty_info_bar = true;
        }

        let translator_supported = self
            .service
            .translator()
            .is_some_and(|t| t.is_build_supported() && t.is_model_loaded());
        if self.last_translator_supported != Some(translator_supported) {
            self.last_translator_supported = Some(translator_supported);
            self.dirty_toolbar = true;
        }

        if self.dirty_shell {
            self.dirty_shell = false;
            let hide_outcomes_tab = self.is_outcomes_tab_hidden(&tab.config);
            if hide_outcomes_tab && tab.config.sub_panel_tab == SubPanelTab::Outcomes {
                tab.config.sub_panel_tab = SubPanelTab::Book;
                self.dirty_book = true;
            }
            let focused_row = self.focused_outcome_row(&tab.config);
            let bound_market_label = focused_row
                .map(|r| {
                    if tab.config.ai_translated
                        && let Some(tr) = self.translation.outcomes.get(&r.market_id)
                    {
                        SmolStr::new(tr)
                    } else {
                        r.label.clone()
                    }
                })
                .unwrap_or_default();
            let has_no_leg = focused_row.is_some_and(|r| r.no_leg.is_some());
            let focused_is_yes = self.focused_is_yes(&tab.config);

            let _eff_dock = self.shell.sync_layout(
                ctx.ui.window,
                ShellSyncParams {
                    theme: &ctx.ui.theme,
                    preferred_dock: tab.config.sub_panel_dock,
                    sub_open: tab.config.sub_panel_open,
                    sub_tab: tab.config.sub_panel_tab,
                    ratio: tab.config.sub_panel_ratio,
                    hide_outcomes_tab,
                    bound_market_label: bound_market_label.as_str(),
                    has_no_leg,
                    focused_is_yes,
                },
            );
        }

        if self.dirty_toolbar {
            self.dirty_toolbar = false;
            self.shell.toolbar.sync(
                ctx.ui.window,
                ToolbarSyncParams {
                    theme: &ctx.ui.theme,
                    lang: &ctx.host.language,
                    cfg: &tab.config,
                    groups: self.outcomes.groups_slice(),
                    is_binary_market: self.is_binary_event(),
                    translating: self.translation.in_flight,
                    translator_supported,
                    ruler_active: self.ruler_mode,
                    available_width: ws_w,
                },
            );
        }

        let (chart_w, chart_h) = self.shell.chart.chart_bounds(ctx.ui.window);
        if (chart_w - self.last_chart_size.0).abs() > 0.5
            || (chart_h - self.last_chart_size.1).abs() > 0.5
        {
            self.last_chart_size = (chart_w, chart_h);
            self.dirty_base_chart = true;
            self.dirty_hover_overlay = true;
            self.dirty_info_bar = true;
        }

        if self.dirty_info_bar {
            self.dirty_info_bar = false;
            let now_ms = UnixMillis::now().as_i64();
            let mut_excl = self
                .event
                .as_ref()
                .and_then(|e| e.mutually_exclusive)
                .unwrap_or(true);
            let overround = self.outcomes.overround(mut_excl);
            self.shell.info_bar.sync(
                ctx.ui.window,
                InfoBarSyncParams {
                    theme: &ctx.ui.theme,
                    lang: &ctx.host.language,
                    event: self.event.as_ref(),
                    overround,
                    translation: &self.translation,
                    ai_translated: tab.config.ai_translated,
                    now_ms,
                    available_width: ws_w,
                },
            );
        }

        if self.dirty_base_chart {
            self.dirty_base_chart = false;
            self.dirty_legend_highlight = false;
            self.recompute_visible_curve_indices(&tab.config);
            let single_leg = self.visible_curve_indices.len() == 1;
            let base = build_base_chart_scene_with_cache(
                &self.series,
                &self.viewport,
                BaseChartParams {
                    theme: &ctx.ui.theme,
                    total_w: chart_w,
                    total_h: chart_h,
                    scale_mode: tab.config.scale_mode,
                    odds_unit: tab.config.odds_unit,
                    curve_style: tab.config.curve_style,
                    show_area_fill: tab.config.show_area_fill,
                    show_spread_guides: tab.config.show_spread_guides && single_leg,
                    show_midline_50: tab.config.show_midline_50,
                    visible_indices: &self.visible_curve_indices,
                    best_bid: if tab.config.sub_panel_open && single_leg {
                        self.book.best_bid
                    } else {
                        None
                    },
                    best_ask: if tab.config.sub_panel_open && single_leg {
                        self.book.best_ask
                    } else {
                        None
                    },
                    hovered_curve_idx: self.hovered_curve_idx,
                },
                &mut self.scratch,
                &mut self.cached_base_chart,
            );
            self.has_cached_base_chart = true;
            bump_telemetry(|t| t.base_chart_builds += 1);
            if self.dirty_legend {
                self.dirty_legend = false;
                let count = self.legend_curve_indices.len();
                let total_outcomes = self.outcomes.rows.len();
                let extra = total_outcomes.saturating_sub(count).to_string();
                let more_label = ctx
                    .host
                    .language
                    .translate()
                    .try_format("widget.prediction_market.more_lines", &[("count", &extra)])
                    .unwrap_or_else(|| SmolStr::from(format!("+{extra}")));
                let (view_x_min, view_x_max) = (self.viewport.view_x_min, self.viewport.view_x_max);
                self.shell.legend.sync(
                    ctx.ui.window,
                    LegendSyncParams {
                        theme: &ctx.ui.theme,
                        series: &self.series,
                        visible_indices: &self.legend_curve_indices,
                        odds_unit: tab.config.odds_unit,
                        view_x_min,
                        view_x_max,
                        total_outcomes,
                        more_label: more_label.as_str(),
                    },
                );
            }
            self.last_base_meta = Some(BaseChartMeta {
                plot: base.plot,
                y_range: base.y_range,
            });
            self.shell.chart.sync_base(
                ctx.ui.window,
                &ctx.ui.theme,
                base,
                self.viewport.is_away_from_latest(),
            );
            self.dirty_hover_overlay = true;
        } else if self.dirty_legend_highlight {
            self.dirty_legend_highlight = false;
            if self.has_cached_base_chart {
                let content = self
                    .cached_base_chart
                    .compose_content(self.hovered_curve_idx);
                self.shell
                    .chart
                    .set_base_chart_content(ctx.ui.window, content);
            }
        }

        if self.dirty_hover_overlay {
            self.dirty_hover_overlay = false;
            if let Some(meta) = self.last_base_meta {
                let hover = build_hover_overlay_scene(
                    &self.series,
                    &self.viewport,
                    HoverOverlayParams {
                        theme: &ctx.ui.theme,
                        plot: meta.plot,
                        y_range: meta.y_range,
                        scale_mode: tab.config.scale_mode,
                        odds_unit: tab.config.odds_unit,
                        visible_indices: &self.visible_curve_indices,
                    },
                );
                bump_telemetry(|t| t.hover_overlay_builds += 1);
                self.shell
                    .chart
                    .sync_hover(ctx.ui.window, &ctx.ui.theme, hover);
            }
        }

        if tab.config.sub_panel_open {
            match tab.config.sub_panel_tab {
                SubPanelTab::Book => {
                    if self.dirty_book {
                        self.dirty_book = false;
                        self.shell.book.sync(
                            ctx.ui.window,
                            BookSyncParams {
                                theme: &ctx.ui.theme,
                                lang: &ctx.host.language,
                                book: &self.book,
                                flash: &self.flash,
                                now_s,
                                mode: tab.config.book_mode,
                                grouping: tab.config.book_grouping,
                                odds_unit: tab.config.odds_unit,
                                error: self.book_error.as_deref(),
                            },
                        );
                    }
                }
                SubPanelTab::Depth => {
                    let (dw, dh) = self.shell.depth.plot_bounds(ctx.ui.window);
                    if (dw - self.last_depth_size.0).abs() > 0.5
                        || (dh - self.last_depth_size.1).abs() > 0.5
                    {
                        self.last_depth_size = (dw, dh);
                        self.dirty_depth_base = true;
                        self.dirty_depth_hover = true;
                    }
                    if self.dirty_depth_base {
                        self.dirty_depth_base = false;
                        self.book.ensure_depth(tab.config.depth_y_unit);
                        let depth_base = build_depth_base_scene(
                            &self.book,
                            &ctx.ui.theme,
                            dw,
                            dh,
                            tab.config.odds_unit,
                            tab.config.depth_y_unit,
                            &mut self.scratch,
                        );
                        bump_telemetry(|t| t.depth_base_builds += 1);
                        let depth_meta = depth_base.meta();
                        self.shell.depth.sync_base(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            depth_base,
                            tab.config.depth_y_unit,
                        );
                        self.last_depth_meta = Some(depth_meta);
                        self.dirty_depth_hover = true;
                    }
                    if self.dirty_depth_hover {
                        self.dirty_depth_hover = false;
                        if let Some(depth_meta) = self.last_depth_meta {
                            let hover = build_depth_hover_scene(
                                &self.book,
                                depth_meta,
                                self.viewport.depth_hover_pos,
                                &ctx.ui.theme,
                                tab.config.odds_unit,
                                tab.config.depth_y_unit,
                            );
                            bump_telemetry(|t| t.depth_hover_builds += 1);
                            self.shell
                                .depth
                                .sync_hover(ctx.ui.window, &ctx.host.language, hover);
                        }
                    }
                }
                SubPanelTab::Trades => {
                    if self.dirty_trades {
                        self.dirty_trades = false;
                        self.shell.trades.sync(
                            ctx.ui.window,
                            TradesSyncParams {
                                theme: &ctx.ui.theme,
                                lang: &ctx.host.language,
                                tape: &self.trades,
                                min_notional: tab.config.trade_min_notional,
                                whale_threshold: tab.config.whale_threshold,
                                whale_sound_enabled: tab.config.whale_sound_enabled,
                                odds_unit: tab.config.odds_unit,
                            },
                        );
                    }
                }
                SubPanelTab::Outcomes => {
                    if self.dirty_outcomes {
                        self.dirty_outcomes = false;
                        self.shell.outcomes.sync(
                            ctx.ui.window,
                            OutcomesSyncParams {
                                theme: &ctx.ui.theme,
                                lang: &ctx.host.language,
                                outcomes: &self.outcomes,
                                series: &self.series,
                                sort: tab.config.outcomes_sort,
                                pinned_ids: &tab.config.pinned_market_ids,
                                focused_market_id: tab.config.focused_market_id.as_deref(),
                                odds_unit: tab.config.odds_unit,
                                translation: &self.translation,
                                ai_translated: tab.config.ai_translated,
                                show_max_notice: self.show_max_curves_notice,
                            },
                        );
                    }
                }
            }
        }
    }
}

impl InstrumentTabBehavior for PredictionMarketBody {
    type TabConfig = PredictionMarketTabConfig;
    type TabWarm = PredictionWarm;

    fn tab_label(
        &self,
        tab: &InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        host: &WidgetHost,
    ) -> SmolStr {
        if let Some(ev) = &self.event
            && tab.selection.as_ref().is_some_and(|s| {
                s.listing.symbol == ev.event.event_id && s.listing.route == ev.event.route
            })
        {
            return ev.title.clone();
        }
        match &tab.selection {
            Some(sel) => sel.listing.symbol.clone(),
            None => host.language.text("widget.tab.new"),
        }
    }

    fn sanitize_tab_config(
        &self,
        _selection: &InstrumentSelection,
        config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
        config.normalize();
    }

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.service.set_services(
            ctx.host.service::<dyn MarketDataSource>(),
            ctx.host.service::<dyn LocalTranslator>(),
        );
        self.service.reset_for_event(None);
        self.active_selection = tab.selection.clone();
        self.event = None;
        self.series.clear();
        self.book.clear();
        self.flash.clear();
        self.trades.clear();
        self.outcomes.clear();
        self.translation.clear();
        self.viewport = ChartViewport::default();
        self.legend_curve_indices.clear();
        self.visible_curve_indices.clear();
        self.hidden_legend_legs.clear();
        self.hovered_curve_idx = None;
        self.solo_backup_pins = None;
        self.ruler_mode = false;
        self.last_base_meta = None;
        self.has_cached_base_chart = false;
        self.last_depth_meta = None;
        self.last_error = None;
        self.book_error = None;
        self.show_max_curves_notice = false;
        self.last_venue_state = None;

        if let Some(warm) = tab.warm.take() {
            self.event = warm.event;
            self.series = warm.series;
            self.book = warm.book;
            self.trades = warm.trades;
            self.outcomes = warm.outcomes;
            self.recompute_visible_curve_indices(&tab.config);
            if let Some((x_min, x_max)) = self.series.x_bounds(&self.visible_curve_indices) {
                self.viewport.set_data_bounds(x_min, x_max);
            }
        }

        if let Some(sel) = tab.selection.as_ref() {
            let ev_ref = Self::event_ref_from_selection(sel);
            if self.event.is_some() {
                if tab.config.ai_translated {
                    let lang_code = SmolStr::new(ctx.host.language.current().as_str());
                    self.maybe_request_translation(lang_code.as_str());
                }
                let legs = self.desired_chart_legs(&tab.config);
                self.service
                    .request_series(ev_ref.clone(), legs, tab.config.range);
                self.sync_streams_for_sub_panel(&tab.config, Some(&ev_ref));
            } else {
                self.service.request_event(ev_ref);
            }
        }

        self.dirty_shell = true;
        self.dirty_toolbar = true;
        self.dirty_status = false;
        self.dirty_base_chart = true;
        self.dirty_legend = true;
        self.dirty_legend_highlight = false;
        self.dirty_hover_overlay = true;
        self.dirty_depth_base = true;
        self.dirty_depth_hover = true;
        self.dirty_book = true;
        self.dirty_trades = true;
        self.dirty_outcomes = true;
        self.dirty_info_bar = true;

        self.sync_surface_status(tab, ctx);
        self.render_frame(tab, ctx);
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.shell
            .toolbar
            .close_options_popover(ctx.ui.window, true);
        self.shell.info_bar.close_rules_popover(ctx.ui.window, true);
        self.clear_book_hover(ctx.ui.window, &ctx.ui.theme);
        self.service.reset_for_event(None);
        if self.event.is_some() {
            tab.warm = Some(PredictionWarm {
                event: self.event.take(),
                series: std::mem::take(&mut self.series),
                book: std::mem::take(&mut self.book),
                trades: std::mem::take(&mut self.trades),
                outcomes: std::mem::take(&mut self.outcomes),
            });
        }
    }

    fn poll_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.handle_actions(active_tab, ctx);
        self.drain_async(active_tab, ctx);

        if self.event.is_none()
            && let Some(sel) = active_tab.selection.as_ref()
        {
            let venue = sel.listing.route.venue;
            let vs = (
                ctx.host.venue_states.venue_state(venue),
                ctx.host.venue_states.needs_credentials(venue),
            );
            if self.last_venue_state.as_ref() != Some(&vs) {
                self.last_venue_state = Some(vs);
                self.dirty_status = true;
            }
        }
        if self.dirty_status {
            self.dirty_status = false;
            self.sync_surface_status(active_tab, ctx);
        }

        let (ws_w, ws_h) = self.shell.workspace_size(ctx.ui.window);
        if (ws_w - self.last_workspace_size.0).abs() > 0.5
            || (ws_h - self.last_workspace_size.1).abs() > 0.5
        {
            self.dirty_shell = true;
            self.dirty_toolbar = true;
            self.dirty_info_bar = true;
        }
        let (chart_w, chart_h) = self.shell.chart.chart_bounds(ctx.ui.window);
        if (chart_w - self.last_chart_size.0).abs() > 0.5
            || (chart_h - self.last_chart_size.1).abs() > 0.5
        {
            self.dirty_base_chart = true;
            self.dirty_hover_overlay = true;
            self.dirty_info_bar = true;
        }
        let translator_supported = self
            .service
            .translator()
            .is_some_and(|t| t.is_build_supported() && t.is_model_loaded());
        if self.last_translator_supported != Some(translator_supported) {
            self.dirty_toolbar = true;
        }
        if active_tab.config.sub_panel_open && active_tab.config.sub_panel_tab == SubPanelTab::Depth
        {
            let (dw, dh) = self.shell.depth.plot_bounds(ctx.ui.window);
            if (dw - self.last_depth_size.0).abs() > 0.5
                || (dh - self.last_depth_size.1).abs() > 0.5
            {
                self.dirty_depth_base = true;
                self.dirty_depth_hover = true;
            }
        }

        let sub_dirty = active_tab.config.sub_panel_open
            && match active_tab.config.sub_panel_tab {
                SubPanelTab::Book => self.dirty_book,
                SubPanelTab::Depth => self.dirty_depth_base || self.dirty_depth_hover,
                SubPanelTab::Trades => self.dirty_trades,
                SubPanelTab::Outcomes => self.dirty_outcomes,
            };
        if !(self.dirty_shell
            || self.dirty_toolbar
            || self.dirty_info_bar
            || self.dirty_base_chart
            || self.dirty_legend
            || self.dirty_legend_highlight
            || self.dirty_hover_overlay
            || sub_dirty)
        {
            return;
        }
        self.render_frame(active_tab, ctx);
    }

    fn take_tabs_dirty(&mut self) -> bool {
        std::mem::take(&mut self.tabs_dirty)
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let cur_lang = SmolStr::new(ctx.host.language.current().as_str());
        if cur_lang != self.last_locale_code {
            self.last_locale_code = cur_lang.clone();
            self.translation.clear();
            if active_tab.config.ai_translated {
                self.maybe_request_translation(cur_lang.as_str());
            }
        }
        self.shell
            .refresh_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        self.dirty_shell = true;
        self.dirty_toolbar = true;
        self.dirty_status = true;
        self.dirty_base_chart = true;
        self.dirty_legend = true;
        self.dirty_legend_highlight = false;
        self.dirty_hover_overlay = true;
        self.dirty_depth_base = true;
        self.dirty_depth_hover = true;
        self.dirty_book = true;
        self.dirty_trades = true;
        self.dirty_outcomes = true;
        self.dirty_info_bar = true;
        self.render_frame(active_tab, ctx);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.shell
            .toolbar
            .close_options_popover(ctx.ui.window, true);
        self.shell.info_bar.close_rules_popover(ctx.ui.window, true);
        self.clear_book_hover(ctx.ui.window, &ctx.ui.theme);
        self.service.reset_for_event(None);
    }
}

pub struct PredictionMarketWidget {
    tabs: InstrumentTabs<PredictionMarketTabConfig, PredictionWarm>,
    body: PredictionMarketBody,
}

impl PredictionMarketWidget {
    pub fn active_tab_config(&self) -> Option<&PredictionMarketTabConfig> {
        self.tabs.active_tab().map(|t| &t.config)
    }

    pub fn series(&self) -> &SeriesStore {
        &self.body.series
    }

    pub fn book(&self) -> &PredictionBookEngine {
        &self.body.book
    }

    pub fn trades(&self) -> &TradeTapeStore {
        &self.body.trades
    }

    pub fn outcomes(&self) -> &OutcomesIndex {
        &self.body.outcomes
    }

    pub fn viewport(&self) -> &ChartViewport {
        &self.body.viewport
    }

    pub fn service(&self) -> &PredictionService {
        &self.body.service
    }

    pub fn service_mut(&mut self) -> &mut PredictionService {
        &mut self.body.service
    }

    pub fn shell(&self) -> &PredictionShell {
        &self.body.shell
    }

    pub fn push_action(&self, action: ViewAction) {
        self.body.actions.borrow_mut().push(action);
    }

    pub fn push_stream_delta(&self, delta: StreamDelta) {
        self.body.injected_deltas.borrow_mut().push(delta);
    }

    pub fn resolved_outcome_count(&self) -> usize {
        self.body
            .outcomes
            .rows
            .iter()
            .filter(|r| r.status == PredictionMarketStatus::Resolved)
            .count()
    }
}

impl Widget for PredictionMarketWidget {
    type Config = InstrumentTabsConfig<PredictionMarketTabConfig>;
    type Warm = InstrumentTabsWarm<PredictionWarm>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.prediction_market"),
        "widget.names.prediction_market",
        WidgetCategory::Macro,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.prediction_market")
    .with_instrument_role(InstrumentRole::Follow(
        InstrumentCapabilitySpec::new(CapabilityId::PredictionEvents)
            .with_kind_filter(InstrumentKindFilter::Kind(InstrumentKind::Outcome)),
    ))
    .with_min_size(320.0, 260.0)
    .with_sound_cues(WIDGET_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = PredictionMarketBody::mount_view(init.body_slot, ctx);
        let options = InstrumentTabsOptions {
            widget_id: Self::DESCRIPTOR.id,
            capability: InstrumentCapabilitySpec::new(CapabilityId::PredictionEvents)
                .with_kind_filter(InstrumentKindFilter::Kind(InstrumentKind::Outcome)),
            allow_duplicate_instruments: true,
        };
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            options,
            &mut body,
            ctx,
        );
        Self { tabs, body }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.retry(&mut self.body, ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_surface_action(action_id, &mut self.body, ctx);
    }

    fn referenced_venues(&self) -> VenueMask {
        self.tabs.referenced_venues()
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_theme_or_locale(&mut self.body, ctx);
    }

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.tabs.active_selection()
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.tabs
            .on_follow_instrument(selection, &mut self.body, ctx)
    }

    fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        self.tabs.peek_detach(token)
    }

    fn can_accept_merge(&self, probe: &DetachProbe, ctx: &WidgetContext<'_>) -> bool {
        self.tabs.can_accept_merge(probe, &self.body, ctx)
    }

    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        self.tabs.detach_item(token, mode, &mut self.body, ctx)
    }

    fn accept_merge(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.tabs
            .accept_merge(payload, drop_pos, &mut self.body, ctx)
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.tabs.dehydrate(&mut self.body, ctx)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.unmount(&mut self.body, ctx);
    }
}
